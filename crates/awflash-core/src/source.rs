//! Resolve once and keep the same file handle through preflight and write.
//! ZIP members are streamed from the archive, never unpacked into a temp image.
use crate::decompress::open_stream;
use crate::error::{FlashError, Result};
use crate::flash::{cached_image_matches, download, Emit};
use crate::inspect::{inspect_open, open_file, sniff_compression, zip_error, zip_member};
use crate::model::{Compression, FlashPhase, FlashProgress, ImageSource};
use crate::progress::{is_cancelled, Cancel, CountingReader};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub(crate) struct Source {
    file: File,
    compression: Compression,
    size: u64,
    pub airwaves: bool,
    pub expanded: u64,
    pub digest: String,
    _download: Option<tempfile::NamedTempFile>,
}

fn invalid(message: &str) -> FlashError {
    FlashError::Image(message.into())
}

pub(crate) fn check_cancel(cancel: &Cancel) -> Result<()> {
    if is_cancelled(cancel) {
        Err(FlashError::Cancelled)
    } else {
        Ok(())
    }
}

impl Source {
    pub fn prepare(
        source: &ImageSource,
        capacity: u64,
        emit: &mut Emit,
        cancel: &Cancel,
    ) -> Result<Self> {
        check_cancel(cancel)?;
        if capacity == 0 {
            return Err(FlashError::InsufficientSpace);
        }
        let mut temp = None;
        let (path, catalog, local) = match source {
            ImageSource::Local { file } => (file.path.as_str(), None, Some(file)),
            ImageSource::Downloaded { path, image, proof } => {
                crate::manifest::verify(image,proof.as_ref())?;
                (path.as_str(), Some(image), None)
            },
            ImageSource::Catalog { image } => {
                crate::manifest::fetch(image)?;
                let tmp = temp.insert(tempfile::NamedTempFile::new()?);
                let path = tmp
                    .path()
                    .to_str()
                    .ok_or_else(|| invalid("Invalid temporary path."))?;
                download(
                    &image.url,
                    path,
                    image.download_size,
                    image.download_sha256.as_deref(),
                    emit,
                    cancel,
                )?;
                (path, Some(image), None)
            }
        };
        emit(FlashProgress::new(
            FlashPhase::Checking,
            "Checking image before erasing…",
        ));
        let mut file = open_file(path)?;
        let info = inspect_open(&mut file, path, catalog.map(|i| i.compression))?;
        if let Some(picked) = local {
            if picked.size != info.size
                || picked.compression != info.compression
                || picked
                    .modified
                    .as_ref()
                    .is_some_and(|m| Some(m) != info.modified.as_ref())
                || picked.archive_entry != info.archive_entry
            {
                return Err(invalid("The image changed. Choose the file again."));
            }
        }
        if let Some(image) = catalog {
            if image.download_sha256.is_none() && info.size != image.download_size {
                return Err(invalid("Unexpected download size."));
            }
            if image.min_storage_bytes.unwrap_or(0) > capacity {
                return Err(FlashError::InsufficientSpace);
            }
        }
        if info.extract_size.unwrap_or(0) > capacity {
            return Err(FlashError::InsufficientSpace);
        }

        let expected = catalog
            .and_then(|i| i.download_sha256.as_deref())
            .or_else(|| local.and_then(|l| l.expected_sha256.as_deref()));
        if let Some(sha) = expected {
            if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid("Expected a 64-character SHA-256 checksum."));
            }
            file.rewind()?;
            emit(FlashProgress::new(
                FlashPhase::Checking,
                "Checking file SHA-256…",
            ));
            if !cached_image_matches(&mut file, sha, cancel)? {
                return Err(invalid(
                    "File SHA-256 does not match. Check the source or download again.",
                ));
            }
        }
        let mut src = Source {
            file,
            compression: info.compression,
            size: info.size,
            expanded: 0,
            digest: String::new(),
            airwaves: catalog.is_some() || local.is_some_and(|l| l.airwaves_os),
            _download: temp,
        };
        let counter = Arc::new(AtomicU64::new(0));
        let mut digest = Sha256::new();
        let mut expanded = 0u64;
        let size = src.size;
        let msg = "Checking image integrity and expanded size…";
        emit(FlashProgress::new(FlashPhase::Checking, msg));
        src.read(counter.clone(), |reader| {
            let mut buf = vec![0; 1024 * 1024];
            let mut last = Instant::now();
            loop {
                check_cancel(cancel)?;
                let n = crate::flash::read_full(reader, &mut buf)
                    .map_err(|e| invalid(&format!("Invalid or incomplete image: {e}")))?;
                if n == 0 {
                    break;
                }
                if expanded == 0 {
                    validate_header(&buf[..n])?;
                }
                expanded = expanded
                    .checked_add(n as u64)
                    .ok_or(FlashError::InsufficientSpace)?;
                if expanded > capacity {
                    return Err(FlashError::InsufficientSpace);
                }
                digest.update(&buf[..n]);
                if last.elapsed().as_millis() >= 400 {
                    let mut p = FlashProgress::new(FlashPhase::Checking, msg);
                    let (processed, total) = if info.compression == Compression::Zip {
                        (expanded, info.extract_size.unwrap_or(0))
                    } else {
                        (counter.load(Ordering::Relaxed), size)
                    };
                    p.bytes_processed = processed;
                    p.bytes_total = total;
                    p.fraction = (processed as f64 / total.max(1) as f64).min(1.0);
                    p.eta_pending = true;
                    emit(p);
                    last = Instant::now();
                }
            }
            Ok(())
        })?;
        check_cancel(cancel)?;
        if expanded < 512
            || info.extract_size.is_some_and(|s| s != expanded)
            || catalog.is_some_and(|i| i.extract_size > 0 && i.extract_size != expanded)
        {
            return Err(invalid("Incomplete image or unexpected expanded size."));
        }
        if expanded.div_ceil(4096) > capacity / 4096 {
            return Err(FlashError::InsufficientSpace);
        }
        src.digest = format!("{:x}", digest.finalize());
        if catalog
            .and_then(|i| i.sha256.as_deref())
            .is_some_and(|sha| !sha.eq_ignore_ascii_case(&src.digest))
        {
            return Err(invalid(
                "Expanded image SHA-256 does not match the catalog.",
            ));
        }
        src.expanded = expanded;
        Ok(src)
    }

    pub fn read<T>(
        &mut self,
        counter: Arc<AtomicU64>,
        consume: impl FnOnce(&mut dyn Read) -> Result<T>,
    ) -> Result<T> {
        self.file.rewind()?;
        if self.compression == Compression::Zip {
            let mut archive = zip::ZipArchive::new(&mut self.file).map_err(zip_error)?;
            let idx = zip_member(&mut archive)?;
            let mut member = archive.by_index(idx).map_err(zip_error)?;
            consume(&mut member)
        } else {
            let counted = CountingReader::new(self.file.try_clone()?, counter);
            let mut reader = open_stream(Box::new(counted), self.compression)
                .map_err(|e| invalid(&e.to_string()))?;
            consume(&mut reader)
        }
    }
}

fn validate_header(head: &[u8]) -> Result<()> {
    if head.len() < 512
        || head.get(257..262) == Some(b"ustar")
        || sniff_compression(head, "") != Compression::None
        || head.starts_with(b"7z\xbc\xaf\x27\x1c")
        || head.starts_with(b"QFI\xfb")
        || head.starts_with(b"KDMV")
        || head.starts_with(b"vhdxfile")
        || head.starts_with(b"\x3a\xff\x26\xed")
        || head.starts_with(b"Rar!\x1a\x07")
        || head.starts_with(b"BZh")
        || head.starts_with(b"<!DOCTYPE html")
        || head.starts_with(b"<html")
    {
        return Err(invalid(
            "Expected a raw disk image. Extract archives or convert virtual disks to RAW first.",
        ));
    }
    Ok(())
}
