//! Reuse the shipped AWCFG filesystem. Only legacy images need a new partition.
//! Read and write through the device handle without mounting a volume.

use crate::customize::build_install_json;
use crate::error::{FlashError, Result};
use crate::model::Customization;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

const SECTOR: u64 = 512;
/// Size of the AWCFG partition we create (FAT, label AWCFG). Sits at the tail;
/// the OS grows root into the remaining free space on first boot.
const AWCFG_BYTES: u64 = 64 * 1024 * 1024;
/// Microsoft Basic Data partition type GUID (mixed-endian, FAT-mountable).
const MS_BASIC_DATA: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];
const README: &str = "Airwaves OS configuration partition (AWCFG)\n\n\
Edit airwaves-install.json on any computer (Windows/macOS/Linux) to pre-configure\n\
this device. It is applied automatically on first boot. To re-apply on an\n\
already-set-up device, also create an empty file named apply.conf.\n";

// Inspect small, bounded FAT partitions only. On Pi the existing AWCFG
// usually occupies MBR slot 3 and the empty fourth slot must stay empty.
fn invalid(s: &str) -> FlashError {
    FlashError::Customize(s.into())
}

fn read_at(dev: &mut File, sector: u64, size: usize) -> Result<Vec<u8>> {
    dev.seek(SeekFrom::Start(
        sector
            .checked_mul(SECTOR)
            .ok_or_else(|| invalid("Invalid partition offset"))?,
    ))?;
    let mut bytes = vec![0; size];
    dev.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn locate(dev: &mut File, capacity: u64) -> Result<Option<(u64, usize)>> {
    let table = read_at(dev, 0, 1024)?;
    if table[510..512] != [0x55, 0xaa] {
        return Ok(None);
    }
    let mut regions = Vec::new();
    let h = &table[512..];
    if &h[..8] == b"EFI PART" {
        let len = u32(h, 12) as usize;
        let count = u32(h, 80) as usize;
        let stride = u32(h, 84) as usize;
        let start = u64v(h, 72);
        if !(92..=512).contains(&len)
            || !(1..=256).contains(&count)
            || !matches!(stride, 128 | 256 | 512)
            || start < 2
            || start > 2048
            || u64v(h, 32) >= capacity / SECTOR
            || u64v(h, 48) >= capacity / SECTOR
            || u64v(h, 40) < start + (count * stride).div_ceil(512) as u64
            || (count * stride) % 512 != 0
        {
            return Err(invalid("Invalid GPT geometry"));
        }
        let mut check = h.to_vec();
        reseal_header(&mut check, len);
        let arr = read_at(dev, start, count * stride)?;
        if check != h || crc32fast::hash(&arr) != u32(h, 88) {
            return Err(invalid("Invalid GPT checksum"));
        }
        for e in arr.chunks_exact(stride).filter(|e| e[..16] != [0; 16]) {
            let first = u64v(e, 32);
            let last = u64v(e, 40);
            if first < u64v(h, 40) || last > u64v(h, 48) || last < first {
                return Err(invalid("Invalid GPT partition"));
            }
            let named = entry_name(e, 0) == "AWCFG";
            regions.push((first, last + 1, named || e[..16] == MS_BASIC_DATA, named));
        }
    } else {
        for e in table[446..510].chunks_exact(16) {
            if e[4] == 0 || e[4] == 0xee {
                continue;
            }
            let start = u32(e, 8) as u64;
            regions.push((
                start,
                start + u32(e, 12) as u64,
                matches!(e[4], 1 | 4 | 6 | 11 | 12 | 14),
                false,
            ));
        }
    }
    regions.sort_unstable();
    let mut end = 1;
    let mut found = None;
    for (start, limit, fat, named) in regions {
        if start < end || start >= limit || limit > capacity / SECTOR {
            return Err(invalid("Overlapping or out-of-range partitions"));
        }
        end = limit;
        if !fat {
            continue;
        }
        let boot = read_at(dev, start, 512)?;
        let label = if boot[22..24] == [0, 0] { 71 } else { 43 };
        if &boot[label..label + 11] != b"AWCFG      " {
            if named {
                return Err(invalid("AWCFG is not a recognized FAT volume"));
            }
            continue;
        }
        let bytes = (limit - start) * SECTOR;
        if !(1024 * 1024..=256 * 1024 * 1024).contains(&bytes) || found.is_some() {
            return Err(invalid("Ambiguous or unsupported AWCFG partition"));
        }
        found = Some((start, bytes as usize));
    }
    Ok(found)
}

fn edit_existing(dev: &mut File, start: u64, size: usize, json: &str) -> Result<()> {
    let mut data = read_at(dev, start, size)?;
    let fs = fatfs::FileSystem::new(std::io::Cursor::new(&mut data[..]), fatfs::FsOptions::new())?;
    write_file(&fs.root_dir(), "airwaves-install.json", json.as_bytes())?;
    fs.unmount()?;
    dev.seek(SeekFrom::Start(start * SECTOR))?;
    dev.write_all(&data)?;
    Ok(())
}

/// Check the final layout and exact first-boot payload after all writes.
pub fn verify_awcfg(dev: &mut File, capacity: u64, c: &Customization) -> Result<()> {
    let (start, size) =
        locate(dev, capacity)?.ok_or_else(|| invalid("Missing AWCFG after configuration"))?;
    let data = read_at(dev, start, size)?;
    let fs = fatfs::FileSystem::new(std::io::Cursor::new(data), fatfs::FsOptions::new())?;
    let expected = build_install_json(c);
    let mut actual = Vec::new();
    fs.root_dir()
        .open_file("airwaves-install.json")?
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    if actual != expected.as_bytes() {
        return Err(invalid(
            "First-boot settings did not verify. Reflash before booting.",
        ));
    }
    Ok(())
}

/// Create (or rewrite) the AWCFG partition and write the first-boot config.
/// Returns Ok(false) if the partition scheme is unsupported / there's no room.
pub fn add_awcfg(dev: &mut File, device_size_bytes: u64, c: &Customization) -> Result<bool> {
    if !c.enabled {
        return Ok(false);
    }
    let json = build_install_json(c);

    if let Some((start, size)) = locate(dev, device_size_bytes)? {
        edit_existing(dev, start, size, &json)?;
        return Ok(true);
    }
    let mut sec0 = [0u8; 512];
    dev.seek(SeekFrom::Start(0)).map_err(io)?;
    dev.read_exact(&mut sec0).map_err(io)?;
    if sec0[510] != 0x55 || sec0[511] != 0xAA {
        return Ok(false); // no recognizable partition table
    }
    let mut sec1 = [0u8; 512];
    dev.seek(SeekFrom::Start(SECTOR)).map_err(io)?;
    dev.read_exact(&mut sec1).map_err(io)?;

    if &sec1[0..8] == b"EFI PART" {
        add_awcfg_gpt(dev, device_size_bytes, &json)
    } else if !(0..4).any(|i| sec0[446 + i * 16 + 4] == 0xEE) {
        add_awcfg_mbr(dev, &mut sec0, device_size_bytes, &json)
    } else {
        Ok(false)
    }
}

/// Build a FAT filesystem of `size` bytes in memory containing the config files.
fn build_fat(size_bytes: u64, json: &str) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; size_bytes as usize];
    {
        let mut cur = std::io::Cursor::new(&mut buf[..]);
        fatfs::format_volume(
            &mut cur,
            fatfs::FormatVolumeOptions::new().volume_label(*b"AWCFG      "),
        )
        .map_err(|e| FlashError::Customize(format!("format AWCFG: {e}")))?;
    }
    {
        let cur = std::io::Cursor::new(&mut buf[..]);
        let fs = fatfs::FileSystem::new(cur, fatfs::FsOptions::new())
            .map_err(|e| FlashError::Customize(format!("open AWCFG fs: {e}")))?;
        {
            let root = fs.root_dir();
            write_file(&root, "airwaves-install.json", json.as_bytes())?;
            write_file(&root, "README.txt", README.as_bytes())?;
        }
        fs.unmount()?;
    }
    Ok(buf)
}

fn write_file<T: fatfs::ReadWriteSeek>(
    root: &fatfs::Dir<T>,
    name: &str,
    data: &[u8],
) -> Result<()> {
    let mut f = root
        .create_file(name)
        .map_err(|e| FlashError::Customize(format!("create {name}: {e}")))?;
    f.truncate()?;
    f.write_all(data)
        .map_err(|e| FlashError::Customize(format!("write {name}: {e}")))?;
    f.flush()
        .map_err(|e| FlashError::Customize(format!("flush {name}: {e}")))?;
    Ok(())
}

fn add_awcfg_gpt(dev: &mut File, device_size: u64, json: &str) -> Result<bool> {
    let total = device_size / SECTOR;
    if total < 100 {
        return Ok(false);
    }
    let dev_last = total - 1;

    // ---- read primary header + entries -------------------------------------
    let mut hdr = [0u8; 512];
    dev.seek(SeekFrom::Start(SECTOR)).map_err(io)?;
    dev.read_exact(&mut hdr).map_err(io)?;
    let hsize = u32(&hdr, 12) as usize;
    let old_alt = u64v(&hdr, 32);
    let first_usable = u64v(&hdr, 40);
    let entry_lba = u64v(&hdr, 72);
    let num = u32(&hdr, 80);
    let esize = u32(&hdr, 84);
    if !(36..=512).contains(&esize) || num == 0 || num > 256 {
        return Ok(false);
    }
    let arr_bytes = (num * esize) as usize;
    let arr_sectors = (arr_bytes as u64).div_ceil(SECTOR);
    let mut arr = vec![0u8; arr_bytes];
    dev.seek(SeekFrom::Start(entry_lba * SECTOR)).map_err(io)?;
    dev.read_exact(&mut arr).map_err(io)?;

    // find a free entry slot + the end of the last used partition
    let mut slot = None;
    let mut max_end = first_usable;
    for i in 0..num as usize {
        let off = i * esize as usize;
        if arr[off..off + 16].iter().all(|&b| b == 0) {
            slot.get_or_insert(i);
        } else {
            max_end = max_end.max(u64v(&arr, off + 40) + 1);
        }
    }
    let Some(slot) = slot else { return Ok(false) };

    // ---- geometry: expand usable space, place AWCFG at the tail ------------
    let new_last_usable = dev_last - 1 - arr_sectors; // backup header + backup array
    let awcfg_sectors = AWCFG_BYTES / SECTOR;
    let mut first = (new_last_usable + 1).saturating_sub(awcfg_sectors);
    first -= first % 2048; // 1 MiB align
    if first <= max_end || first >= new_last_usable {
        return Ok(false); // no room
    }
    let last = first + awcfg_sectors - 1;

    // build + write the FAT image into the region
    let fat = build_fat(awcfg_sectors * SECTOR, json)?;
    dev.seek(SeekFrom::Start(first * SECTOR)).map_err(io)?;
    dev.write_all(&fat).map_err(io)?;

    // ---- fill the partition entry ------------------------------------------
    let off = slot * esize as usize;
    arr[off..off + 16].copy_from_slice(&MS_BASIC_DATA);
    let mut uniq = MS_BASIC_DATA;
    uniq[15] ^= (slot as u8).wrapping_add(1);
    uniq[0] ^= 0x5A;
    arr[off + 16..off + 32].copy_from_slice(&uniq);
    put_u64(&mut arr, off + 32, first);
    put_u64(&mut arr, off + 40, last);
    put_u64(&mut arr, off + 48, 0); // attributes
    set_entry_name(&mut arr, off, "AWCFG");
    let arr_crc = crc32fast::hash(&arr);

    // ---- rewrite primary header --------------------------------------------
    put_u64(&mut hdr, 32, dev_last); // alternate_lba → device end
    put_u64(&mut hdr, 48, new_last_usable);
    put_u32(&mut hdr, 88, arr_crc);
    reseal_header(&mut hdr, hsize);
    dev.seek(SeekFrom::Start(SECTOR)).map_err(io)?;
    dev.write_all(&hdr).map_err(io)?;
    dev.seek(SeekFrom::Start(entry_lba * SECTOR)).map_err(io)?;
    dev.write_all(&arr).map_err(io)?;

    // ---- write the backup GPT at the device end ----------------------------
    let backup_arr_lba = dev_last - arr_sectors;
    dev.seek(SeekFrom::Start(backup_arr_lba * SECTOR))
        .map_err(io)?;
    dev.write_all(&arr).map_err(io)?;
    let mut bhdr = hdr;
    put_u64(&mut bhdr, 24, dev_last); // my_lba
    put_u64(&mut bhdr, 32, 1); // alternate_lba
    put_u64(&mut bhdr, 72, backup_arr_lba); // partition_entry_lba
    reseal_header(&mut bhdr, hsize);
    dev.seek(SeekFrom::Start(dev_last * SECTOR)).map_err(io)?;
    dev.write_all(&bhdr).map_err(io)?;

    // zero the old (now stale) backup header sector to avoid confusing tools
    if old_alt > new_last_usable && old_alt < dev_last {
        dev.seek(SeekFrom::Start(old_alt * SECTOR)).map_err(io)?;
        dev.write_all(&[0u8; 512]).map_err(io)?;
    }
    Ok(true)
}

fn add_awcfg_mbr(
    dev: &mut File,
    mbr: &mut [u8; 512],
    device_size: u64,
    json: &str,
) -> Result<bool> {
    let total = device_size / SECTOR;
    let dev_last = total - 1;
    // find a free primary slot + the end of used partitions
    let mut slot = None;
    let mut max_end: u64 = 2048;
    for i in 0..4 {
        let base = 446 + i * 16;
        let ptype = mbr[base + 4];
        let start = u32(mbr, base + 8) as u64;
        let count = u32(mbr, base + 12) as u64;
        if ptype == 0 || count == 0 {
            slot.get_or_insert(i);
        } else {
            max_end = max_end.max(start + count);
        }
    }
    let Some(slot) = slot else { return Ok(false) };

    let awcfg_sectors = AWCFG_BYTES / SECTOR;
    let mut first = (dev_last + 1).saturating_sub(awcfg_sectors);
    first -= first % 2048;
    // MBR LBA fields are 32-bit
    if first <= max_end || first + awcfg_sectors > u32::MAX as u64 {
        return Ok(false);
    }

    let fat = build_fat(awcfg_sectors * SECTOR, json)?;
    dev.seek(SeekFrom::Start(first * SECTOR)).map_err(io)?;
    dev.write_all(&fat).map_err(io)?;

    let base = 446 + slot * 16;
    mbr[base] = 0x00; // not bootable
    mbr[base + 1..base + 4].copy_from_slice(&[0xFE, 0xFF, 0xFF]); // CHS first (LBA-only)
    mbr[base + 4] = 0x0C; // FAT32 LBA
    mbr[base + 5..base + 8].copy_from_slice(&[0xFE, 0xFF, 0xFF]); // CHS last
    put_u32(mbr, base + 8, first as u32);
    put_u32(mbr, base + 12, awcfg_sectors as u32);
    dev.seek(SeekFrom::Start(0)).map_err(io)?;
    dev.write_all(mbr).map_err(io)?;
    Ok(true)
}

// ---- helpers ---------------------------------------------------------------
fn reseal_header(hdr: &mut [u8], hsize: usize) {
    put_u32(hdr, 16, 0);
    let crc = crc32fast::hash(&hdr[..hsize.min(512)]);
    put_u32(hdr, 16, crc);
}
fn entry_name(arr: &[u8], off: usize) -> String {
    let mut s = String::new();
    let mut i = off + 56;
    while i + 1 < off + 128 {
        let c = u16::from_le_bytes([arr[i], arr[i + 1]]);
        if c == 0 {
            break;
        }
        if let Some(ch) = char::from_u32(c as u32) {
            s.push(ch);
        }
        i += 2;
    }
    s
}
fn set_entry_name(arr: &mut [u8], off: usize, name: &str) {
    for b in arr[off + 56..off + 128].iter_mut() {
        *b = 0;
    }
    let mut i = off + 56;
    for u in name.encode_utf16() {
        if i + 1 >= off + 128 {
            break;
        }
        arr[i..i + 2].copy_from_slice(&u.to_le_bytes());
        i += 2;
    }
}
fn u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn u64v(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}
fn put_u32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn io(e: std::io::Error) -> FlashError {
    FlashError::Customize(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settings(name: &str) -> Customization {
        serde_json::from_value(
            serde_json::json!({"enabled":true,"wifi":{"ssid":""},"hostname":name}),
        )
        .unwrap()
    }
    #[test]
    fn reuse_existing_mbr_volume_preserve_files_and_check_final_payload() {
        let mut disk = tempfile::tempfile().unwrap();
        let cap = 256 * 1024 * 1024;
        disk.set_len(cap).unwrap();
        let mut header = [0; 512];
        header[510..].copy_from_slice(&[0x55, 0xaa]);
        let slot = 446 + 2 * 16;
        header[slot + 4] = 12;
        put_u32(&mut header, slot + 8, 2048);
        put_u32(&mut header, slot + 12, 131072);
        disk.write_all(&header).unwrap();
        disk.seek(SeekFrom::Start(2048 * 512)).unwrap();
        let mut data = build_fat(AWCFG_BYTES, "{}").unwrap();
        {
            let fs = fatfs::FileSystem::new(
                std::io::Cursor::new(&mut data[..]),
                fatfs::FsOptions::new(),
            )
            .unwrap();
            write_file(&fs.root_dir(), "notes.txt", b"preserve user content").unwrap();
            fs.unmount().unwrap();
        }
        disk.write_all(&data).unwrap();
        drop(data);
        let config = settings("receiver");
        assert!(add_awcfg(&mut disk, cap, &config).unwrap());
        verify_awcfg(&mut disk, cap, &config).unwrap();
        assert!(verify_awcfg(&mut disk, cap, &settings("wrong")).is_err());
        assert_eq!(read_at(&mut disk, 0, 512).unwrap(), header);
        let bytes = read_at(&mut disk, 2048, AWCFG_BYTES as usize).unwrap();
        let fs =
            fatfs::FileSystem::new(std::io::Cursor::new(bytes), fatfs::FsOptions::new()).unwrap();
        let mut note = String::new();
        fs.root_dir()
            .open_file("notes.txt")
            .unwrap()
            .read_to_string(&mut note)
            .unwrap();
        assert_eq!(note, "preserve user content");
        // A duplicate label is unsafe even when one entry looks newer.
        header.copy_within(slot..slot + 16, slot + 16);
        put_u32(&mut header, slot + 24, 204800);
        disk.rewind().unwrap();
        disk.write_all(&header).unwrap();
        disk.seek(SeekFrom::Start(204800 * 512)).unwrap();
        let boot = read_at(&mut disk, 2048, 512).unwrap();
        disk.seek(SeekFrom::Start(204800 * 512)).unwrap();
        disk.write_all(&boot).unwrap();
        assert!(add_awcfg(&mut disk, cap, &config).is_err());
    }

    #[test]
    fn reject_broken_geometry_without_touching_the_table() {
        let mut disk = tempfile::tempfile().unwrap();
        let mut data = [0u8; 1024];
        data[510..512].copy_from_slice(&[0x55, 0xaa]);
        data[512..520].copy_from_slice(b"EFI PART");
        disk.write_all(&data).unwrap();
        assert!(add_awcfg(&mut disk, 1024 * 1024 * 1024, &settings("pi")).is_err());
        assert_eq!(read_at(&mut disk, 0, 1024).unwrap(), data);
    }
}
