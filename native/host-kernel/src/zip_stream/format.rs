//! ZIP and ZIP64 wire-format encoding helpers for streaming archives.
//!
//! Emits STORE + UTF-8 (0x0800) + Data Descriptor (0x0008 for regular files) records,
//! with descriptor widths fixed by the local header and central directory records
//! based on the actual sizes and offsets.

use time::{OffsetDateTime, UtcOffset};

use super::ZipStreamError;

const ZIP_VERSION_CLASSIC: u16 = 20;
const ZIP_VERSION_64: u16 = 45;
const ZIP64_COUNT_LIMIT: u64 = 0xffff;
pub(super) const ZIP64_SIZE_LIMIT: u64 = 0xffff_ffff;
const ZIP64_EXTRA_HEADER_ID: u16 = 0x0001;

pub(super) const ZIP_LOCAL_SIGNATURE: u32 = 0x0403_4b50;
const ZIP_DATA_DESCRIPTOR_SIGNATURE: u32 = 0x0807_4b50;
const ZIP_CD_SIGNATURE: u32 = 0x0201_4b50;
pub(super) const ZIP64_EOCD_SIGNATURE: u32 = 0x0606_4b50;
const ZIP64_EOCD_RECORD_SIZE: u64 = 44;
pub(super) const ZIP64_EOCD_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
pub(super) const ZIP_EOCD_SIGNATURE: u32 = 0x0605_4b50;

pub(super) const UTF8_AND_DATA_DESCRIPTOR_FLAGS: u16 = 0x0800 | 0x0008;
pub(super) const UTF8_ONLY_FLAGS: u16 = 0x0800;
const ZIP_METHOD_STORE: u16 = 0;
const ZIP_DOS_DIR_ATTR: u32 = 0x10;

#[derive(Debug, Clone)]
pub(super) struct CentralDirRecord {
    pub name_bytes: Vec<u8>,
    pub flags: u16,
    pub dos_time: u16,
    pub dos_date: u16,
    pub crc32: u32,
    pub size: u64,
    pub local_header_offset: u64,
    pub is_dir: bool,
    pub zip64: bool,
}

// ZIP stores local wall-clock fields, including the UTC offset in effect at
// the file's modification time. It has no field for the time zone itself.
pub(super) fn dos_datetime_from_ms(mtime_ms: f64) -> (u16, u16) {
    let instant = if mtime_ms.is_finite() {
        OffsetDateTime::from_unix_timestamp((mtime_ms / 1000.).floor() as i64)
            .unwrap_or(OffsetDateTime::UNIX_EPOCH)
    } else {
        OffsetDateTime::now_utc()
    };
    // On hosts without local zone information use the same UTC convention as
    // the in-memory ZIP writer.
    let offset = UtcOffset::local_offset_at(instant).unwrap_or(UtcOffset::UTC);
    dos_fields(instant.checked_to_offset(offset).unwrap_or(instant))
}

fn dos_fields(date: OffsetDateTime) -> (u16, u16) {
    let year = (date.year().clamp(1980, 2107) - 1980) as u16;
    let time = (u16::from(date.hour()) << 11)
        | (u16::from(date.minute()) << 5)
        | u16::from(date.second() >> 1);
    let day = (year << 9) | ((date.month() as u16) << 5) | u16::from(date.day());
    (time, day)
}

pub(super) fn write_local_header(
    out: &mut Vec<u8>,
    name_bytes: &[u8],
    flags: u16,
    dos_time: u16,
    dos_date: u16,
    archive_path: &str,
    zip64: bool,
) -> Result<usize, ZipStreamError> {
    let name_len = u16::try_from(name_bytes.len()).map_err(|_| {
        ZipStreamError::archive(
            "ENAMETOOLONG",
            archive_path.to_string(),
            format!("Archive entry path exceeds 65,535 UTF-8 bytes at \"{archive_path}\""),
        )
    })?;
    let version = if zip64 {
        ZIP_VERSION_64
    } else {
        ZIP_VERSION_CLASSIC
    };
    let size_field = if zip64 { u32::MAX } else { 0 };
    let extra_len: u16 = if zip64 { 20 } else { 0 };
    let total = 30 + name_bytes.len() + usize::from(extra_len);
    out.reserve(total);
    out.extend_from_slice(&ZIP_LOCAL_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&ZIP_METHOD_STORE.to_le_bytes());
    out.extend_from_slice(&dos_time.to_le_bytes());
    out.extend_from_slice(&dos_date.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // crc32 in data descriptor
    out.extend_from_slice(&size_field.to_le_bytes()); // compressed size
    out.extend_from_slice(&size_field.to_le_bytes()); // uncompressed size
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&extra_len.to_le_bytes());
    out.extend_from_slice(name_bytes);
    if zip64 {
        // Sequential readers use this field to choose the descriptor width before seeing its sizes.
        out.extend_from_slice(&ZIP64_EXTRA_HEADER_ID.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(&[0; 16]);
    }
    Ok(total)
}

pub(super) fn write_data_descriptor(
    out: &mut Vec<u8>,
    crc32: u32,
    size: u64,
    zip64: bool,
) -> usize {
    if zip64 {
        out.reserve(24);
        out.extend_from_slice(&ZIP_DATA_DESCRIPTOR_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&crc32.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        24
    } else {
        let size32 = size as u32;
        out.reserve(16);
        out.extend_from_slice(&ZIP_DATA_DESCRIPTOR_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&crc32.to_le_bytes());
        out.extend_from_slice(&size32.to_le_bytes());
        out.extend_from_slice(&size32.to_le_bytes());
        16
    }
}

pub(super) fn write_central_header(
    out: &mut Vec<u8>,
    rec: &CentralDirRecord,
) -> Result<usize, ZipStreamError> {
    let name_len = u16::try_from(rec.name_bytes.len())
        .map_err(|_| ZipStreamError::invalid_arg("ZIP entry name exceeds 65,535 UTF-8 bytes"))?;
    let need_size_64 = rec.size >= ZIP64_SIZE_LIMIT;
    let need_offset_64 = rec.local_header_offset >= ZIP64_SIZE_LIMIT;
    let need_zip64 = need_size_64 || need_offset_64;
    let extra_data_len: u16 =
        (if need_size_64 { 16 } else { 0 }) + (if need_offset_64 { 8 } else { 0 });
    let extra_len: u16 = if need_zip64 { 4 + extra_data_len } else { 0 };
    let version = if need_zip64 || rec.zip64 {
        ZIP_VERSION_64
    } else {
        ZIP_VERSION_CLASSIC
    };
    let size_field = if need_size_64 {
        ZIP64_SIZE_LIMIT as u32
    } else {
        rec.size as u32
    };
    let offset_field = if need_offset_64 {
        ZIP64_SIZE_LIMIT as u32
    } else {
        rec.local_header_offset as u32
    };
    let external_attrs = if rec.is_dir { ZIP_DOS_DIR_ATTR } else { 0 };

    let total = 46 + rec.name_bytes.len() + usize::from(extra_len);
    out.reserve(total);
    out.extend_from_slice(&ZIP_CD_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&version.to_le_bytes()); // version made by
    out.extend_from_slice(&version.to_le_bytes()); // version needed
    out.extend_from_slice(&rec.flags.to_le_bytes());
    out.extend_from_slice(&ZIP_METHOD_STORE.to_le_bytes());
    out.extend_from_slice(&rec.dos_time.to_le_bytes());
    out.extend_from_slice(&rec.dos_date.to_le_bytes());
    out.extend_from_slice(&rec.crc32.to_le_bytes());
    out.extend_from_slice(&size_field.to_le_bytes());
    out.extend_from_slice(&size_field.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&extra_len.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // file comment length
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number start
    out.extend_from_slice(&0u16.to_le_bytes()); // internal file attributes
    out.extend_from_slice(&external_attrs.to_le_bytes());
    out.extend_from_slice(&offset_field.to_le_bytes());
    out.extend_from_slice(&rec.name_bytes);

    if need_zip64 {
        out.extend_from_slice(&ZIP64_EXTRA_HEADER_ID.to_le_bytes());
        out.extend_from_slice(&extra_data_len.to_le_bytes());
        if need_size_64 {
            // APPNOTE 4.5.3 order: uncompressed size, compressed size, then local header offset.
            out.extend_from_slice(&rec.size.to_le_bytes());
            out.extend_from_slice(&rec.size.to_le_bytes());
        }
        if need_offset_64 {
            out.extend_from_slice(&rec.local_header_offset.to_le_bytes());
        }
    }

    Ok(total)
}

pub(super) fn write_zip_end_records(
    out: &mut Vec<u8>,
    entry_count: u64,
    central_size: u64,
    central_offset: u64,
    force_zip64: bool,
) -> Result<usize, ZipStreamError> {
    let need_zip64 = force_zip64
        || entry_count >= ZIP64_COUNT_LIMIT
        || central_size >= ZIP64_SIZE_LIMIT
        || central_offset >= ZIP64_SIZE_LIMIT;

    if !need_zip64 {
        out.reserve(22);
        out.extend_from_slice(&ZIP_EOCD_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entry_count as u16).to_le_bytes());
        out.extend_from_slice(&(entry_count as u16).to_le_bytes());
        out.extend_from_slice(&(central_size as u32).to_le_bytes());
        out.extend_from_slice(&(central_offset as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        return Ok(22);
    }

    let zip64_eocd_offset = central_offset
        .checked_add(central_size)
        .ok_or_else(|| ZipStreamError::invalid_arg("ZIP64 EOCD offset overflow"))?;

    // ZIP64 EOCD (56 B) + ZIP64 EOCD Locator (20 B) + classic EOCD (22 B) with sentinels.
    out.reserve(98);

    // ZIP64 End of Central Directory Record (APPNOTE 4.3.14)
    out.extend_from_slice(&ZIP64_EOCD_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&ZIP64_EOCD_RECORD_SIZE.to_le_bytes());
    out.extend_from_slice(&ZIP_VERSION_64.to_le_bytes()); // version made by (4.5)
    out.extend_from_slice(&ZIP_VERSION_64.to_le_bytes()); // version needed (4.5)
    out.extend_from_slice(&0u32.to_le_bytes()); // number of this disk
    out.extend_from_slice(&0u32.to_le_bytes()); // disk where central directory starts
    out.extend_from_slice(&entry_count.to_le_bytes()); // entries on this disk
    out.extend_from_slice(&entry_count.to_le_bytes()); // total entries
    out.extend_from_slice(&central_size.to_le_bytes()); // central directory size
    out.extend_from_slice(&central_offset.to_le_bytes()); // central directory offset

    // ZIP64 End of Central Directory Locator (APPNOTE 4.3.15)
    out.extend_from_slice(&ZIP64_EOCD_LOCATOR_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // disk with start of ZIP64 EOCD
    out.extend_from_slice(&zip64_eocd_offset.to_le_bytes()); // relative offset of ZIP64 EOCD
    out.extend_from_slice(&1u32.to_le_bytes()); // total number of disks

    // Classic End of Central Directory Record (APPNOTE 4.3.16)
    out.extend_from_slice(&ZIP_EOCD_SIGNATURE.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entry_count.min(ZIP64_COUNT_LIMIT) as u16).to_le_bytes());
    out.extend_from_slice(&(entry_count.min(ZIP64_COUNT_LIMIT) as u16).to_le_bytes());
    out.extend_from_slice(&(central_size.min(ZIP64_SIZE_LIMIT) as u32).to_le_bytes());
    out.extend_from_slice(&(central_offset.min(ZIP64_SIZE_LIMIT) as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    Ok(98)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u16(buf: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([buf[off], buf[off + 1]])
    }

    fn read_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    fn read_u64(buf: &[u8], off: usize) -> u64 {
        u64::from_le_bytes([
            buf[off],
            buf[off + 1],
            buf[off + 2],
            buf[off + 3],
            buf[off + 4],
            buf[off + 5],
            buf[off + 6],
            buf[off + 7],
        ])
    }

    #[test]
    fn encodes_data_descriptors_across_zip64_threshold() {
        let mut small = Vec::new();
        assert_eq!(
            write_data_descriptor(&mut small, 0x1122_3344, 0xffff_fffe, false),
            16
        );
        assert_eq!(small.len(), 16);
        assert_eq!(read_u32(&small, 0), ZIP_DATA_DESCRIPTOR_SIGNATURE);
        assert_eq!(read_u32(&small, 4), 0x1122_3344);
        assert_eq!(read_u32(&small, 8), 0xffff_fffe);
        assert_eq!(read_u32(&small, 12), 0xffff_fffe);

        let big_size = 0x1_0000_0005u64;
        let mut big = Vec::new();
        assert_eq!(
            write_data_descriptor(&mut big, 0x1122_3344, big_size, true),
            24
        );
        assert_eq!(big.len(), 24);
        assert_eq!(read_u32(&big, 0), ZIP_DATA_DESCRIPTOR_SIGNATURE);
        assert_eq!(read_u32(&big, 4), 0x1122_3344);
        assert_eq!(read_u64(&big, 8), big_size);
        assert_eq!(read_u64(&big, 16), big_size);
    }

    #[test]
    fn encodes_zip64_central_headers_and_end_records() {
        let big_size = 0x1_0000_0005u64;
        let big_offset = 0x1_2345_6789u64;
        let name = b"large.bin".to_vec();

        let mut both = Vec::new();
        write_central_header(
            &mut both,
            &CentralDirRecord {
                name_bytes: name.clone(),
                flags: UTF8_AND_DATA_DESCRIPTOR_FLAGS,
                dos_time: 0,
                dos_date: 0,
                crc32: 0xdead_beef,
                size: big_size,
                local_header_offset: big_offset,
                is_dir: false,
                zip64: true,
            },
        )
        .unwrap();
        assert_eq!(read_u16(&both, 4), ZIP_VERSION_64);
        assert_eq!(read_u16(&both, 6), ZIP_VERSION_64);
        assert_eq!(read_u32(&both, 20), 0xffff_ffff);
        assert_eq!(read_u32(&both, 24), 0xffff_ffff);
        assert_eq!(read_u16(&both, 30), 28);
        assert_eq!(read_u32(&both, 42), 0xffff_ffff);
        let extra = 46 + name.len();
        assert_eq!(read_u16(&both, extra), ZIP64_EXTRA_HEADER_ID);
        assert_eq!(read_u16(&both, extra + 2), 24);
        assert_eq!(read_u64(&both, extra + 4), big_size);
        assert_eq!(read_u64(&both, extra + 12), big_size);
        assert_eq!(read_u64(&both, extra + 20), big_offset);

        let mut offset_only = Vec::new();
        write_central_header(
            &mut offset_only,
            &CentralDirRecord {
                name_bytes: name,
                flags: UTF8_AND_DATA_DESCRIPTOR_FLAGS,
                dos_time: 0,
                dos_date: 0,
                crc32: 1,
                size: 128,
                local_header_offset: big_offset,
                is_dir: false,
                zip64: false,
            },
        )
        .unwrap();
        assert_eq!(read_u32(&offset_only, 20), 128);
        assert_eq!(read_u32(&offset_only, 24), 128);
        assert_eq!(read_u16(&offset_only, 30), 12);
        assert_eq!(read_u32(&offset_only, 42), 0xffff_ffff);
        assert_eq!(read_u16(&offset_only, extra), ZIP64_EXTRA_HEADER_ID);
        assert_eq!(read_u16(&offset_only, extra + 2), 8);
        assert_eq!(read_u64(&offset_only, extra + 4), big_offset);

        let mut trailer = Vec::new();
        assert_eq!(
            write_zip_end_records(&mut trailer, 3, 0x1_0000_0010, big_offset, false).unwrap(),
            98
        );
        assert_eq!(read_u32(&trailer, 0), ZIP64_EOCD_SIGNATURE);
        assert_eq!(read_u64(&trailer, 24), 3);
        assert_eq!(read_u64(&trailer, 40), 0x1_0000_0010);
        assert_eq!(read_u64(&trailer, 48), big_offset);
        assert_eq!(read_u32(&trailer, 56), ZIP64_EOCD_LOCATOR_SIGNATURE);
        assert_eq!(read_u64(&trailer, 64), big_offset + 0x1_0000_0010);
        assert_eq!(read_u32(&trailer, 76), ZIP_EOCD_SIGNATURE);
        assert_eq!(read_u16(&trailer, 84), 3);
        assert_eq!(read_u32(&trailer, 88), 0xffff_ffff);
        assert_eq!(read_u32(&trailer, 92), 0xffff_ffff);
    }

    #[test]
    fn encodes_dos_timestamps_and_clamps_bounds() {
        assert_eq!(dos_fields(OffsetDateTime::UNIX_EPOCH), (0x0000, 0x0021));
        // 2026-06-15T14:30:20Z -> time: (14<<11)|(30<<5)|10, date: (46<<9)|(6<<5)|15
        let utc = OffsetDateTime::from_unix_timestamp(1_781_533_820).unwrap();
        let (t, d) = dos_fields(utc);
        assert_eq!(t, (14 << 11) | (30 << 5) | 10);
        assert_eq!(d, (46 << 9) | (6 << 5) | 15);
        let local = utc.to_offset(UtcOffset::from_hms(8, 0, 0).unwrap());
        assert_eq!(dos_fields(local), ((22 << 11) | (30 << 5) | 10, d));
    }
}
