//! Narrow native actions. No arbitrary URL opener, file path or network target
//! is accepted by these commands.
use crate::state::SharedState;
use awflash_core::{customize::build_install_json, Customization};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::{
    collections::BTreeSet,
    io::Write,
    time::{Duration, Instant},
};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_updater::UpdaterExt;

fn receiver(host: &str, port: u16, product: Option<&str>) -> Option<String> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let name = host.strip_suffix(".local")?;
    if port != 80
        || product != Some("Airwaves OS")
        || name.is_empty()
        || name.len() > 63
        || name.starts_with('-')
        || name.ends_with('-')
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    Some(host)
}

#[tauri::command]
pub async fn discover_receivers() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let mdns = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let mut hosts = BTreeSet::new();
        let result = (|| {
            let events = mdns
                .browse("_http._tcp.local.")
                .map_err(|e| e.to_string())?;
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                match events.recv_timeout(until.saturating_duration_since(Instant::now())) {
                    Ok(ServiceEvent::ServiceResolved(info)) => {
                        if let Some(host) = receiver(
                            info.get_hostname(),
                            info.get_port(),
                            info.get_property_val_str("product"),
                        ) {
                            hosts.insert(host);
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            Ok(hosts.into_iter().collect())
        })();
        let _ = mdns.shutdown();
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

const LATEST: &str =
    "https://github.com/airframesio/airwaves-flasher/releases/latest/download/latest.json";
const KEY: &str = match option_env!("FLASHER_UPDATER_PUBLIC_KEY") {
    Some(key) => key,
    None => "",
};

#[derive(serde::Serialize)]
pub struct Availability {
    current: String,
    version: Option<String>,
    installable: bool,
}

async fn signed_update(app: &AppHandle) -> Result<Option<tauri_plugin_updater::Update>, String> {
    if KEY.trim().is_empty() {
        return Err("This build requires a manual update.".into());
    }
    let update = app
        .updater_builder()
        .pubkey(KEY.trim())
        .endpoints(vec![LATEST.parse().unwrap()])
        .map_err(|e| e.to_string())?
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    if let Some(item) = &update {
        if !item.download_url.as_str().starts_with(&format!(
            "https://github.com/airframesio/airwaves-flasher/releases/download/v{}/",
            item.version
        )) {
            return Err("Unexpected update location".into());
        }
    }
    Ok(update)
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<Availability, String> {
    let current = app.package_info().version.clone();
    if !KEY.trim().is_empty()
        && (!cfg!(target_os = "linux") || std::env::var_os("APPIMAGE").is_some())
    {
        let version = signed_update(&app).await?.map(|u| u.version);
        return Ok(Availability {
            current: current.to_string(),
            version,
            installable: true,
        });
    }
    // Distribution packages and development builds can still discover new versions.
    let r = reqwest::Client::new()
        .get("https://api.github.com/repos/airframesio/airwaves-flasher/releases/latest")
        .header("User-Agent", "airwaves-flasher")
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let version = if r.status() == 404 {
        None
    } else {
        let release = r
            .error_for_status()
            .map_err(|e| e.to_string())?
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        let v = release["tag_name"]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches('v');
        let next = semver::Version::parse(v).map_err(|e| e.to_string())?;
        (next > current && next.pre.is_empty()).then(|| next.to_string())
    };
    Ok(Availability {
        current: current.to_string(),
        version,
        installable: false,
    })
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, SharedState>,
    version: String,
) -> Result<(), String> {
    {
        let mut s = state.lock().map_err(|e| e.to_string())?;
        if s.active {
            return Err("Finish the current operation before updating.".into());
        }
        s.active = true;
    }
    let result = async {
        let mut item = signed_update(&app)
            .await?
            .filter(|i| i.version == version)
            .ok_or("Update changed. Check again.")?;
        // UpdaterBuilder's timeout covers the metadata request only.
        item.timeout = Some(Duration::from_secs(300));
        item.download_and_install(|_, _| {}, || {})
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    if result.is_ok() {
        app.restart();
    }
    state.lock().map_err(|e| e.to_string())?.active = false;
    result
}

fn recovery_contents(config: &Customization) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("airwaves-install.json", build_install_json(config)),
        ("apply.conf", String::new()),
    ] {
        archive
            .start_file(name, zip::write::SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        archive
            .write_all(bytes.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    Ok(archive.finish().map_err(|e| e.to_string())?.into_inner())
}

#[tauri::command]
pub async fn export_recovery(app: AppHandle, config: Customization) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(dest) = app
            .dialog()
            .file()
            .add_filter("Recovery ZIP", &["zip"])
            .set_file_name("airwaves-recovery.zip")
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = dest.into_path().map_err(|e| e.to_string())?;
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("Invalid folder")?)
            .map_err(|e| e.to_string())?;
        temp.write_all(&recovery_contents(&config)?)
            .map_err(|e| e.to_string())?;
        temp.persist_noclobber(path)
            .map_err(|e| e.error.to_string())?;
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn export_diagnostics(app: AppHandle, report: serde_json::Value) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(dest) = app
            .dialog()
            .file()
            .add_filter("Diagnostic JSON", &["json"])
            .set_file_name("flasher-diagnostics.json")
            .blocking_save_file()
        else {
            return Ok(false);
        };
        let path = dest.into_path().map_err(|e| e.to_string())?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        serde_json::to_writer_pretty(&mut file, &report).map_err(|e| e.to_string())?;
        Ok(true)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accept_only_airwaves_web_service() {
        assert_eq!(
            receiver("My-Pi.local.", 80, Some("Airwaves OS")).as_deref(),
            Some("my-pi.local")
        );
        for host in [
            "evil.com.",
            "bad@host.local",
            "other.host.local",
            "-x.local",
            "a/b.local",
        ] {
            assert_eq!(receiver(host, 80, Some("Airwaves OS")), None);
        }
        assert_eq!(receiver("pi.local", 80, None), None);
        assert_eq!(receiver("pi.local", 23, Some("Airwaves OS")), None);
    }
    #[test]
    fn recovery_only_applies_configuration() {
        use std::io::Read;
        let c =
            serde_json::from_str(r#"{"enabled":true,"wifi":{"ssid":""},"hostname":"receiver"}"#)
                .unwrap();
        let mut zip =
            zip::ZipArchive::new(std::io::Cursor::new(recovery_contents(&c).unwrap())).unwrap();
        assert_eq!(zip.len(), 2);
        assert_eq!(zip.by_name("apply.conf").unwrap().size(), 0);
        let mut contents = String::new();
        zip.by_name("airwaves-install.json")
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        let cfg: serde_json::Value = serde_json::from_str(&contents).unwrap();
        assert_eq!(cfg["hostname"], "receiver");
        for k in ["auto_install", "self_install", "confirm_destructive"] {
            assert_eq!(cfg[k], false);
        }
    }
}
