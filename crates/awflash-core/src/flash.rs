//! The end-to-end flash pipeline, executed inside the elevated helper:
//! acquire (download/open) → decompress-on-the-fly → write raw device →
//! flush → read-back verify → write AWCFG config → eject.

use crate::device;
use crate::error::{FlashError, Result};
use crate::model::{FlashPhase, FlashProgress, FlashRequest};
use crate::progress::Cancel;
use crate::provision;
use crate::source::{check_cancel, Source};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

const BUF: usize = 4 * 1024 * 1024;
/// Raw character devices (macOS /dev/rdiskN) require block-aligned I/O. 4096
/// covers both 512- and 4096-byte sector devices. BUF is a multiple of it.
const ALIGN: usize = 4096;

pub type Emit<'a> = dyn FnMut(FlashProgress) + 'a;

/// Run the full pipeline. `emit` receives throttled progress; `cancel` aborts.
pub fn run_flash(req: &FlashRequest, emit: &mut Emit, cancel: &Cancel) -> Result<()> {
    run(req, emit, cancel, false)
}

/// File-backed pipeline test. Only creates a NEW regular file. Never use the
/// device path, raw handle, unmount, elevation, or eject logic in this mode.
pub fn run_dry_run(req: &FlashRequest, emit: &mut Emit, cancel: &Cancel) -> Result<()> {
    run(req, emit, cancel, true)
}

fn run(req: &FlashRequest, emit: &mut Emit, cancel: &Cancel, dry: bool) -> Result<()> {
    emit(FlashProgress::new(FlashPhase::Preparing, "Preparing…"));
    if !dry {
        device::assert_safe_target(&req.device)?;
    }
    let mut source = Source::prepare(&req.source, req.device.size_bytes, emit, cancel)?;
    check_cancel(cancel)?;
    let configure = source.airwaves && req.customization.enabled;
    let session = if dry {
        None
    } else {
        // A long download, validation pass or auth dialog can outlive a drive.
        device::assert_safe_target(&req.device)?;
        let session = device::DeviceSession::acquire(&req.device)?;
        check_cancel(cancel)?;
        device::assert_safe_target(&req.device)?;
        #[cfg(not(target_os = "macos"))]
        device::unmount(&req.device)?;
        Some(session)
    };
    check_cancel(cancel)?;
    let mut output = match &session {
        Some(session) => session.open()?,
        None => std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&req.device.device)?,
    };
    let expected = source.expanded;
    let (src_hash, written) = source.read(Arc::new(AtomicU64::new(0)), |reader| {
        write_loop(reader, &mut output, expected, emit, cancel)
    })?;
    if src_hash != source.digest || written != expected {
        return Err(FlashError::Image(
            "Image changed during writing. Reflash before use.".into(),
        ));
    }
    flush(&output, dry)?;
    check_cancel(cancel)?;

    let mut config_warning: Option<String> = None;
    if req.verify || configure {
        let mut dev = match &session {
            Some(session) => {
                drop(output);
                device::assert_safe_target(&req.device)?;
                #[cfg(not(target_os = "macos"))]
                device::unmount(&req.device)?;
                session.open()?
            }
            None => output,
        };
        device::drop_cache(&dev);

        if req.verify {
            verify_read(&mut dev, written, &src_hash, emit, cancel)?;
        }
        check_cancel(cancel)?;
        if configure {
            emit(FlashProgress::new(
                FlashPhase::Configuring,
                "Writing first-boot configuration…",
            ));
            match provision::add_awcfg(&mut dev, req.device.size_bytes, &req.customization) {
                Ok(true) => {}
                Ok(false) => {
                    let msg = "First-boot settings could not be written — couldn't add a config \
                        (AWCFG) partition to this card. You can still configure the device from \
                        its web dashboard on first boot."
                        .to_string();
                    config_warning = Some(msg.clone());
                    let mut p = FlashProgress::new(FlashPhase::Configuring, msg);
                    p.warning = config_warning.clone();
                    emit(p);
                }
                Err(e) => return Err(e),
            }
            flush(&dev, dry)?;
            if config_warning.is_none() {
                device::drop_cache(&dev);
                provision::verify_awcfg(&mut dev, req.device.size_bytes, &req.customization)?;
            }
        }
    } else {
        drop(output);
    }
    emit(FlashProgress::new(FlashPhase::Finalizing, "Finishing…"));
    if !dry && req.eject {
        device::eject(&req.device);
    }

    let mut done = FlashProgress::new(
        FlashPhase::Done,
        if source.airwaves {
            "Airwaves OS is ready."
        } else {
            "Custom image written."
        },
    );
    done.fraction = 1.0;
    done.bytes_processed = written;
    done.bytes_total = written;
    done.warning = config_warning;
    emit(done);
    Ok(())
}

fn flush(file: &File, dry: bool) -> Result<()> {
    // Raw macOS character devices may reject sync_data as unsupported.
    #[cfg(target_os = "macos")]
    if !dry {
        return match file.sync_data() {
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTTY | libc::EINVAL)) => Ok(()),
            r => r.map_err(Into::into),
        };
    }
    let _ = dry;
    file.sync_all().map_err(Into::into)
}

/// A fresh cache timestamp alone cannot distinguish a valid image from a
/// partial download or an identically named file from another catalog.
pub fn cached_image_matches(
    mut input: impl Read,
    expected_sha: &str,
    cancel: &Cancel,
) -> Result<bool> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        check_cancel(cancel)?;
        let count = input.read(&mut buf)?;
        if count == 0 {
            break;
        }
        hasher.update(&buf[..count]);
    }
    Ok(expected_sha.eq_ignore_ascii_case(&to_hex(&hasher.finalize())))
}

// A matching digest is stronger evidence than a catalog size estimate. Without
// one, require a known catalog size and enforce it even for chunked responses.
fn check_transfer_size(
    got: u64,
    response_size: Option<u64>,
    catalog_size: u64,
    has_digest: bool,
) -> Result<()> {
    if got == 0
        || response_size.is_some_and(|size| size != got)
        || (!has_digest && got != catalog_size)
    {
        return Err(FlashError::Download(
            "unexpected image download size".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::progress::new_cancel;

    #[test]
    fn require_complete_transfers_before_opening_a_drive() {
        assert!(check_transfer_size(0, None, 0, true).is_err());
        assert!(check_transfer_size(80, None, 100, false).is_err());
        assert!(check_transfer_size(80, Some(80), 100, false).is_err());
        assert!(check_transfer_size(100, None, 100, false).is_ok());
        assert!(check_transfer_size(100, Some(100), 0, false).is_err());
        assert!(check_transfer_size(100, Some(110), 100, true).is_err());
        assert!(check_transfer_size(100, Some(100), 90, true).is_ok());
    }

    #[test]
    fn cached_bytes_must_match_the_download_digest() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let cancel = new_cancel();
        assert!(cached_image_matches(&b"abc"[..], digest, &cancel).unwrap());
        assert!(!cached_image_matches(&b"abd"[..], digest, &cancel).unwrap());
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(
            cached_image_matches(&b"abc"[..], digest, &cancel),
            Err(FlashError::Cancelled)
        ));
    }
}

/// Download `url` to `dest`, emitting Downloading progress and verifying
/// `expected_sha` (of the compressed file) when provided. Used by the helper
/// for direct runs and by the GUI's unprivileged pre-download step.
pub fn download(
    url: &str,
    dest: &str,
    expected_total: u64,
    expected_sha: Option<&str>,
    emit: &mut Emit,
    cancel: &Cancel,
) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(dest)?;
    download_into(url, &mut file, expected_total, expected_sha, emit, cancel)
}

/// Resume only a privately staged prefix of an image with a known digest.
/// An origin that ignores Range returns 200 and replaces the entire prefix.
pub fn download_into(
    url: &str,
    file: &mut File,
    expected_total: u64,
    expected_sha: Option<&str>,
    emit: &mut Emit,
    cancel: &Cancel,
) -> Result<()> {
    check_cancel(cancel)?;
    if expected_sha.is_none() && expected_total == 0 {
        return Err(FlashError::Download(
            "catalog image has no checksum or download size".into(),
        ));
    }
    let mut got = file.metadata()?.len();
    if expected_sha.is_none() || got >= expected_total {
        got = 0;
    }
    emit(FlashProgress::new(
        FlashPhase::Downloading,
        if got > 0 {
            "Resuming download…"
        } else {
            "Downloading image…"
        },
    ));
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("airwaves-os-flasher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(7200))
        .build()?;
    let mut request = client.get(url);
    if got > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={got}-"));
    }
    let mut resp = request.send()?;
    if got > 0 && resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        got = 0;
        resp = client.get(url).send()?;
    }
    match resp.status().as_u16() {
        200 => {
            got = 0;
            file.set_len(0)?;
        }
        206 if got > 0 => {
            let range = format!("bytes {got}-{}/{expected_total}", expected_total - 1);
            if resp
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|h| h.to_str().ok())
                != Some(range.as_str())
            {
                // Do not preserve an unusable prefix for the next attempt.
                file.set_len(0)?;
                return Err(FlashError::Download("Invalid resume range".into()));
            }
        }
        status => return Err(FlashError::Download(format!("HTTP {status}"))),
    }
    let response_size = if got > 0 {
        Some(expected_total)
    } else {
        resp.content_length()
    };
    let total = response_size.unwrap_or(expected_total);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    file.rewind()?;
    let mut left = got;
    while left > 0 {
        check_cancel(cancel)?;
        let n = left.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    let mut rate = Rate::new();
    let phase_start = Instant::now();
    let mut last = Instant::now();
    loop {
        check_cancel(cancel)?;
        let n = resp
            .read(&mut buf)
            .map_err(|e| FlashError::Download(e.to_string()))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| FlashError::Download(e.to_string()))?;
        if expected_sha.is_some() {
            hasher.update(&buf[..n]);
        }
        got += n as u64;
        if last.elapsed().as_millis() >= 1000 {
            last = Instant::now();
            let bps = rate.update(got);
            let pending = phase_start.elapsed().as_secs() < WARMUP_SECS;
            emit(progress(
                FlashPhase::Downloading,
                "Downloading image…",
                got,
                total,
                bps,
                pending,
            ));
        }
    }
    file.sync_all()?;
    check_transfer_size(got, response_size, expected_total, expected_sha.is_some())?;

    if let Some(want) = expected_sha {
        let have = to_hex(&hasher.finalize());
        if !want.eq_ignore_ascii_case(&have) {
            file.set_len(0)?;
            return Err(FlashError::Download(
                "downloaded image checksum mismatch (corrupt download)".into(),
            ));
        }
    }
    Ok(())
}

fn write_loop(
    reader: &mut dyn Read,
    out: &mut File,
    extract_size: u64,
    emit: &mut Emit,
    cancel: &Cancel,
) -> Result<(String, u64)> {
    emit(FlashProgress::new(
        FlashPhase::Writing,
        "Writing image to device…",
    ));
    let mut buf = vec![0u8; BUF];
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut rate = Rate::new();
    let phase_start = Instant::now();
    let mut last = Instant::now();

    loop {
        check_cancel(cancel)?;
        // fill the whole buffer before writing so every write is block-aligned
        // (the decompressor returns arbitrary-sized reads).
        let mut fill = 0usize;
        while fill < BUF {
            match reader.read(&mut buf[fill..]) {
                Ok(0) => break,
                Ok(n) => fill += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(FlashError::Image(e.to_string())),
            }
        }
        if fill == 0 {
            break;
        }
        // write a full (aligned) buffer, or zero-pad the final short read up to a
        // sector boundary — the device is larger than the image so trailing zeros
        // are harmless and keep raw-device writes aligned.
        let to_write = if fill == BUF {
            BUF
        } else {
            let padded = (fill.div_ceil(ALIGN) * ALIGN).min(BUF);
            buf[fill..padded].fill(0);
            padded
        };
        check_cancel(cancel)?;
        if written.saturating_add(fill as u64) > extract_size {
            return Err(FlashError::Image(
                "Image grew during writing. Reflash before use.".into(),
            ));
        }
        out.write_all(&buf[..to_write])
            .map_err(|e| FlashError::Io(e.to_string()))?;
        hasher.update(&buf[..fill]); // hash only the real image bytes
        written += fill as u64;

        if last.elapsed().as_millis() >= 1000 {
            last = Instant::now();
            let (proc, total) = (written, extract_size);
            let bps = rate.update(proc);
            let pending = phase_start.elapsed().as_secs() < WARMUP_SECS;
            emit(progress(
                FlashPhase::Writing,
                "Writing image to device…",
                proc,
                total,
                bps,
                pending,
            ));
        }

        if fill < BUF {
            break; // reached EOF on this fill
        }
    }
    Ok((to_hex(&hasher.finalize()), written))
}

fn verify_read(
    dev: &mut File,
    written: u64,
    src_hash: &str,
    emit: &mut Emit,
    cancel: &Cancel,
) -> Result<()> {
    emit(FlashProgress::new(
        FlashPhase::Verifying,
        "Verifying written data…",
    ));
    dev.seek(std::io::SeekFrom::Start(0))
        .map_err(|e| FlashError::Io(e.to_string()))?;

    let align = ALIGN as u64;
    let aligned_total = written.div_ceil(align) * align;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BUF];
    let mut done: u64 = 0;
    let mut rate = Rate::new();
    let phase_start = Instant::now();
    let mut last = Instant::now();

    while done < aligned_total {
        check_cancel(cancel)?;
        // read in block-aligned chunks (required for raw devices)
        let want = std::cmp::min(BUF as u64, aligned_total - done) as usize;
        let n = read_full(dev, &mut buf[..want]).map_err(|e| FlashError::Io(e.to_string()))?;
        if n != want {
            return Err(FlashError::VerifyMismatch);
        }
        let real = std::cmp::min(n as u64, written - done) as usize;
        hasher.update(&buf[..real]);
        done += n as u64;
        if last.elapsed().as_millis() >= 1000 {
            last = Instant::now();
            let shown = done.min(written);
            let bps = rate.update(shown);
            let pending = phase_start.elapsed().as_secs() < WARMUP_SECS;
            emit(progress(
                FlashPhase::Verifying,
                "Verifying written data…",
                shown,
                written,
                bps,
                pending,
            ));
        }
    }

    let readback = to_hex(&hasher.finalize());
    if readback != src_hash {
        return Err(FlashError::VerifyMismatch);
    }
    Ok(())
}

/// Trailing-window throughput meter. Decompress→write is bursty (a buffer fills,
/// then flushes), so an instantaneous rate swings wildly. Averaging over the
/// last few seconds gives a steady, believable number — and a stable ETA.
const RATE_WINDOW: Duration = Duration::from_secs(5);

struct Rate {
    samples: VecDeque<(Instant, u64)>,
}
impl Rate {
    fn new() -> Self {
        Rate {
            samples: VecDeque::new(),
        }
    }
    fn update(&mut self, bytes: u64) -> f64 {
        let now = Instant::now();
        self.samples.push_back((now, bytes));
        // keep ≥2 samples, drop anything older than the window
        while self.samples.len() > 2 && now.duration_since(self.samples[0].0) > RATE_WINDOW {
            self.samples.pop_front();
        }
        let (t0, b0) = self.samples[0];
        let dt = now.duration_since(t0).as_secs_f64();
        if dt < 0.001 {
            return 0.0;
        }
        bytes.saturating_sub(b0) as f64 / dt
    }
}

/// Throughput is too noisy in the first stretch of a phase to extrapolate an
/// ETA from — hold it "Pending" until things settle.
const WARMUP_SECS: u64 = 45;

fn progress(
    phase: FlashPhase,
    msg: &str,
    processed: u64,
    total: u64,
    speed_bps: f64,
    pending: bool,
) -> FlashProgress {
    let fraction = if total > 0 {
        (processed as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let eta = if !pending && speed_bps > 0.0 && total > processed {
        (total - processed) as f64 / speed_bps
    } else {
        0.0
    };
    FlashProgress {
        phase,
        fraction,
        bytes_processed: processed,
        bytes_total: total,
        speed_bps,
        eta_secs: eta,
        eta_pending: pending,
        warning: None,
        message: msg.to_string(),
    }
}

pub(crate) fn read_full<R: Read + ?Sized>(r: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}
