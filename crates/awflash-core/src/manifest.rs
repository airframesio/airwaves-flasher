//! Verify the publisher's detached signature, release tag and exact image.
//! Carry the signed text through IPC so the writer can verify offline.
use crate::{CatalogImage, FlashError, Result};
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use std::{io::Read, time::Duration};

pub const PREFIX: &str = "https://github.com/airframesio/airwaves-os/releases/download/";
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedManifest {
    sums: String,
    signature: String,
}

fn invalid() -> FlashError {
    FlashError::Download(
        "Could not authenticate this Airwaves OS release. Refresh the catalog and retry.".into(),
    )
}

fn identity(image: &CatalogImage) -> Result<(&str, &str)> {
    let (tag, file) = image
        .url
        .strip_prefix(PREFIX)
        .and_then(|s| s.split_once('/'))
        .ok_or_else(invalid)?;
    let version = tag.trim_start_matches('v');
    let version = version
        .strip_suffix("-dev")
        .or_else(|| version.strip_suffix("-beta"))
        .unwrap_or(version);
    if version != image.os_version
        || (tag.ends_with("-dev") && image.channel != "dev")
        || (tag.ends_with("-beta") && image.channel != "beta")
        || !crate::catalog::matches_channel(file, version, &image.channel)
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        || !file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || crate::catalog::parse_image_asset(file, version)
            .map(|v| v.0)
            .as_ref()
            != Some(&image.device)
    {
        return Err(invalid());
    }
    Ok((tag, file))
}
pub fn verify(image: &CatalogImage, proof: Option<&SignedManifest>) -> Result<()> {
    if !image.url.starts_with(PREFIX) {
        return Ok(());
    } // user-supplied catalog
    let (tag, name) = identity(image)?;
    let proof = proof.ok_or_else(invalid)?;
    if proof.sums.len() > 1024 * 1024 || proof.signature.len() > 8192 {
        return Err(invalid());
    }
    let key = PublicKey::decode(include_str!("airwaves.pub")).map_err(|_| invalid())?;
    let signature = Signature::decode(&proof.signature).map_err(|_| invalid())?;
    key.verify(proof.sums.as_bytes(), &signature, false)
        .map_err(|_| invalid())?;
    if signature.trusted_comment() != format!("Airwaves OS {tag} SHA256SUMS") {
        return Err(invalid());
    }
    let mut hashes = proof.sums.lines().filter_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let hash = fields.next()?;
        (fields.next() == Some(name) && fields.next().is_none()).then_some(hash)
    });
    let hash = hashes.next().ok_or_else(invalid)?;
    if hashes.next().is_some() || image.download_sha256.as_deref() != Some(hash) {
        return Err(invalid());
    }
    Ok(())
}

/// A cached image may be retried offline. The caller enforces cache age.
/// Cached proof is untrusted and must still authenticate this exact asset.
pub fn read_cached(image: &CatalogImage, path: &std::path::Path) -> Option<SignedManifest> {
    if !image.url.starts_with(PREFIX) || !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let proof: SignedManifest = serde_json::from_reader(file.take(2 * 1024 * 1024)).ok()?;
    verify(image, Some(&proof)).ok()?;
    Some(proof)
}

pub fn fetch(image: &CatalogImage) -> Result<Option<SignedManifest>> {
    if !image.url.starts_with(PREFIX) {
        return Ok(None);
    }
    let (tag, _) = identity(image)?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(25))
        .https_only(true)
        .build()?;
    let get = |name: &str, max: u64| -> Result<String> {
        let mut contents = String::new();
        client
            .get(format!("{PREFIX}{tag}/{name}"))
            .send()?
            .error_for_status()?
            .take(max + 1)
            .read_to_string(&mut contents)?;
        if contents.len() as u64 > max {
            return Err(invalid());
        }
        Ok(contents)
    };
    let proof = SignedManifest {
        sums: get("SHA256SUMS", 1024 * 1024)?,
        signature: get("SHA256SUMS.minisig", 8192)?,
    };
    verify(image, Some(&proof))?;
    Ok(Some(proof))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authenticate_published_release_and_reject_substitutions() {
        let mut proof = SignedManifest {
            sums: include_str!("../tests/release/SHA256SUMS").into(),
            signature: include_str!("../tests/release/SHA256SUMS.minisig").into(),
        };
        let mut image:CatalogImage=serde_json::from_value(serde_json::json!({
            "id":"rpi4b-stable-1.0.79","device":"rpi4b","channel":"stable","osVersion":"1.0.79","name":"Pi",
            "url":format!("{PREFIX}v1.0.79/Airwaves_OS_1.0.79_Rpi4b_noble_current_6.18.68_minimal.img.xz"),
            "compression":"xz","downloadSha256":&proof.sums[..64]
        })).unwrap();
        verify(&image, Some(&proof)).unwrap();
        assert!(verify(&image, None).is_err());
        let cache = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(cache.path(), serde_json::to_vec(&proof).unwrap()).unwrap();
        assert!(read_cached(&image, cache.path()).is_some());
        image.device = "uefi-x86".into();
        assert!(read_cached(&image, cache.path()).is_none());
        assert!(verify(&image, Some(&proof)).is_err());
        image.device = "rpi4b".into();
        image.download_sha256 = Some("0".repeat(64));
        assert!(verify(&image, Some(&proof)).is_err());
        proof.sums.replace_range(..64, &"0".repeat(64));
        std::fs::write(cache.path(), serde_json::to_vec(&proof).unwrap()).unwrap();
        assert!(read_cached(&image, cache.path()).is_none());
        assert!(verify(&image, Some(&proof)).is_err());
    }
}
