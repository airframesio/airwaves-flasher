//! Flash orchestration.
//!
//! The long, unprivileged work (download + cache) runs here in the app process,
//! so the admin/Touch-ID prompt only appears when the privileged write is about
//! to start. Only the write/verify/customize/eject step runs in the elevated
//! `awflash-helper`, whose NDJSON progress we tail and re-emit as Tauri events.
#![allow(dead_code, unused_imports)] // the helper path is compiled out on macOS

use awflash_core::escalation::elevated_command;
use awflash_core::flash;
use awflash_core::model::{FlashPhase, FlashProgress, FlashRequest, ImageSource, CatalogImage};
use awflash_core::progress::{new_cancel, Cancel};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter, Manager};

use crate::state::SharedState;

fn helper_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("no exe dir")?;
    let name = if cfg!(windows) { "awflash-helper.exe" } else { "awflash-helper" };
    let p = dir.join(name);
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("helper not found next to app at {}", p.display()))
    }
}

// A catalog URL is never a filesystem path. Cache only by validated digest.
fn cache_path(app: &AppHandle, image: &CatalogImage, cache_seconds: u64) -> Option<PathBuf> {
    let key = image.download_sha256.as_deref().filter(|sha|
        cache_seconds > 0 && sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()))?;
    Some(app.path().app_cache_dir().ok()?.join("images").join(key.to_ascii_lowercase()))
}

fn resolve_manifest(
    app: &AppHandle, image: &CatalogImage, cache_seconds: u64,
) -> awflash_core::Result<Option<awflash_core::manifest::SignedManifest>> {
    use awflash_core::manifest;
    let entry = cache_path(app, image, cache_seconds);
    if let Some(path) = &entry {
        let proof = path.with_extension("manifest");
        if is_fresh(path, cache_seconds) && is_fresh(&proof, cache_seconds) {
            if let Some(cached) = manifest::read_cached(image, &proof) {
                return Ok(Some(cached));
            }
        }
    }
    let proof = manifest::fetch(image)?;
    if let (Some(path), Some(signed)) = (entry, &proof) {
        // A read-only cache must not block a verified online flash.
        let dir = path.parent().expect("image cache directory");
        if let Ok(mut tmp) = fs::create_dir_all(dir).and_then(|_| tempfile::NamedTempFile::new_in(dir)) {
            if serde_json::to_writer(tmp.as_file_mut(), signed).is_ok() {
                let _ = tmp.persist(path.with_extension("manifest"));
            }
        }
    }
    Ok(proof)
}

fn resolve_download(
    app: &AppHandle, image: &CatalogImage, cache_seconds: u64, run: &Path,
    last: &mut Option<FlashPhase>, cancel: &Cancel,
) -> awflash_core::Result<String> {
    let mut dest = run.join("download");
    if let (Some(key), Some(path)) = (&image.download_sha256, cache_path(app, image, cache_seconds)) {
        let dir = path.parent().expect("image cache directory");
        if fs::create_dir_all(dir).is_ok() {
            cleanup_cache(dir, cache_seconds);
            dest = path;
            if is_fresh(&dest, cache_seconds) {
                emit(app, last, FlashProgress::new(FlashPhase::Downloading, "Checking cached image…"));
                if let Ok(file) = fs::File::open(&dest) {
                    if flash::cached_image_matches(file, key, cancel)? {
                        return Ok(dest.to_string_lossy().into_owned());
                    }
                }
            }
        }
    }
    if awflash_core::progress::is_cancelled(cancel) { return Err(awflash_core::FlashError::Cancelled); }
    let mut partial = tempfile::NamedTempFile::new_in(dest.parent().unwrap_or(run))?;
    let resume = dest.with_extension("part");
    let cacheable = dest.parent() != Some(run) && image.download_size > 0;
    if cacheable && is_fresh(&resume, cache_seconds) {
        if let Ok(meta) = fs::symlink_metadata(&resume) {
            if meta.is_file() && meta.len() < image.download_size {
                // Never open an existing cache entry for writing.
                let mut prefix = fs::File::open(&resume)?.take(meta.len());
                std::io::copy(&mut prefix, partial.as_file_mut())?;
            }
        }
    }
    let result = flash::download_into(
        &image.url, partial.as_file_mut(), image.download_size,
        image.download_sha256.as_deref(), &mut |p| emit(app, last, p), cancel,
    );
    if let Err(error) = result {
        if cacheable {
            let len = partial.as_file().metadata()?.len();
            if len > 0 && len < image.download_size {
                let _ = partial.persist(&resume);
            } else {
                let _ = fs::remove_file(&resume);
            }
        }
        return Err(error);
    }
    partial.persist(&dest).map_err(|e| e.error)?;
    if cacheable { let _ = fs::remove_file(&resume); }
    Ok(dest.to_string_lossy().into_owned())
}

pub fn start(app: AppHandle, state: &SharedState, req: FlashRequest) -> Result<(), String> {
    if matches!(req.source, ImageSource::Downloaded { .. }) {
        return Err("Select a catalog release or a local image.".into());
    }
    let cancel = {
        let mut st = state.lock().map_err(|e| e.to_string())?;
        if st.active {
            return Err("a flash is already in progress".into());
        }
        st.active = true;
        let c = new_cancel();
        st.cancel_flag = Some(c.clone());
        st.cancel_file = None;
        c
    };
    thread::spawn(move || run(app, req, cancel));
    Ok(())
}

pub fn cancel(state: &SharedState) -> Result<(), String> {
    let st = state.lock().map_err(|e| e.to_string())?;
    if let Some(flag) = &st.cancel_flag {
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(path) = &st.cancel_file {
        let _ = fs::write(path, b"1");
    }
    Ok(())
}

fn reset_state(app: &AppHandle) {
    if let Some(st) = app.try_state::<SharedState>() {
        if let Ok(mut s) = st.lock() {
            s.active = false;
            s.cancel_flag = None;
            s.cancel_file = None;
        }
    }
}

/// Emit progress to the UI, logging once per phase change.
fn emit(app: &AppHandle, last: &mut Option<FlashPhase>, p: FlashProgress) {
    if last.as_ref() != Some(&p.phase) {
        let _ = app.emit("flash://log", format!("{:?}: {}", p.phase, p.message));
        *last = Some(p.phase);
    }
    let _ = app.emit("flash://progress", p);
}

fn run(app: AppHandle, req: FlashRequest, cancel: Cancel) {
    let mut last: Option<FlashPhase> = None;
    emit(&app, &mut last, FlashProgress::new(FlashPhase::Preparing, "Preparing…"));

    // ---- 1. resolve a local image path (download remote sources here) -------
    let mut builder = tempfile::Builder::new();
    builder.prefix("awflash-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let private = match builder.tempdir() {
        Ok(dir) => dir,
        Err(e) => {
            finish_error_msg(&app, &mut last, &format!("Could not create a private workspace: {e}"));
            reset_state(&app);
            return;
        }
    };
    let rdir = private.path();
    let mut local_req = req;
    if let ImageSource::Catalog { image } = &local_req.source {
        emit(&app, &mut last, FlashProgress::new(FlashPhase::Preparing, "Checking release manifest…"));
        let resolved = resolve_manifest(&app, image, local_req.cache_seconds).and_then(|proof| {
            resolve_download(&app, image, local_req.cache_seconds, rdir, &mut last, &cancel)
                .map(|path| ImageSource::Downloaded { path, image: image.clone(), proof })
        });
        match resolved {
            Ok(source) => local_req.source = source,
            Err(e) => {
                finish_error(&app, &mut last, e);
                reset_state(&app);
                return;
            }
        }
    }

    // ---- 2a. macOS: write in-process via authopen (single prompt, no root) --
    #[cfg(target_os = "macos")]
    {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            emit(&app, &mut last, FlashProgress::new(FlashPhase::Cancelled, "Cancelled"));
        } else {
            match flash::run_flash(&local_req, &mut |p| emit(&app, &mut last, p), &cancel) {
                Ok(()) => {} // run_flash emits the terminal Done itself
                Err(awflash_core::FlashError::Cancelled) => {
                    emit(&app, &mut last, FlashProgress::new(FlashPhase::Cancelled, "Cancelled"));
                }
                Err(e) => finish_error(&app, &mut last, e),
            }
        }
        reset_state(&app);
        return;
    }

    // ---- 2b. Linux/Windows: elevate + write in the helper -------------------
    #[cfg(not(target_os = "macos"))]
    {
    let helper = match helper_path() {
        Ok(h) => h,
        Err(e) => {
            finish_error_msg(&app, &mut last, &e);
            reset_state(&app);
            return;
        }
    };

    let req_path = rdir.join("request.json");
    let progress_path = rdir.join("progress.ndjson");
    let cancel_path = rdir.join("cancel");
    let request = serde_json::to_vec(&local_req).map_err(std::io::Error::other)
        .and_then(|bytes| fs::write(&req_path, bytes))
        .and_then(|_| fs::write(&progress_path, b""));
    if let Err(e) = request {
        finish_error_msg(&app, &mut last, &format!("Could not prepare the writer: {e}"));
        reset_state(&app);
        return;
    }

    if let Some(st) = app.try_state::<SharedState>() {
        if let Ok(mut s) = st.lock() {
            s.cancel_file = Some(cancel_path.to_string_lossy().to_string());
        }
    }
    // if the user already cancelled during download, don't launch the writer
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        emit(&app, &mut last, FlashProgress::new(FlashPhase::Cancelled, "Cancelled"));
        reset_state(&app);
        return;
    }

    let args = vec![
        "--request".into(),
        req_path.to_string_lossy().to_string(),
        "--progress-file".into(),
        progress_path.to_string_lossy().to_string(),
        "--cancel-file".into(),
        cancel_path.to_string_lossy().to_string(),
    ];
    let mut cmd = elevated_command(&helper.to_string_lossy(), &args);
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            finish_error_msg(&app, &mut last, &format!("failed to launch writer: {e}"));
            reset_state(&app);
            return;
        }
    };

    let progress_str = progress_path.to_string_lossy().to_string();
    let mut emitted = 0usize;
    let mut saw_terminal = false;
    loop {
        drain(&progress_str, &mut emitted, &app, &mut last, &mut saw_terminal);
        match child.try_wait() {
            Ok(Some(_)) => {
                drain(&progress_str, &mut emitted, &app, &mut last, &mut saw_terminal);
                if !saw_terminal {
                    finish_error_msg(&app, &mut last, "The writer closed without confirming completion. Check authorization and retry.");
                }
                break;
            }
            Ok(None) => {}
            Err(e) => {
                finish_error_msg(&app, &mut last, &format!("Could not monitor writer: {e}"));
                break;
            }
        }
        thread::sleep(Duration::from_millis(120));
    }

    reset_state(&app);
    } // end cfg(not macos)
}

fn finish_error(app: &AppHandle, last: &mut Option<FlashPhase>, e: awflash_core::FlashError) {
    if matches!(e, awflash_core::FlashError::Cancelled) {
        emit(app, last, FlashProgress::new(FlashPhase::Cancelled, "Cancelled"));
        return;
    }
    let mut p = FlashProgress::new(FlashPhase::Error, format!("[{}] {}", e.kind(), e));
    p.fraction = 0.0;
    emit(app, last, p);
}

fn finish_error_msg(app: &AppHandle, last: &mut Option<FlashPhase>, msg: &str) {
    emit(app, last, FlashProgress::new(FlashPhase::Error, msg.to_string()));
}

fn drain(
    progress_path: &str,
    emitted: &mut usize,
    app: &AppHandle,
    last: &mut Option<FlashPhase>,
    saw_terminal: &mut bool,
) {
    let Ok(mut f) = fs::File::open(progress_path) else {
        return;
    };
    let _ = f.seek(SeekFrom::Start(0));
    let mut content = String::new();
    if f.read_to_string(&mut content).is_err() {
        return;
    }
    let parts: Vec<&str> = content.split('\n').collect();
    let complete = if parts.is_empty() { 0 } else { parts.len() - 1 };
    for line in parts.iter().take(complete).skip(*emitted) {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(p) = serde_json::from_str::<FlashProgress>(line) {
            if matches!(
                p.phase,
                FlashPhase::Done | FlashPhase::Error | FlashPhase::Cancelled
            ) {
                *saw_terminal = true;
            }
            emit(app, last, p);
        }
    }
    *emitted = complete;
}

fn is_fresh(path: &Path, max_age_secs: u64) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    match meta.modified().ok().and_then(|m| m.elapsed().ok()) {
        Some(age) => age.as_secs() <= max_age_secs,
        None => false,
    }
}

fn cleanup_cache(dir: &Path, max_age_secs: u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if let Ok(modified) = meta.modified() {
                if now
                    .duration_since(modified)
                    .map(|d| d.as_secs() > max_age_secs)
                    .unwrap_or(false)
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
}
