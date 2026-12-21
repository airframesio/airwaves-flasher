//! Fast, read-only picker inspection. The writer validates again on its own
//! handle and decodes the entire stream before touching the destination.
use crate::error::{FlashError, Result};
use crate::model::{Compression, LocalImage};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub fn sniff_compression(head: &[u8], _name: &str) -> Compression {
    if head.starts_with(b"\xfd7zXZ\0") {
        Compression::Xz
    } else if head.starts_with(b"\x1f\x8b") {
        Compression::Gz
    } else if head.starts_with(b"\x28\xb5\x2f\xfd") {
        Compression::Zst
    } else if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        Compression::Zip
    } else {
        Compression::None
    }
}

fn disk_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".img", ".raw", ".iso"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

pub(crate) fn zip_error(e: zip::result::ZipError) -> FlashError {
    FlashError::Image(format!("ZIP: {e}"))
}

pub(crate) fn zip_member<R: Read + Seek>(archive: &mut zip::ZipArchive<R>) -> Result<usize> {
    let mut selected = None;
    for i in 0..archive.len() {
        let entry = archive.by_index_raw(i).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?;
        if !entry.is_file() || !disk_name(&name) || name.starts_with("__MACOSX/") {
            continue;
        }
        if entry.encrypted() || entry.size() == 0 || selected.replace(i).is_some() {
            return Err(FlashError::Image(
                "Choose a ZIP containing exactly one nonempty, unencrypted IMG, RAW or ISO file."
                    .into(),
            ));
        }
    }
    selected.ok_or_else(|| FlashError::Image("No IMG, RAW or ISO disk image in this ZIP.".into()))
}

pub(crate) fn open_file(path: &str) -> Result<File> {
    let meta = std::fs::metadata(path).map_err(io)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(FlashError::Image(
            "Choose a nonempty, regular disk image file.".into(),
        ));
    }
    File::open(path).map_err(io)
}

pub fn inspect_image(path: &str) -> Result<LocalImage> {
    let mut file = open_file(path)?;
    inspect_open(&mut file, path, None)
}

pub(crate) fn inspect_open(
    f: &mut File,
    path: &str,
    catalog_format: Option<Compression>,
) -> Result<LocalImage> {
    let meta = f.metadata().map_err(io)?;
    let size = meta.len();
    if !meta.is_file() || size == 0 {
        return Err(FlashError::Image(
            "The selected file is empty or unavailable.".into(),
        ));
    }
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().to_string());
    let name = Path::new(path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut head = [0u8; 8];
    f.rewind().map_err(io)?;
    f.read_exact(&mut head).map_err(io)?;
    f.rewind().map_err(io)?;
    let compression = sniff_compression(&head, &name);
    let expected = catalog_format.unwrap_or_else(|| Compression::from_name(&name));
    if compression != expected {
        return Err(FlashError::Image(
            "The file header and compression format disagree. Check the file or download it again."
                .into(),
        ));
    }
    if catalog_format.is_none() {
        let lower = name.to_ascii_lowercase();
        let base = lower.rsplit_once('.').map(|x| x.0).unwrap_or("");
        if (compression == Compression::None && !disk_name(&name))
            || lower.ends_with(".tgz")
            || base.ends_with(".tar")
        {
            return Err(FlashError::Image("Choose an IMG, RAW or ISO disk image, optionally compressed with XZ, GZ, ZST or ZIP. Update archives cannot be flashed.".into()));
        }
    }
    let (extract_size, archive_entry) = match compression {
        Compression::None => (Some(size), None),
        Compression::Zip => {
            let mut archive = zip::ZipArchive::new(&mut *f).map_err(zip_error)?;
            let idx = zip_member(&mut archive)?;
            let entry = archive.by_index(idx).map_err(zip_error)?;
            (Some(entry.size()), Some(entry.name().map_err(zip_error)?.into_owned()))
        }
        Compression::Xz => (xz_uncompressed_size(f).ok(), None),
        _ => (None, None),
    };
    Ok(LocalImage {
        path: path.to_owned(),
        name,
        size,
        compression,
        extract_size,
        archive_entry,
        modified,
        expected_sha256: None,
        airwaves_os: false,
    })
}

fn io(e: std::io::Error) -> FlashError {
    FlashError::Image(e.to_string())
}
/// Parse the (single-stream) xz index footer to get the total uncompressed
/// size without decompressing. Returns Err if the layout is unexpected.
fn xz_uncompressed_size(f: &mut File) -> Result<u64> {
    let len = f
        .metadata()
        .map_err(|e| FlashError::Image(e.to_string()))?
        .len();
    if len < 12 {
        return Err(FlashError::Image("xz too short".into()));
    }
    // stream footer: CRC32(4) | backward_size(4 LE) | stream_flags(2) | "YZ"(2)
    let mut footer = [0u8; 12];
    f.seek(SeekFrom::Start(len - 12)).map_err(io)?;
    f.read_exact(&mut footer).map_err(io)?;
    if footer[10] != 0x59 || footer[11] != 0x5A {
        return Err(FlashError::Image("not an xz footer".into()));
    }
    let backward_size = u32::from_le_bytes([footer[4], footer[5], footer[6], footer[7]]);
    let index_size = (backward_size as u64 + 1) * 4;
    if index_size > 8 * 1024 * 1024 || index_size + 12 > len {
        return Err(FlashError::Image("bad xz index size".into()));
    }
    let index_start = len - 12 - index_size;
    let mut index = vec![0u8; index_size as usize];
    f.seek(SeekFrom::Start(index_start)).map_err(io)?;
    f.read_exact(&mut index).map_err(io)?;

    // index: 0x00 indicator | varint(count) | count*(varint unpadded, varint uncompressed) | padding | CRC32
    let mut pos = 0usize;
    if index.first() != Some(&0x00) {
        return Err(FlashError::Image("bad xz index indicator".into()));
    }
    pos += 1;
    let count = read_varint(&index, &mut pos)?;
    let mut total = 0u64;
    let mut blocks = 12u64; // stream header
    for _ in 0..count {
        let unpadded = read_varint(&index, &mut pos)?;
        blocks = blocks
            .checked_add(
                unpadded
                    .div_ceil(4)
                    .checked_mul(4)
                    .ok_or_else(|| FlashError::Image("xz size overflow".into()))?,
            )
            .ok_or_else(|| FlashError::Image("xz size overflow".into()))?;
        let uncompressed = read_varint(&index, &mut pos)?;
        total = total.saturating_add(uncompressed);
    }
    // A concatenated XZ footer only describes the last stream. Do not
    // display that partial size as the capacity requirement.
    if blocks != index_start
        || crc32fast::hash(&index[..index.len() - 4]).to_le_bytes() != index[index.len() - 4..]
    {
        return Err(FlashError::Image("cannot estimate XZ size".into()));
    }
    Ok(total)
}

/// LZMA/xz little-endian base-128 variable-length integer.
fn read_varint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *buf
            .get(*pos)
            .ok_or_else(|| FlashError::Image("xz varint overrun".into()))?;
        *pos += 1;
        result |= ((byte & 0x7F) as u64) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 63 {
            return Err(FlashError::Image("xz varint too long".into()));
        }
    }
    Ok(result)
}
