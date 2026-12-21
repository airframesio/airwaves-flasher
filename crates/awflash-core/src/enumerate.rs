//! Cross-platform removable-drive enumeration. Each backend shells out to the
//! native tool (diskutil / lsblk / PowerShell) and normalizes to `DriveInfo`.
//! The GUI filters to `removable && !system && !readOnly`; the elevated helper
//! re-validates independently before writing.

use crate::error::{FlashError, Result};
use crate::model::DriveInfo;

// Keep the device path for display and mix OS identity into the internal
// selection key where available. Never log hardware serials or show them as paths.
fn selection_id(path: &str, identity: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    match identity.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => format!("{path}#{:x}", Sha256::digest(id.as_bytes())),
        None => path.to_owned(),
    }
}

#[test]
fn different_serials_on_a_reused_path_invalidate_a_selection() {
    assert_ne!(selection_id("slot", Some("a")), selection_id("slot", Some("b")));
    assert_eq!(selection_id("slot", None), selection_id("slot", Some("  ")));
}

pub fn list_drives() -> Result<Vec<DriveInfo>> {
    #[cfg(target_os = "macos")]
    {
        macos::list()
    }
    #[cfg(target_os = "linux")]
    {
        linux::list()
    }
    #[cfg(target_os = "windows")]
    {
        windows::list()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Ok(vec![])
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use plist::Value;
    use std::process::Command;

    pub fn list() -> Result<Vec<DriveInfo>> {
        let out = Command::new("diskutil")
            .args(["list", "-plist", "physical"])
            .output()
            .map_err(|e| FlashError::Other(format!("diskutil: {e}")))?;
        let root: Value = plist::from_bytes(&out.stdout)
            .map_err(|e| FlashError::Other(format!("diskutil plist: {e}")))?;
        let whole = root
            .as_dictionary()
            .and_then(|d| d.get("WholeDisks"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut drives = Vec::new();
        for disk in whole {
            if let Some(id) = disk.as_string() {
                if let Some(info) = info_for(id) {
                    drives.push(info);
                }
            }
        }
        Ok(drives)
    }

    fn info_for(id: &str) -> Option<DriveInfo> {
        let out = Command::new("diskutil")
            .args(["info", "-plist", id])
            .output()
            .ok()?;
        let v: Value = plist::from_bytes(&out.stdout).ok()?;
        let d = v.as_dictionary()?;
        let getb = |k: &str| d.get(k).and_then(|x| x.as_boolean());
        let gets = |k: &str| d.get(k).and_then(|x| x.as_string()).map(|s| s.to_string());
        let geti = |k: &str| d.get(k).and_then(|x| x.as_signed_integer());

        let size = geti("TotalSize").or_else(|| geti("Size")).unwrap_or(0).max(0) as u64;
        let internal = getb("Internal").unwrap_or(true);
        let removable = getb("RemovableMedia").unwrap_or(false)
            || getb("Removable").unwrap_or(false)
            || !internal;
        let device = format!("/dev/{id}");
        let raw = format!("/dev/r{id}");
        let vendor = gets("MediaName").unwrap_or_default();
        let bus = gets("BusProtocol");
        let mount = gets("MountPoint").filter(|s| !s.is_empty());

        Some(DriveInfo {
            id: selection_id(&device, gets("SerialNumber").or_else(|| gets("DeviceTreePath")).as_deref()),
            device,
            raw_device: Some(raw),
            description: if vendor.is_empty() { id.to_string() } else { vendor },
            size_bytes: size,
            removable,
            system: internal, // internal physical disks are treated as system
            bus_type: bus,
            mountpoints: mount.into_iter().collect(),
            read_only: !getb("WritableMedia").or_else(|| getb("Writable")).unwrap_or(false),
        })
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use serde::Deserialize;
    use std::process::Command;

    #[derive(Deserialize)]
    struct LsblkRoot {
        blockdevices: Vec<Dev>,
    }
    #[derive(Deserialize)]
    struct Dev {
        name: String,
        #[serde(default)]
        size: Option<u64>,
        #[serde(rename = "type", default)]
        dtype: Option<String>,
        #[serde(default)]
        rm: Option<bool>,
        #[serde(default)]
        ro: Option<bool>,
        #[serde(default)]
        hotplug: Option<bool>,
        #[serde(default)]
        tran: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        vendor: Option<String>,
        #[serde(default)]
        serial: Option<String>,
        #[serde(default)]
        mountpoint: Option<String>,
        #[serde(default)]
        children: Vec<Dev>,
    }

    pub fn list() -> Result<Vec<DriveInfo>> {
        let out = Command::new("lsblk")
            .args(["--json", "-b", "-o", "NAME,SIZE,TYPE,RM,RO,HOTPLUG,TRAN,MODEL,VENDOR,SERIAL,MOUNTPOINT"])
            .output()
            .map_err(|e| FlashError::Other(format!("lsblk: {e}")))?;
        let root: LsblkRoot = serde_json::from_slice(&out.stdout)
            .map_err(|e| FlashError::Other(format!("lsblk json: {e}")))?;

        let mut drives = Vec::new();
        for dev in root.blockdevices {
            if dev.dtype.as_deref() != Some("disk") {
                continue;
            }
            let mut mounts = Vec::new();
            let mut is_system = false;
            collect_mounts(&dev, &mut mounts, &mut is_system);
            let device = format!("/dev/{}", dev.name);
            let removable = is_removable(&dev);
            let desc = format!(
                "{} {}",
                dev.vendor.clone().unwrap_or_default().trim(),
                dev.model.clone().unwrap_or_default().trim()
            )
            .trim()
            .to_string();
            drives.push(DriveInfo {
                id: selection_id(&device, dev.serial.as_deref()),
                device: device.clone(),
                raw_device: None,
                description: if desc.is_empty() { dev.name.clone() } else { desc },
                size_bytes: dev.size.unwrap_or(0),
                removable,
                system: is_system || !removable,
                bus_type: dev.tran.clone().map(|t| t.to_uppercase()),
                mountpoints: mounts,
                read_only: dev.ro.unwrap_or(false),
            });
        }
        Ok(drives)
    }

    fn is_removable(dev: &Dev) -> bool {
        if dev.rm.unwrap_or(false) || dev.tran.as_deref() == Some("usb") {
            return true;
        }
        // Some internal SD readers report RM=0, HOTPLUG=1 and no transport.
        // Do not turn every hotplug SATA/NVMe disk into a flash target.
        let mmc_slot = dev.name.strip_prefix("mmcblk")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        dev.hotplug.unwrap_or(false) && mmc_slot
            && matches!(dev.tran.as_deref(), None | Some("") | Some("mmc"))
    }

    #[test]
    fn builtin_card_reader_without_transport_and_hotplug_internal_disks() {
        let mut disk: Dev = serde_json::from_str(
            r#"{"name":"mmcblk0","type":"disk","rm":false,"hotplug":true}"#
        ).unwrap();
        assert!(is_removable(&disk));
        disk.hotplug = Some(false);
        assert!(!is_removable(&disk));
        disk.hotplug = Some(true);
        disk.name = "nvme0n1".into();
        assert!(!is_removable(&disk));
        disk.name = "sda".into();
        disk.tran = Some("usb".into());
        assert!(is_removable(&disk));
        disk.mountpoint = Some("/".into());
        let mut system = false;
        collect_mounts(&disk, &mut vec![], &mut system);
        assert!(system);
    }

    fn collect_mounts(dev: &Dev, out: &mut Vec<String>, system: &mut bool) {
        if let Some(mp) = &dev.mountpoint {
            if !mp.is_empty() {
                if matches!(mp.as_str(), "/" | "/home" | "/usr" | "/var" | "[SWAP]") || mp.starts_with("/boot") {
                    *system = true;
                }
                out.push(mp.clone());
            }
        }
        for c in &dev.children {
            collect_mounts(c, out, system);
        }
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use serde::Deserialize;
    use std::process::Command;

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Disk {
        number: u32,
        friendly_name: Option<String>,
        serial_number: Option<String>,
        size: u64,
        bus: String,
        is_system: bool,
        is_boot: bool,
        is_read_only: bool,
        is_offline: bool,
    }

    pub fn list() -> Result<Vec<DriveInfo>> {
        let out = Command::new("powershell")
            .args([
                "-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; ConvertTo-Json -Compress -InputObject @(Get-Disk | Select-Object Number,FriendlyName,SerialNumber,Size,IsSystem,IsBoot,IsReadOnly,IsOffline,@{Name='Bus';Expression={$_.BusType.ToString()}})",
            ])
            .output()
            .map_err(|e| FlashError::Other(format!("Get-Disk: {e}")))?;
        if !out.status.success() {
            return Err(FlashError::Other("Windows could not enumerate disks.".into()));
        }
        let disks: Vec<Disk> = serde_json::from_slice(&out.stdout)
            .map_err(|e| FlashError::Other(format!("Get-Disk JSON: {e}")))?;
        Ok(disks.into_iter().map(|d| {
            let device = format!(r"\\.\PhysicalDrive{}", d.number);
            let removable = matches!(d.bus.to_ascii_uppercase().as_str(), "USB" | "SD");
            DriveInfo {
                id: selection_id(&device, d.serial_number.as_deref()), device: device.clone(), raw_device: None,
                description: d.friendly_name.unwrap_or(device), size_bytes: d.size,
                removable, system: d.is_system || d.is_boot || !removable,
                bus_type: Some(d.bus), mountpoints: vec![],
                read_only: d.is_read_only || d.is_offline,
            }
        }).collect())
    }
}
