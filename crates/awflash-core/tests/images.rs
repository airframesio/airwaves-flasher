//! These tests invoke the real decoder, validation, writer and read-back loop.
//! All paths live in a private temp directory. No device is enumerated or opened.
use awflash_core::{flash, inspect::inspect_image, progress::new_cancel, *};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::atomic::Ordering;

fn request(dir: &Path, name: &str, data: &[u8]) -> FlashRequest {
    let path = dir.join(name);
    fs::write(&path, data).unwrap();
    let file = inspect_image(path.to_str().unwrap()).unwrap();
    serde_json::from_value(serde_json::json!({
        "source":{"kind":"local","file":file},
        "device":{"id":"fixture","device":dir.join("test-output"),"description":"fixture",
                  "sizeBytes":8*1024*1024,"removable":false,"system":false},
        "customization":{"enabled":true,"hostname":"do-not-write","wifi":{"ssid":"test"}},
        "verify":true, "eject":false
    }))
    .unwrap()
}

fn gzip(raw: &[u8]) -> Vec<u8> {
    let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    w.write_all(raw).unwrap();
    w.finish().unwrap()
}

fn xz(raw: &[u8]) -> Vec<u8> {
    let mut w = liblzma::write::XzEncoder::new(Vec::new(), 1);
    w.write_all(raw).unwrap();
    w.finish().unwrap()
}

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, data) in entries {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn writes_supported_formats_and_never_provisions_custom_media() {
    let raw = vec![0x5a; 9192];
    for (name, bytes) in [
        ("system.IMG", raw.clone()),
        ("device.iso", raw.clone()),
        ("backup.raw", raw.clone()),
        ("system.img.xz", xz(&raw)),
        ("disk.img.gz", gzip(&raw)),
        (
            "disk.zstd",
            zstd::stream::encode_all(raw.as_slice(), 1).unwrap(),
        ),
        (
            "disk.zip",
            archive(&[("readme.txt", b"ignore"), ("inside/disk.img", &raw)]),
        ),
        ("multi.xz", [xz(&raw[..650]), xz(&raw[650..])].concat()),
        ("multi.gz", [gzip(&raw[..650]), gzip(&raw[650..])].concat()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut req = request(dir.path(), name, &bytes);
        let ImageSource::Local { file } = &mut req.source else {
            unreachable!()
        };
        file.expected_sha256 = Some(format!("{:X}", Sha256::digest(&bytes)));
        if name == "disk.zip" {
            assert_eq!(file.archive_entry.as_deref(), Some("inside/disk.img"));
            assert_eq!(file.extract_size, Some(raw.len() as u64));
        }
        let mut phases = vec![];
        flash::run_dry_run(&req, &mut |p| phases.push(p.phase), &new_cancel()).unwrap();
        assert!(phases.contains(&FlashPhase::Checking));
        assert!(phases.contains(&FlashPhase::Verifying));
        assert!(!phases.contains(&FlashPhase::Configuring));
        assert_eq!(phases.last(), Some(&FlashPhase::Done));
        let out = fs::read(&req.device.device).unwrap();
        assert_eq!(&out[..raw.len()], raw, "{name}");
        assert!(out[raw.len()..].iter().all(|b| *b == 0));
    }
}

#[test]
fn rejects_non_images_and_ambiguous_archives_in_picker() {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in [
        ("blank.img", vec![]),
        ("notes.txt", vec![1; 4096]),
        ("fake.img.xz", vec![4; 4096]),
        ("update.tar.gz", gzip(&[42; 4096])),
        ("bad.zip", archive(&[("readme.txt", b"hi")])),
        (
            "two.zip",
            archive(&[("one.img", &[3; 512]), ("two.iso", &[5; 512])]),
        ),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, bytes).unwrap();
        assert!(inspect_image(path.to_str().unwrap()).is_err(), "{name}");
    }
}

fn refused(req: &FlashRequest) -> FlashError {
    let mut started = false;
    let err = flash::run_dry_run(
        req,
        &mut |p| started |= p.phase == FlashPhase::Writing,
        &new_cancel(),
    )
    .unwrap_err();
    assert!(!started && !Path::new(&req.device.device).exists());
    err
}

#[test]
fn corruption_bad_hash_and_changed_source_stop_before_write() {
    let dir = tempfile::tempdir().unwrap();
    let data = vec![7; 8192];
    let mut broken = gzip(&data);
    broken.pop();
    refused(&request(dir.path(), "bad.gz", &broken));
    let mut broken = xz(&data);
    broken.truncate(broken.len() - 6);
    refused(&request(dir.path(), "bad.xz", &broken));
    let mut tar = data.clone();
    tar[257..262].copy_from_slice(b"ustar");
    refused(&request(dir.path(), "archive.gz", &gzip(&tar)));
    let mut req = request(dir.path(), "test.img", &data);
    if let ImageSource::Local { file } = &mut req.source {
        file.expected_sha256 = Some("0".repeat(64));
    }
    assert!(refused(&req).to_string().contains("SHA-256"));
    let req = request(dir.path(), "test.img", &data);
    fs::write(dir.path().join("test.img"), &data[..1024]).unwrap();
    assert!(refused(&req).to_string().contains("changed"));
}

#[test]
fn capacity_checks_expansion_and_sector_padding_even_without_readback() {
    let dir = tempfile::tempdir().unwrap();
    let mut req = request(dir.path(), "big.gz", &gzip(&[1; 8193]));
    req.verify = false;
    for size in [0, 4096, 8193] {
        req.device.size_bytes = size;
        assert!(matches!(refused(&req), FlashError::InsufficientSpace));
    }
}

#[test]
fn cancelled_preflight_and_existing_targets_are_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let req = request(dir.path(), "disk.img", &[4; 4096]);
    let cancel = new_cancel();
    let result = flash::run_dry_run(
        &req,
        &mut |p| {
            if p.phase == FlashPhase::Checking {
                cancel.store(true, Ordering::Relaxed);
            }
        },
        &cancel,
    );
    assert!(matches!(result, Err(FlashError::Cancelled)));
    assert!(!Path::new(&req.device.device).exists());
    fs::write(&req.device.device, b"preserve me").unwrap();
    assert!(flash::run_dry_run(&req, &mut |_| {}, &new_cancel()).is_err());
    assert!(matches!(
        flash::run_flash(&req, &mut |_| {}, &new_cancel()),
        Err(FlashError::UnsafeTarget)
    ));
    assert_eq!(fs::read(&req.device.device).unwrap(), b"preserve me");
}

#[test]
fn downloaded_release_keeps_both_digests_and_minimum_storage() {
    let dir = tempfile::tempdir().unwrap();
    let raw = [0x5a; 4096];
    let compressed = gzip(&raw);
    let mut req = request(dir.path(), "release.gz", &compressed);
    req.customization.enabled = false;
    req.verify = false;
    let mut image: CatalogImage = serde_json::from_value(serde_json::json!({
        "id":"test", "device":"rpi4b","channel":"stable","osVersion":"1.0.77",
        "name":"Airwaves OS", "url":"https://example.invalid/release.gz", "compression":"gz",
        "downloadSha256":format!("{:x}",Sha256::digest(&compressed)),
        "sha256":"0".repeat(64)
    }))
    .unwrap();
    let path = dir.path().join("release.gz").to_string_lossy().to_string();
    let source = |i: &CatalogImage| ImageSource::Downloaded {
        path: path.clone(),
        proof: None,
        image: i.clone(),
    };
    req.source = source(&image);
    assert!(refused(&req).to_string().contains("Expanded image SHA-256"));
    image.sha256 = Some(format!("{:x}", Sha256::digest(raw)));
    image.min_storage_bytes = Some(req.device.size_bytes + 1);
    req.source = source(&image);
    assert!(matches!(refused(&req), FlashError::InsufficientSpace));
    image.min_storage_bytes = None;
    req.source = source(&image);
    flash::run_dry_run(&req, &mut |_| {}, &new_cancel()).unwrap();
    assert_eq!(fs::read(&req.device.device).unwrap(), raw);
}
