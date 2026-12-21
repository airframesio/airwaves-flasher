//! Combine the official board catalog with published disk images. A newer OS
//! release may only contain updates, or images for a subset of boards.

use crate::error::{FlashError, Result};
use crate::model::{Catalog, CatalogDevice, CatalogImage, Compression};
use serde::Deserialize;

pub const GITHUB_REPO: &str = "airframesio/airwaves-os";
const DEFAULT_CATALOG: &str =
    "https://raw.githubusercontent.com/airframesio/airwaves-os/main/flasher/catalog.json";
const USER_AGENT: &str = concat!("airwaves-os-flasher/", env!("CARGO_PKG_VERSION"));

const MIN_VERSION: (u32, u32, u32) = (1, 0, 37);

fn version(v: &str) -> Option<(u32, u32, u32)> {
    let mut fields = v.trim_start_matches(['v', 'V']).split('.');
    let parsed = (
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
        fields.next()?.parse().ok()?,
    );
    fields.next().is_none().then_some(parsed)
}

fn version_supported(v: &str, channel: &str) -> bool {
    match version(v) {
        Some(n) if (1..20).contains(&n.0) => match channel {
            "stable" | "beta" => n >= MIN_VERSION,
            "dev" => true,
            _ => false,
        },
        _ => false,
    }
}

/// Drop unsupported images, then any device left with no images.
fn prune(cat: &mut Catalog) {
    cat.images
        .retain(|i| version_supported(&i.os_version, &i.channel));
    let used: std::collections::HashSet<String> =
        cat.images.iter().map(|i| i.device.clone()).collect();
    cat.devices.retain(|d| used.contains(&d.id));
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .expect("reqwest client")
}

fn catalog_url(input: &str) -> &str {
    let trimmed = input.trim();
    if trimmed.trim_end_matches('/') == DEFAULT_CATALOG {
        DEFAULT_CATALOG
    } else {
        trimmed
    }
}

/// Custom catalogs remain authoritative. Only enrich the default catalog.
pub async fn fetch_catalog(url: &str) -> Result<Catalog> {
    let url = catalog_url(url);
    let mut remote = fetch_catalog_json(url).await;
    if url != DEFAULT_CATALOG && remote.is_ok() {
        return remote;
    }
    let github = fetch_from_github().await.and_then(|releases| {
        if let Ok(cat) = &mut remote {
            exclude_incomplete(cat, &releases);
        }
        from_releases(releases)
    });
    match (remote, github) {
        (Ok(mut cat), Ok(github)) => {
            merge_published(&mut cat, github);
            Ok(cat)
        }
        (Ok(cat), Err(err)) if cat.images.is_empty() => Err(err),
        (Ok(mut cat), Err(_)) => {
            cat.source = Some("catalog-only".into());
            Ok(cat)
        }
        (Err(_), Ok(github)) => Ok(github),
        (Err(remote_err), Err(gh_err)) => Err(FlashError::Download(format!(
            "catalog unavailable ({remote_err}); GitHub fallback failed ({gh_err})"
        ))),
    }
}

fn merge_published(cat: &mut Catalog, github: Catalog) {
    for device in github.devices {
        if !cat.devices.iter().any(|d| d.id == device.id) {
            cat.devices.push(device);
        }
    }
    for img in github.images {
        if let Some(existing) = cat.images.iter_mut().find(|i| {
            i.device == img.device && i.channel == img.channel && i.os_version == img.os_version
        }) {
            // A digest identifies bytes at this URL, not every build of a version.
            if existing.url == img.url {
                existing.download_size = img.download_size;
                if existing.download_sha256.is_none() {
                    existing.download_sha256 = img.download_sha256;
                }
            }
        } else {
            cat.images.push(img);
        }
    }
    mark_latest(&mut cat.images);
    cat.source = Some("combined".into());
}

async fn fetch_catalog_json(url: &str) -> Result<Catalog> {
    let resp = client().get(url).send().await?;
    if !resp.status().is_success() {
        return Err(FlashError::Download(format!("HTTP {}", resp.status())));
    }
    let cat: Catalog = resp
        .json()
        .await
        .map_err(|e| FlashError::Download(format!("invalid catalog JSON: {e}")))?;
    validate_inventory(cat, url)
}

fn validate_inventory(mut cat: Catalog, url: &str) -> Result<Catalog> {
    if url == DEFAULT_CATALOG {
        cat.images.retain(|image| {
            image.url.starts_with(crate::manifest::PREFIX)
                && version(&image.os_version).is_some_and(|v| v >= (1, 0, 41))
        });
    }
    prune(&mut cat);
    // A reachable custom feed can deliberately offer zero compatible images.
    // Do not silently replace that inventory with another publisher's releases.
    if cat.schema != 1 || (url == DEFAULT_CATALOG && cat.images.is_empty()) {
        return Err(FlashError::Download("no supported catalog images".into()));
    }
    cat.source.get_or_insert_with(|| "remote".into());
    Ok(cat)
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    state: String,
    digest: Option<String>,
}

fn has_signing_assets(rel: &GhRelease) -> bool {
    ["SHA256SUMS", "SHA256SUMS.minisig"].iter().all(|required| {
        rel.assets
            .iter()
            .any(|a| a.name == *required && a.state == "uploaded" && a.size > 0)
    })
}

// The API lists only recent tags. Absence from this page says nothing about
// older catalog entries. An observed tag missing its signing assets does.
fn exclude_incomplete(cat: &mut Catalog, releases: &[GhRelease]) {
    let incomplete: std::collections::HashSet<&str> = releases
        .iter()
        .filter(|rel| !has_signing_assets(rel))
        .map(|rel| rel.tag_name.as_str())
        .collect();
    cat.images.retain(|image| {
        !image
            .url
            .strip_prefix(crate::manifest::PREFIX)
            .and_then(|url| url.split_once('/'))
            .is_some_and(|(tag, _)| incomplete.contains(tag))
    });
    prune(cat);
    mark_latest(&mut cat.images);
}

async fn fetch_from_github() -> Result<Vec<GhRelease>> {
    let url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases?per_page=50");
    let resp = client()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(FlashError::Download(format!(
            "GitHub HTTP {}",
            resp.status()
        )));
    }
    let releases: Vec<GhRelease> = resp
        .json()
        .await
        .map_err(|e| FlashError::Download(format!("invalid GitHub JSON: {e}")))?;

    Ok(releases)
}

fn from_releases(releases: Vec<GhRelease>) -> Result<Catalog> {
    let mut images: Vec<CatalogImage> = Vec::new();
    let mut devices = Vec::new();
    for rel in releases {
        if rel.draft || rel.published_at.is_none() {
            continue;
        }
        let tag = rel.tag_name.trim_start_matches('v');
        let (os_version, channel) = if let Some(v) = tag.strip_suffix("-dev") {
            (v, "dev")
        } else if let Some(v) = tag.strip_suffix("-beta") {
            (v, "beta")
        } else {
            (tag, if rel.prerelease { "beta" } else { "stable" })
        };
        if !version_supported(os_version, channel) || version(os_version) < Some((1, 0, 41)) {
            continue;
        }

        // Releases may be visible before their signing step has finished.
        // Never offer an image we already know cannot be authenticated.
        if !has_signing_assets(&rel) {
            continue;
        }

        for asset in rel.assets {
            let Some((slug, ext)) = parse_image_asset(&asset.name, os_version) else {
                continue;
            };
            if !matches_channel(&asset.name, os_version, channel) {
                continue;
            }
            let Some(digest) = asset
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
            else {
                continue;
            };
            if asset.state != "uploaded"
                || asset.size == 0
                || digest.len() != 64
                || !digest.bytes().all(|c| c.is_ascii_hexdigit())
                || asset.browser_download_url
                    != format!(
                        "https://github.com/{GITHUB_REPO}/releases/download/{}/{}",
                        rel.tag_name, asset.name
                    )
            {
                continue;
            }
            let id = format!("{slug}-{channel}-{os_version}");
            if images.iter().any(|i| i.id == id) {
                continue;
            }
            if !devices.iter().any(|d: &CatalogDevice| d.id == slug) {
                devices.push(make_device(&slug));
            }
            let live = slug == "liveusb-x86";
            images.push(CatalogImage {
                id,
                name: format!("Airwaves OS {os_version} ({slug})"),
                device: slug,
                channel: channel.into(),
                os_version: os_version.into(),
                codename: None,
                released: rel.published_at.clone(),
                notes: None,
                notes_url: Some(rel.html_url.clone()),
                url: asset.browser_download_url,
                compression: ext,
                download_size: asset.size,
                extract_size: 0,
                download_sha256: Some(digest.to_owned()),
                sha256: None,
                // Account for the usable capacity of nominal 16 GB media.
                min_storage_bytes: Some(if live {
                    asset.size
                } else {
                    14 * 1024 * 1024 * 1024
                }),
                latest: None,
            });
        }
    }

    if images.is_empty() {
        return Err(FlashError::Download(
            "no supported Airwaves OS image assets found in GitHub releases".into(),
        ));
    }

    // mark the newest image per device+channel
    mark_latest(&mut images);

    let channels = vec!["stable".to_string(), "beta".to_string(), "dev".to_string()];

    Ok(Catalog {
        schema: 1,
        name: "Airwaves OS".into(),
        updated: None,
        channels,
        devices,
        images,
        source: Some("github".into()),
    })
}

pub(crate) fn matches_channel(name: &str, version: &str, channel: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("airwaves_os_")
        .or_else(|| lower.strip_prefix("airwaves-os-"))
    else {
        return false;
    };
    let build = rest
        .strip_prefix("liveusb_")
        .unwrap_or(rest)
        .split('_')
        .next()
        .unwrap_or("");
    match build
        .strip_prefix(version)
        .and_then(|tail| tail.strip_prefix('-'))
    {
        Some(suffix @ ("beta" | "dev")) => suffix == channel,
        _ => true,
    }
}

/// Current Armbian names carry the version (optionally a build hash), then
/// the board ID. Never present the separate LiveUSB installer as a board.
pub(crate) fn parse_image_asset(name: &str, version: &str) -> Option<(String, Compression)> {
    let lower = name.to_ascii_lowercase();
    let compression = Compression::from_name(&lower);
    if compression == Compression::None {
        return None;
    }
    let stem = lower.rsplit_once('.')?.0.strip_suffix(".img")?;
    let rest = stem
        .strip_prefix("airwaves_os_")
        .or_else(|| stem.strip_prefix("airwaves-os-"))?;
    if let Some(live) = rest.strip_prefix("liveusb_") {
        let (build, flavor) = live.split_once("_x86_uefi_")?;
        let (base, suffix) = build.split_once('-').unwrap_or((build, "release"));
        return (base == version
            && !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
            && !flavor.is_empty()
            && flavor
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .then_some(("liveusb-x86".into(), compression));
    }
    let board = if let Some((build, fields)) = rest.split_once('_') {
        let base = build.split_once('-').map_or(build, |(v, _)| v);
        if base != version {
            return None;
        }
        fields.split('_').next()?
    } else {
        // Older images used <board>-<version>.img.xz.
        rest.strip_suffix(version)?.strip_suffix('-')?
    };
    if board.is_empty()
        || board == "liveusb"
        || !board
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    Some((board.to_string(), compression))
}

fn mark_latest(images: &mut [CatalogImage]) {
    use std::collections::HashMap;
    let mut best: HashMap<(String, String), usize> = HashMap::new();
    for (i, img) in images.iter().enumerate() {
        let key = (img.device.clone(), img.channel.clone());
        match best.get(&key) {
            Some(&j) if version(&images[j].os_version) >= version(&img.os_version) => {}
            _ => {
                best.insert(key, i);
            }
        }
    }
    let latest_idx: std::collections::HashSet<usize> = best.values().copied().collect();
    for (i, img) in images.iter_mut().enumerate() {
        img.latest = Some(latest_idx.contains(&i));
    }
}

fn make_device(slug: &str) -> CatalogDevice {
    let (name, icon, arch, vendor, desc) = match slug {
        "rpi4b" | "raspberrypi-3-4" => (
            "Raspberry Pi 3 / 4",
            "rpi",
            "arm64",
            "Raspberry Pi",
            "64-bit Rpi4b image for Pi 3 and 4. Does not support Pi 5, 500 or CM5.",
        ),
        "liveusb-x86" => (
            "Live USB installer (x86 UEFI)",
            "x86",
            "amd64",
            "PC / x86",
            "Boot from USB to try Airwaves OS or start the interactive installer.",
        ),
        "uefi-x86" => (
            "PC / Mini-PC (x86 UEFI)",
            "x86",
            "amd64",
            "PC / x86",
            "64-bit UEFI PCs and virtual machines.",
        ),
        "rock-5b" => ("Radxa ROCK 5B", "rock", "arm64", "Radxa", "RK3588 board."),
        "orangepi5" => (
            "Orange Pi 5",
            "orangepi",
            "arm64",
            "Orange Pi",
            "RK3588S board.",
        ),
        _ => (slug, "sbc", "", "", "Airwaves OS board image."),
    };
    CatalogDevice {
        id: slug.into(),
        name: name.into(),
        description: desc.into(),
        icon: icon.into(),
        arch: arch.into(),
        vendor: (!vendor.is_empty()).then(|| vendor.into()),
        tags: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, name: &str) -> GhRelease {
        GhRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            published_at: Some("2026-12-20T00:00:00Z".into()),
            html_url: format!("https://github.com/{GITHUB_REPO}/releases/tag/{tag}"),
            assets: [name, "SHA256SUMS", "SHA256SUMS.minisig"]
                .into_iter()
                .map(|name| GhAsset {
                    name: name.into(),
                    browser_download_url: format!(
                        "https://github.com/{GITHUB_REPO}/releases/download/{tag}/{name}"
                    ),
                    size: 123,
                    state: "uploaded".into(),
                    digest: Some(format!("sha256:{}", "ab".repeat(32))),
                })
                .collect(),
        }
    }

    #[test]
    fn unsigned_release_does_not_hide_last_signed_build() {
        let mut next = release("v1.0.80", "Airwaves_OS_1.0.80_Rpi4b_noble.img.xz");
        next.assets.pop();
        let signed = release("v1.0.79", "Airwaves_OS_1.0.79_Rpi4b_noble.img.xz");
        let cat = from_releases(vec![next, signed]).unwrap();
        assert_eq!(cat.images.len(), 1);
        assert_eq!(cat.images[0].os_version, "1.0.79");
    }

    #[test]
    fn drop_only_observed_incomplete_tags_from_json_feed() {
        let recent = || release("v1.0.80", "Airwaves_OS_1.0.80_Rpi4b_noble.img.xz");
        let mut json = from_releases(vec![
            recent(),
            release("v1.0.79", "Airwaves_OS_1.0.79_Rpi4b_noble.img.xz"),
        ])
        .unwrap();
        exclude_incomplete(&mut json, &[]);
        assert_eq!(json.images.len(), 2);
        let mut unsigned = recent();
        unsigned.assets.pop();
        exclude_incomplete(&mut json, &[unsigned]);
        assert_eq!(json.images.len(), 1);
        assert_eq!(json.images[0].os_version, "1.0.79");
        assert_eq!(json.images[0].latest, Some(true));
    }

    #[test]
    fn live_usb_build_variants() {
        let beta = "Airwaves_OS_LiveUSB_1.0.80-beta_x86_UEFI_trixie.img.xz";
        assert!(!matches_channel(beta, "1.0.80", "stable"));
        assert!(matches_channel(beta, "1.0.80", "beta"));
        for suffix in ["", "-beta", "-dev", "-d9ab176"] {
            let name = format!("Airwaves_OS_LiveUSB_1.0.80{suffix}_x86_UEFI_trixie.img.xz");
            assert_eq!(parse_image_asset(&name, "1.0.80").unwrap().0, "liveusb-x86");
            assert!(parse_image_asset(&name, "1.0.79").is_none());
        }
    }

    #[test]
    fn separate_live_usb_and_skip_unsigned_legacy_and_update_archives() {
        let cat = from_releases(vec![
            release("v1.0.79", "airwaves-manager-arm64.tar"),
            release(
                "v1.0.77",
                "Airwaves_OS_1.0.77_Uefi-x86_trixie_current_6.18.70_minimal.img.xz",
            ),
            release(
                "v1.0.77",
                "Airwaves_OS_1.0.77_Rpi4b_noble_current_6.18.68_minimal.img.xz",
            ),
            release(
                "v1.0.77",
                "Airwaves_OS_LiveUSB_1.0.77_x86_UEFI_trixie.img.xz",
            ),
            release(
                "1.0.38-dev",
                "Airwaves_OS_1.0.38-d9ab176_Rock-5b-plus_trixie_vendor_6.1.115_minimal.img.xz",
            ),
        ])
        .unwrap();
        assert_eq!(cat.images.len(), 3);
        assert_eq!(cat.images[0].id, "uefi-x86-stable-1.0.77");
        assert_eq!(cat.images[1].id, "rpi4b-stable-1.0.77");
        assert_eq!(cat.devices[1].name, "Raspberry Pi 3 / 4");
        assert_eq!(cat.images[2].id, "liveusb-x86-stable-1.0.77");
        assert_eq!(
            cat.images[2].min_storage_bytes,
            Some(cat.images[2].download_size)
        );
        assert_eq!(cat.images[0].download_sha256, Some("ab".repeat(32)));
        assert!(cat.images[0].sha256.is_none());
    }

    #[test]
    fn reject_incomplete_assets_and_mismatched_versions() {
        let valid = || release("v1.0.77", "Airwaves_OS_1.0.77_Rpi4b_noble.img.xz");
        let mut draft = valid();
        draft.draft = true;
        let mut missing = valid();
        missing.assets[0].digest = None;
        let mut partial = valid();
        partial.assets[0].state = "starter".into();
        let mut malformed = valid();
        malformed.assets[0].digest = Some("sha256:abc".into());
        let mut wrong = valid();
        wrong.assets[0].name = "Airwaves_OS_1.0.76_Rpi4b_noble.img.xz".into();
        assert!(from_releases(vec![draft, missing, partial, malformed, wrong]).is_err());
    }

    #[test]
    fn normalize_official_url_without_rewriting_custom_paths() {
        assert_eq!(
            catalog_url(&format!("  {DEFAULT_CATALOG}/  ")),
            DEFAULT_CATALOG
        );
        assert_eq!(
            catalog_url(" https://example.org/catalog/ "),
            "https://example.org/catalog/"
        );
        let custom = format!("{DEFAULT_CATALOG}?channel=beta");
        assert_eq!(catalog_url(&custom), custom);
    }

    #[test]
    fn merge_only_backfills_a_digest_for_the_same_url() {
        let github = from_releases(vec![release(
            "v1.0.77",
            "Airwaves_OS_1.0.77_Rpi4b_noble.img.xz",
        )])
        .unwrap();
        let mut curated = github.clone();
        curated.images[0].download_sha256 = None;
        curated.images[0].download_size = 100;
        curated.images[0].notes = Some("Board notes".into());
        merge_published(&mut curated, github.clone());
        assert_eq!(curated.images[0].download_sha256, Some("ab".repeat(32)));
        assert_eq!(curated.images[0].download_size, 123);
        assert_eq!(curated.images[0].notes.as_deref(), Some("Board notes"));

        curated.images[0].download_sha256 = Some("cd".repeat(32));
        merge_published(&mut curated, github.clone());
        assert_eq!(curated.images[0].download_sha256, Some("cd".repeat(32)));

        curated.images[0].download_sha256 = None;
        curated.images[0].url.push_str("?different-build");
        merge_published(&mut curated, github);
        assert!(curated.images[0].download_sha256.is_none());
    }

    #[test]
    fn authoritative_empty_custom_inventory_survives_filtering() {
        let mut feed = from_releases(vec![release(
            "v1.0.77",
            "Airwaves_OS_1.0.77_Rpi4b_noble.img.xz",
        )])
        .unwrap();
        feed.images[0].os_version = "1.0.1".into();
        let custom =
            validate_inventory(feed.clone(), "https://example.invalid/catalog.json").unwrap();
        assert!(custom.images.is_empty() && custom.devices.is_empty());
        assert!(validate_inventory(feed, DEFAULT_CATALOG).is_err());
    }

    #[test]
    fn merge_keeps_curated_metadata_and_marks_latest_numerically_per_channel() {
        let mut old = from_releases(vec![release(
            "v1.0.99",
            "Airwaves_OS_rock-5b-1.0.99.img.xz",
        )])
        .unwrap();
        old.images[0].notes = Some("Curated".into());
        let mut beta = release("v1.0.101", "Airwaves_OS_1.0.101_Rock-5b_test.img.xz");
        beta.prerelease = true;
        let new = from_releases(vec![
            release("v1.0.99", "Airwaves_OS_rock-5b-1.0.99.img.xz"),
            release("v1.0.100", "Airwaves_OS_1.0.100_Rock-5b_test.img.xz"),
            beta,
        ])
        .unwrap();
        merge_published(&mut old, new);
        assert_eq!(old.devices.len(), 1);
        assert_eq!(old.images.len(), 3);
        assert_eq!(old.images[0].notes.as_deref(), Some("Curated"));
        assert_eq!(old.images[0].latest, Some(false));
        assert_eq!(old.images[1].latest, Some(true));
        assert_eq!(old.images[2].channel, "beta");
        assert_eq!(old.images[2].latest, Some(true));
    }
}
