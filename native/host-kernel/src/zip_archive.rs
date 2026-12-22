//! Read-only, bounded, streaming ZIP and ZIP64 archive parsing and decompression.
//!
//! Opens a ZIP archive from a file handle or an in-memory buffer without creating temporary files,
//! and keeps the same source for central directory parsing, local header verification, and chunked
//! store/deflate decompression with CRC-32 verification. All I/O and decompression run on Tokio's
//! blocking pool so the JS event loop never blocks, while path validation, symlink policy, and
//! disk writes remain in TypeScript.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crc32fast::Hasher;
use flate2::bufread::DeflateDecoder;
use napi::Status;
use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::sync::Mutex as AsyncMutex;

const MIB: u64 = 1024 * 1024;
const IO_BUFFER_BYTES: usize = 32 * 1024;
const SKIP_SCRATCH_BYTES: usize = 4 * 1024;
const DEFAULT_CHUNK_BYTES: usize = 64 * 1024;
const MAX_CHUNK_BYTES: usize = 1024 * 1024;

const DEFAULT_MAX_ENTRIES: u32 = 25_000;
const DEFAULT_MAX_TOTAL_BYTES: u64 = 1024 * MIB;
const DEFAULT_MAX_ENTRY_BYTES: u64 = 512 * MIB;
const DEFAULT_MAX_CD_BYTES: u64 = 64 * MIB;
const MAX_ALLOWED_CD_BYTES: u64 = 256 * MIB;
const MAX_SAFE_JS_INT: u64 = 9_007_199_254_740_991;
const MAX_SAFE_JS_INT_F64: f64 = 9_007_199_254_740_991.0;

const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;
const ZIP_CD_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
const ZIP64_EXTRA_ID: u16 = 0x0001;

const ZIP_EOCD_MIN_BYTES: u64 = 22;
const ZIP_MAX_COMMENT_BYTES: u64 = 0xffff;
const ZIP64_LOCATOR_BYTES: u64 = 20;
const ZIP64_EOCD_MIN_BYTES: u64 = 56;
const ZIP_CD_FIXED_BYTES: usize = 46;
const ZIP_LOCAL_FIXED_BYTES: usize = 30;

const ZIP_TYPE_MASK: u32 = 0o170_000;
const ZIP_REGULAR: u32 = 0o100_000;
const ZIP_DIRECTORY: u32 = 0o040_000;
const ZIP_SYMLINK: u32 = 0o120_000;
const ZIP_DOS_DIRECTORY: u32 = 0x10;

const ZIP_FLAG_ENCRYPTED: u16 = 0x0001;
const ZIP_FLAG_DATA_DESCRIPTOR: u16 = 0x0008;
const ZIP_FLAG_STRONG_ENCRYPTED: u16 = 0x0040;
const ZIP_METHOD_STORE: u16 = 0;
const ZIP_METHOD_DEFLATE: u16 = 8;

// Signed MCP bundles append a trailer after the ZIP EOCD: `MCPB_SIG_V1`, a little-endian
// u32 signature length, the signature bytes, and `MCPB_SIG_END`.
const MCPB_SIGNATURE: &[u8] = b"MCPB_SIG_V1";
const MCPB_SIGNATURE_END: &[u8] = b"MCPB_SIG_END";

#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct NativeZipOpenOptions {
    /// Maximum number of ZIP central directory entries.
    pub max_entries: Option<u32>,
    /// Maximum cumulative regular-file decompressed bytes across all entries.
    pub max_total_bytes: Option<f64>,
    /// Maximum single-entry decompressed bytes.
    pub max_entry_bytes: Option<f64>,
    /// Maximum central directory size in bytes.
    pub max_cd_bytes: Option<f64>,
    /// Strip a valid trailing `MCPB_SIG_V1 ... MCPB_SIG_END` block from an in-memory buffer.
    pub strip_mcpb_signature: Option<bool>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeZipEntry {
    /// Zero-based index of the entry in the central directory.
    pub index: u32,
    /// Raw entry path from the central directory without sanitization.
    pub path: String,
    /// Classified entry kind: `"file"`, `"directory"`, `"symlink"`, or `"other"`.
    pub kind: String,
    /// Unix mode bits from the high 16 bits of external file attributes.
    pub mode: u32,
    /// Uncompressed payload size in bytes (supports ZIP64).
    pub uncompressed_size: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

impl EntryKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Symlink => "symlink",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ResolvedLimits {
    max_entries: u32,
    max_total_bytes: u64,
    max_entry_bytes: u64,
    max_cd_bytes: u64,
    strip_mcpb_signature: bool,
}

#[derive(Debug)]
enum ZipError {
    InvalidArg(&'static str),
    TooManyEntries(u32),
    EntryTooLarge(String),
    TotalTooLarge,
    DeclaredSizeExceeded,
    CdTooLarge,
    CrcMismatch(String),
    Unsupported(String),
    CorruptStream(String),
    Corrupt(String),
    Closed,
    Io(String),
}

impl ZipError {
    fn into_napi(self) -> Error {
        match self {
            Self::InvalidArg(msg) => Error::new(Status::InvalidArg, msg),
            Self::TooManyEntries(max) => Error::from_reason(format!(
                "ZIP_TOO_MANY_ENTRIES: Archive exceeds maximum entry count ({max})."
            )),
            Self::EntryTooLarge(path) => Error::from_reason(format!(
                "ZIP_ENTRY_TOO_LARGE: Archive entry \"{path}\" exceeds maximum file size limit."
            )),
            Self::TotalTooLarge => Error::from_reason(
                "ZIP_TOTAL_TOO_LARGE: Archive exceeds maximum total decompressed size limit.",
            ),
            Self::DeclaredSizeExceeded => {
                Error::from_reason("ZIP_DECLARED_SIZE_EXCEEDED: ZIP entry exceeds declared size.")
            }
            Self::CdTooLarge => Error::from_reason(
                "ZIP_CD_TOO_LARGE: Archive central directory exceeds safety limit.",
            ),
            Self::CrcMismatch(path) => Error::from_reason(format!(
                "ZIP_CRC_MISMATCH: Archive entry \"{path}\" failed CRC-32 check."
            )),
            Self::Unsupported(reason) => Error::from_reason(format!("ZIP_UNSUPPORTED: {reason}")),
            Self::CorruptStream(reason) => {
                Error::from_reason(format!("ZIP_CORRUPT_STREAM: {reason}"))
            }
            Self::Corrupt(reason) => Error::from_reason(format!("ZIP_CORRUPT: {reason}")),
            Self::Closed => Error::from_reason("ZIP_CLOSED: ZIP reader is closed."),
            Self::Io(reason) => Error::from_reason(format!("ZIP_IO: {reason}")),
        }
    }
}

fn parse_non_negative_limit(
    value: Option<f64>,
    default: u64,
    err_msg: &'static str,
) -> std::result::Result<u64, ZipError> {
    let Some(v) = value else {
        return Ok(default);
    };
    if !v.is_finite() || v < 0.0 || v > MAX_SAFE_JS_INT_F64 || v.fract() != 0.0 {
        return Err(ZipError::InvalidArg(err_msg));
    }
    Ok(v as u64)
}

fn parse_optional_max_bytes(value: Option<f64>) -> std::result::Result<Option<u64>, ZipError> {
    let Some(v) = value else {
        return Ok(None);
    };
    if !v.is_finite() || v < 0.0 || v > MAX_SAFE_JS_INT_F64 || v.fract() != 0.0 {
        return Err(ZipError::InvalidArg("Invalid maxBytes entry limit."));
    }
    Ok(Some(v as u64))
}

impl ResolvedLimits {
    fn from_options(options: Option<NativeZipOpenOptions>) -> std::result::Result<Self, ZipError> {
        let opts = options.unwrap_or_default();
        let max_entries = opts.max_entries.unwrap_or(DEFAULT_MAX_ENTRIES);
        let max_total_bytes = parse_non_negative_limit(
            opts.max_total_bytes,
            DEFAULT_MAX_TOTAL_BYTES,
            "Invalid maxTotalBytes archive limit.",
        )?;
        let raw_max_entry = parse_non_negative_limit(
            opts.max_entry_bytes,
            DEFAULT_MAX_ENTRY_BYTES,
            "Invalid maxEntryBytes archive limit.",
        )?;
        let max_entry_bytes = raw_max_entry.min(max_total_bytes);
        let max_cd_bytes = parse_non_negative_limit(
            opts.max_cd_bytes,
            DEFAULT_MAX_CD_BYTES,
            "Invalid maxCdBytes archive limit.",
        )?
        .min(MAX_ALLOWED_CD_BYTES);

        Ok(Self {
            max_entries,
            max_total_bytes,
            max_entry_bytes,
            max_cd_bytes,
            strip_mcpb_signature: opts.strip_mcpb_signature.unwrap_or(false),
        })
    }
}

fn read_u16_le(slice: &[u8]) -> u16 {
    u16::from_le_bytes([slice[0], slice[1]])
}

fn read_u32_le(slice: &[u8]) -> u32 {
    u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
}

fn read_u64_le(slice: &[u8]) -> u64 {
    u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ])
}

fn read_retry<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    cancelled: &AtomicBool,
    compressed: bool,
) -> std::result::Result<usize, ZipError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(ZipError::Closed);
    }
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(ZipError::Closed);
        }
        match reader.read(buf) {
            Ok(n) => return Ok(n),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                let reason = err.to_string();
                return Err(if compressed {
                    ZipError::CorruptStream(reason)
                } else {
                    ZipError::Io(reason)
                });
            }
        }
    }
}

fn read_exact_retry<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    cancelled: &AtomicBool,
    eof_message: &str,
) -> std::result::Result<(), ZipError> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = read_retry(reader, &mut buf[filled..], cancelled, false)?;
        if n == 0 {
            return Err(ZipError::Corrupt(eof_message.to_string()));
        }
        filled += n;
    }
    Ok(())
}

enum ZipSource {
    File(File),
    Memory(io::Cursor<Vec<u8>>),
}

impl Read for ZipSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buf),
            Self::Memory(cursor) => cursor.read(buf),
        }
    }
}

impl Seek for ZipSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(pos),
            Self::Memory(cursor) => cursor.seek(pos),
        }
    }
}

fn read_exact_at(
    source: &mut ZipSource,
    offset: u64,
    buf: &mut [u8],
    cancelled: &AtomicBool,
    eof_message: &str,
) -> std::result::Result<(), ZipError> {
    source
        .seek(SeekFrom::Start(offset))
        .map_err(|err| ZipError::Io(err.to_string()))?;
    read_exact_retry(source, buf, cancelled, eof_message)
}

fn ends_with_zip_eocd(prefix: &[u8]) -> bool {
    let min_len = ZIP_EOCD_MIN_BYTES as usize;
    if prefix.len() < min_len {
        return false;
    }
    let from = prefix
        .len()
        .saturating_sub(min_len + ZIP_MAX_COMMENT_BYTES as usize);
    for pos in (from..=prefix.len() - min_len).rev() {
        if read_u32_le(&prefix[pos..pos + 4]) == ZIP_EOCD_SIG {
            let comment_len = usize::from(read_u16_le(&prefix[pos + 20..pos + 22]));
            if pos + min_len + comment_len == prefix.len() {
                return true;
            }
        }
    }
    false
}

/// Returns the ZIP byte length of an MCPB buffer, excluding a complete trailing
/// `MCPB_SIG_V1` + u32le length + signature + `MCPB_SIG_END` block when it immediately follows
/// a valid ZIP EOCD record.
fn mcpb_zip_end(bytes: &[u8]) -> usize {
    if !bytes.ends_with(MCPB_SIGNATURE_END) {
        return bytes.len();
    }
    let mut search_end = bytes.len() - MCPB_SIGNATURE_END.len();
    while let Some(at) = memchr::memmem::rfind(&bytes[..search_end], MCPB_SIGNATURE) {
        let head = at + MCPB_SIGNATURE.len();
        if head + 4 <= bytes.len() {
            let sig_len = usize::try_from(read_u32_le(&bytes[head..head + 4])).ok();
            let expected_end = sig_len.and_then(|len| {
                head.checked_add(4)?
                    .checked_add(len)?
                    .checked_add(MCPB_SIGNATURE_END.len())
            });
            if expected_end == Some(bytes.len()) && ends_with_zip_eocd(&bytes[..at]) {
                return at;
            }
        }
        if at == 0 {
            break;
        }
        search_end = at + MCPB_SIGNATURE.len() - 1;
    }
    bytes.len()
}

fn skip_exact<R: Read>(
    reader: &mut R,
    mut count: u64,
    cancelled: &AtomicBool,
    eof_message: &str,
) -> std::result::Result<(), ZipError> {
    let mut scratch = [0u8; SKIP_SCRATCH_BYTES];
    while count > 0 {
        let want = (count.min(scratch.len() as u64)) as usize;
        read_exact_retry(reader, &mut scratch[..want], cancelled, eof_message)?;
        count -= want as u64;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct EocdFields {
    disk_number: u16,
    cd_start_disk: u16,
    entries_on_disk: u16,
    total_entries: u16,
    cd_size: u32,
    cd_offset: u32,
}

#[derive(Debug, Clone, Copy)]
struct CentralDirectoryLocation {
    total_entries: u64,
    cd_size: u64,
    cd_offset: u64,
    cd_end_limit: u64,
}

fn parse_zip64_eocd(
    source: &mut ZipSource,
    locator_offset: u64,
    locator: &[u8; 20],
    eocd: EocdFields,
    cancelled: &AtomicBool,
) -> std::result::Result<CentralDirectoryLocation, ZipError> {
    if read_u32_le(&locator[0..4]) != ZIP64_LOCATOR_SIG {
        return Err(ZipError::Corrupt(
            "Malformed ZIP64 end of central directory locator.".to_string(),
        ));
    }
    let zip64_eocd_disk = read_u32_le(&locator[4..8]);
    let zip64_eocd_offset = read_u64_le(&locator[8..16]);
    let total_disks = read_u32_le(&locator[16..20]);
    if zip64_eocd_disk != 0 || total_disks > 1 {
        return Err(ZipError::Unsupported(
            "Multi-disk ZIP archives are not supported.".to_string(),
        ));
    }
    if zip64_eocd_offset
        .checked_add(ZIP64_EOCD_MIN_BYTES)
        .is_none_or(|end| end > locator_offset)
    {
        return Err(ZipError::Corrupt(
            "Malformed ZIP64 end of central directory locator.".to_string(),
        ));
    }

    let mut record = [0u8; ZIP64_EOCD_MIN_BYTES as usize];
    read_exact_at(
        source,
        zip64_eocd_offset,
        &mut record,
        cancelled,
        "Malformed ZIP64 end of central directory record.",
    )?;
    if read_u32_le(&record[0..4]) != ZIP64_EOCD_SIG {
        return Err(ZipError::Corrupt(
            "Malformed ZIP64 end of central directory record.".to_string(),
        ));
    }
    let record_size = read_u64_le(&record[4..12]);
    if record_size < 44
        || zip64_eocd_offset
            .checked_add(12)
            .and_then(|v| v.checked_add(record_size))
            .is_none_or(|end| end > locator_offset)
    {
        return Err(ZipError::Corrupt(
            "Malformed ZIP64 end of central directory record.".to_string(),
        ));
    }

    let z64_disk = read_u32_le(&record[16..20]);
    let z64_cd_disk = read_u32_le(&record[20..24]);
    if z64_disk != 0 || z64_cd_disk != 0 {
        return Err(ZipError::Unsupported(
            "Multi-disk ZIP archives are not supported.".to_string(),
        ));
    }

    let z64_entries_on_disk = read_u64_le(&record[24..32]);
    let z64_total_entries = read_u64_le(&record[32..40]);
    let z64_cd_size = read_u64_le(&record[40..48]);
    let z64_cd_offset = read_u64_le(&record[48..56]);
    if z64_entries_on_disk != z64_total_entries {
        return Err(ZipError::Corrupt(
            "Malformed ZIP64 end of central directory record.".to_string(),
        ));
    }

    if (eocd.disk_number != 0xffff && eocd.disk_number != 0)
        || (eocd.cd_start_disk != 0xffff && eocd.cd_start_disk != 0)
    {
        return Err(ZipError::Unsupported(
            "Multi-disk ZIP archives are not supported.".to_string(),
        ));
    }
    if (eocd.entries_on_disk != 0xffff && u64::from(eocd.entries_on_disk) != z64_entries_on_disk)
        || (eocd.total_entries != 0xffff && u64::from(eocd.total_entries) != z64_total_entries)
        || (eocd.cd_size != 0xffff_ffff && u64::from(eocd.cd_size) != z64_cd_size)
        || (eocd.cd_offset != 0xffff_ffff && u64::from(eocd.cd_offset) != z64_cd_offset)
    {
        return Err(ZipError::Corrupt(
            "ZIP64 end of central directory record conflicts with EOCD.".to_string(),
        ));
    }

    Ok(CentralDirectoryLocation {
        total_entries: z64_total_entries,
        cd_size: z64_cd_size,
        cd_offset: z64_cd_offset,
        cd_end_limit: zip64_eocd_offset,
    })
}

fn read_zip64_locator(
    source: &mut ZipSource,
    tail: &[u8],
    eocd_rel: usize,
    eocd_offset: u64,
    cancelled: &AtomicBool,
) -> std::result::Result<[u8; 20], ZipError> {
    let mut locator = [0u8; 20];
    if eocd_rel >= locator.len() {
        locator.copy_from_slice(&tail[eocd_rel - ZIP64_LOCATOR_BYTES as usize..eocd_rel]);
        return Ok(locator);
    }
    let locator_offset = eocd_offset - ZIP64_LOCATOR_BYTES;
    read_exact_at(
        source,
        locator_offset,
        &mut locator,
        cancelled,
        "Malformed ZIP64 end of central directory locator.",
    )?;
    Ok(locator)
}

fn locate_central_directory(
    source: &mut ZipSource,
    file_size: u64,
    cancelled: &AtomicBool,
) -> std::result::Result<CentralDirectoryLocation, ZipError> {
    if file_size < ZIP_EOCD_MIN_BYTES {
        return Err(ZipError::Corrupt(
            "Invalid ZIP archive: missing end of central directory record.".to_string(),
        ));
    }

    let tail_len = (ZIP_EOCD_MIN_BYTES + ZIP_MAX_COMMENT_BYTES).min(file_size) as usize;
    let tail_start = file_size - tail_len as u64;
    let mut tail = vec![0u8; tail_len];
    read_exact_at(
        source,
        tail_start,
        &mut tail,
        cancelled,
        "Invalid ZIP archive: missing end of central directory record.",
    )?;

    let mut found_rel: Option<usize> = None;
    let last_possible = tail.len() - ZIP_EOCD_MIN_BYTES as usize;
    for pos in (0..=last_possible).rev() {
        if read_u32_le(&tail[pos..pos + 4]) == ZIP_EOCD_SIG {
            let comment_len = usize::from(read_u16_le(&tail[pos + 20..pos + 22]));
            if pos + ZIP_EOCD_MIN_BYTES as usize + comment_len == tail.len() {
                found_rel = Some(pos);
                break;
            }
        }
    }

    let Some(eocd_rel) = found_rel else {
        return Err(ZipError::Corrupt(
            "Invalid ZIP archive: missing end of central directory record.".to_string(),
        ));
    };

    let eocd_slice = &tail[eocd_rel..eocd_rel + ZIP_EOCD_MIN_BYTES as usize];
    let eocd = EocdFields {
        disk_number: read_u16_le(&eocd_slice[4..6]),
        cd_start_disk: read_u16_le(&eocd_slice[6..8]),
        entries_on_disk: read_u16_le(&eocd_slice[8..10]),
        total_entries: read_u16_le(&eocd_slice[10..12]),
        cd_size: read_u32_le(&eocd_slice[12..16]),
        cd_offset: read_u32_le(&eocd_slice[16..20]),
    };
    let eocd_offset = tail_start + eocd_rel as u64;

    let has_zip64_sentinel = eocd.disk_number == 0xffff
        || eocd.cd_start_disk == 0xffff
        || eocd.entries_on_disk == 0xffff
        || eocd.total_entries == 0xffff
        || eocd.cd_size == 0xffff_ffff
        || eocd.cd_offset == 0xffff_ffff;

    if has_zip64_sentinel {
        if eocd_offset < ZIP64_LOCATOR_BYTES {
            return Err(ZipError::Corrupt(
                "Malformed ZIP64 end of central directory locator.".to_string(),
            ));
        }
        let locator = read_zip64_locator(source, &tail, eocd_rel, eocd_offset, cancelled)?;
        return parse_zip64_eocd(
            source,
            eocd_offset - ZIP64_LOCATOR_BYTES,
            &locator,
            eocd,
            cancelled,
        );
    }

    if eocd.disk_number != 0 || eocd.cd_start_disk != 0 {
        return Err(ZipError::Unsupported(
            "Multi-disk ZIP archives are not supported.".to_string(),
        ));
    }
    if eocd.entries_on_disk != eocd.total_entries {
        return Err(ZipError::Corrupt(
            "Malformed ZIP end of central directory record.".to_string(),
        ));
    }

    let cd_offset = u64::from(eocd.cd_offset);
    let cd_size = u64::from(eocd.cd_size);
    // Validate optional ZIP64 EOCD + locator when written even without 32-bit overflow.
    if eocd_offset >= ZIP64_LOCATOR_BYTES
        && cd_offset
            .checked_add(cd_size)
            .is_some_and(|end| end <= eocd_offset - ZIP64_LOCATOR_BYTES)
    {
        let locator = read_zip64_locator(source, &tail, eocd_rel, eocd_offset, cancelled)?;
        if read_u32_le(&locator[0..4]) == ZIP64_LOCATOR_SIG {
            return parse_zip64_eocd(
                source,
                eocd_offset - ZIP64_LOCATOR_BYTES,
                &locator,
                eocd,
                cancelled,
            );
        }
    }

    Ok(CentralDirectoryLocation {
        total_entries: u64::from(eocd.total_entries),
        cd_size,
        cd_offset,
        cd_end_limit: eocd_offset,
    })
}

fn resolve_zip64_extra(
    extra: &[u8],
    uncomp_32: u32,
    comp_32: u32,
    offset_32: u32,
    disk_16: u16,
) -> std::result::Result<(u64, u64, u64, u32), ZipError> {
    let mut pos = 0usize;
    let mut zip64_block: Option<&[u8]> = None;

    while pos < extra.len() {
        if extra.len() - pos < 4 {
            return Err(ZipError::Corrupt("Malformed ZIP extra field.".to_string()));
        }
        let header_id = read_u16_le(&extra[pos..pos + 2]);
        let data_len = usize::from(read_u16_le(&extra[pos + 2..pos + 4]));
        let body_start = pos + 4;
        let body_end = body_start
            .checked_add(data_len)
            .filter(|&end| end <= extra.len())
            .ok_or_else(|| ZipError::Corrupt("Malformed ZIP extra field.".to_string()))?;
        if header_id == ZIP64_EXTRA_ID && zip64_block.is_none() {
            zip64_block = Some(&extra[body_start..body_end]);
        }
        pos = body_end;
    }

    let need_uncomp = uncomp_32 == 0xffff_ffff;
    let need_comp = comp_32 == 0xffff_ffff;
    let need_offset = offset_32 == 0xffff_ffff;
    let need_disk = disk_16 == 0xffff;

    if !need_uncomp && !need_comp && !need_offset && !need_disk {
        return Ok((
            u64::from(uncomp_32),
            u64::from(comp_32),
            u64::from(offset_32),
            u32::from(disk_16),
        ));
    }

    let Some(block) = zip64_block else {
        return Err(ZipError::Corrupt(
            "Missing ZIP64 extra field for central directory entry.".to_string(),
        ));
    };

    let mut cur = 0usize;
    let uncompressed_size = if need_uncomp {
        if block.len() - cur < 8 {
            return Err(ZipError::Corrupt(
                "Truncated ZIP64 extra field.".to_string(),
            ));
        }
        let val = read_u64_le(&block[cur..cur + 8]);
        cur += 8;
        val
    } else {
        u64::from(uncomp_32)
    };
    let compressed_size = if need_comp {
        if block.len() - cur < 8 {
            return Err(ZipError::Corrupt(
                "Truncated ZIP64 extra field.".to_string(),
            ));
        }
        let val = read_u64_le(&block[cur..cur + 8]);
        cur += 8;
        val
    } else {
        u64::from(comp_32)
    };
    let local_header_offset = if need_offset {
        if block.len() - cur < 8 {
            return Err(ZipError::Corrupt(
                "Truncated ZIP64 extra field.".to_string(),
            ));
        }
        let val = read_u64_le(&block[cur..cur + 8]);
        cur += 8;
        val
    } else {
        u64::from(offset_32)
    };
    let disk_start = if need_disk {
        if block.len() - cur < 4 {
            return Err(ZipError::Corrupt(
                "Truncated ZIP64 extra field.".to_string(),
            ));
        }
        read_u32_le(&block[cur..cur + 4])
    } else {
        u32::from(disk_16)
    };

    Ok((
        uncompressed_size,
        compressed_size,
        local_header_offset,
        disk_start,
    ))
}

fn classify_zip_entry(raw_name: &str, external_attrs: u32, uncompressed_size: u64) -> EntryKind {
    let raw_mode = (external_attrs >> 16) & 0xffff;
    let type_bits = raw_mode & ZIP_TYPE_MASK;
    let dos_dir = (external_attrs & ZIP_DOS_DIRECTORY) != 0;

    if type_bits == ZIP_SYMLINK {
        EntryKind::Symlink
    } else if type_bits != 0 && type_bits != ZIP_REGULAR && type_bits != ZIP_DIRECTORY {
        EntryKind::Other
    } else if raw_name.ends_with('/')
        || (uncompressed_size == 0 && (type_bits == ZIP_DIRECTORY || dos_dir))
    {
        EntryKind::Directory
    } else if type_bits == 0 || type_bits == ZIP_REGULAR {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

#[derive(Debug, Clone)]
struct ZipEntryRecord {
    index: u32,
    path: String,
    kind: EntryKind,
    mode: u32,
    compression_method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

impl ZipEntryRecord {
    fn to_native(&self) -> NativeZipEntry {
        NativeZipEntry {
            index: self.index,
            path: self.path.clone(),
            kind: self.kind.as_str().to_string(),
            mode: self.mode,
            uncompressed_size: self.uncompressed_size as i64,
        }
    }
}

fn parse_central_directory(
    source: &mut ZipSource,
    loc: CentralDirectoryLocation,
    limits: ResolvedLimits,
    cancelled: &AtomicBool,
) -> std::result::Result<Vec<ZipEntryRecord>, ZipError> {
    if loc
        .cd_offset
        .checked_add(loc.cd_size)
        .is_none_or(|end| end > loc.cd_end_limit)
    {
        return Err(ZipError::Corrupt(
            "Malformed ZIP central directory bounds.".to_string(),
        ));
    }
    if loc.total_entries > u64::from(limits.max_entries) {
        return Err(ZipError::TooManyEntries(limits.max_entries));
    }
    if loc.cd_size > limits.max_cd_bytes {
        return Err(ZipError::CdTooLarge);
    }

    source
        .seek(SeekFrom::Start(loc.cd_offset))
        .map_err(|err| ZipError::Io(err.to_string()))?;
    let mut reader = BufReader::with_capacity(IO_BUFFER_BYTES, source.by_ref().take(loc.cd_size));

    let cap = (loc.total_entries as usize).min(1024);
    let mut entries = Vec::with_capacity(cap);
    let mut consumed: u64 = 0;
    let mut declared_total_bytes: u64 = 0;
    let mut fixed = [0u8; ZIP_CD_FIXED_BYTES];

    while consumed < loc.cd_size {
        if cancelled.load(Ordering::Acquire) {
            return Err(ZipError::Closed);
        }
        if entries.len() as u64 >= u64::from(limits.max_entries) {
            return Err(ZipError::TooManyEntries(limits.max_entries));
        }
        if loc.cd_size - consumed < ZIP_CD_FIXED_BYTES as u64 {
            return Err(ZipError::Corrupt(
                "Malformed ZIP central directory header.".to_string(),
            ));
        }

        read_exact_retry(
            &mut reader,
            &mut fixed,
            cancelled,
            "Malformed ZIP central directory header.",
        )?;
        consumed += ZIP_CD_FIXED_BYTES as u64;

        if read_u32_le(&fixed[0..4]) != ZIP_CD_SIG {
            return Err(ZipError::Corrupt(
                "Malformed ZIP central directory header.".to_string(),
            ));
        }

        let flags = read_u16_le(&fixed[8..10]);
        let compression_method = read_u16_le(&fixed[10..12]);
        let crc32 = read_u32_le(&fixed[16..20]);
        let comp_32 = read_u32_le(&fixed[20..24]);
        let uncomp_32 = read_u32_le(&fixed[24..28]);
        let name_len = usize::from(read_u16_le(&fixed[28..30]));
        let extra_len = usize::from(read_u16_le(&fixed[30..32]));
        let comment_len = u64::from(read_u16_le(&fixed[32..34]));
        let disk_16 = read_u16_le(&fixed[34..36]);
        let external_attrs = read_u32_le(&fixed[38..42]);
        let offset_32 = read_u32_le(&fixed[42..46]);

        let var_len = (name_len as u64)
            .saturating_add(extra_len as u64)
            .saturating_add(comment_len);
        if var_len > loc.cd_size - consumed {
            return Err(ZipError::Corrupt(
                "Malformed ZIP central directory entry length.".to_string(),
            ));
        }

        let mut name_buf = vec![0u8; name_len];
        read_exact_retry(
            &mut reader,
            &mut name_buf,
            cancelled,
            "Malformed ZIP central directory entry length.",
        )?;
        let mut extra_buf = vec![0u8; extra_len];
        read_exact_retry(
            &mut reader,
            &mut extra_buf,
            cancelled,
            "Malformed ZIP central directory entry length.",
        )?;
        skip_exact(
            &mut reader,
            comment_len,
            cancelled,
            "Malformed ZIP central directory entry length.",
        )?;
        consumed += var_len;

        if (flags & (ZIP_FLAG_ENCRYPTED | ZIP_FLAG_STRONG_ENCRYPTED)) != 0 {
            return Err(ZipError::Unsupported(
                "Encrypted ZIP entries are not supported.".to_string(),
            ));
        }

        let (uncompressed_size, compressed_size, local_header_offset, disk_start) =
            resolve_zip64_extra(&extra_buf, uncomp_32, comp_32, offset_32, disk_16)?;
        if disk_start != 0 {
            return Err(ZipError::Unsupported(
                "Multi-disk ZIP archives are not supported.".to_string(),
            ));
        }
        if uncompressed_size > MAX_SAFE_JS_INT
            || compressed_size > MAX_SAFE_JS_INT
            || local_header_offset > MAX_SAFE_JS_INT
        {
            return Err(ZipError::Corrupt(
                "ZIP entry size or offset exceeds safe integer range.".to_string(),
            ));
        }
        if local_header_offset
            .checked_add(ZIP_LOCAL_FIXED_BYTES as u64)
            .is_none_or(|end| end > loc.cd_offset)
        {
            return Err(ZipError::Corrupt(
                "Malformed ZIP local file header offset.".to_string(),
            ));
        }

        let path = String::from_utf8_lossy(&name_buf).into_owned();
        if compression_method == ZIP_METHOD_STORE && compressed_size != uncompressed_size {
            return Err(ZipError::Corrupt(format!(
                "Malformed stored ZIP entry \"{path}\": compressed and uncompressed sizes differ."
            )));
        }

        let kind = classify_zip_entry(&path, external_attrs, uncompressed_size);
        let mode = (external_attrs >> 16) & 0xffff;

        if kind == EntryKind::File {
            if uncompressed_size > limits.max_entry_bytes {
                return Err(ZipError::EntryTooLarge(path));
            }
            declared_total_bytes = declared_total_bytes
                .checked_add(uncompressed_size)
                .ok_or(ZipError::TotalTooLarge)?;
            if declared_total_bytes > limits.max_total_bytes {
                return Err(ZipError::TotalTooLarge);
            }
        }

        let index = u32::try_from(entries.len())
            .map_err(|_| ZipError::TooManyEntries(limits.max_entries))?;
        entries.push(ZipEntryRecord {
            index,
            path,
            kind,
            mode,
            compression_method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
        });
    }

    if entries.len() as u64 != loc.total_entries {
        return Err(ZipError::Corrupt(
            "ZIP central directory entry count mismatch.".to_string(),
        ));
    }

    Ok(entries)
}

enum EntryInput {
    Stored(io::Take<ZipSource>),
    Deflated(Box<DeflateDecoder<BufReader<io::Take<ZipSource>>>>),
}

impl EntryInput {
    fn read(
        &mut self,
        buf: &mut [u8],
        cancelled: &AtomicBool,
    ) -> std::result::Result<usize, ZipError> {
        match self {
            Self::Stored(reader) => read_retry(reader, buf, cancelled, false),
            Self::Deflated(decoder) => read_retry(decoder, buf, cancelled, true),
        }
    }

    fn finish(self, entry: &ZipEntryRecord) -> std::result::Result<ZipSource, ZipError> {
        match self {
            Self::Stored(reader) => Ok(reader.into_inner()),
            Self::Deflated(decoder) => {
                // BufReader may have fetched the entire slice. Only the decoder
                // knows how many compressed bytes belonged to the DEFLATE stream.
                if decoder.total_in() != entry.compressed_size {
                    return Err(ZipError::Corrupt("ZIP compressed size mismatch.".into()));
                }
                Ok(decoder.into_inner().into_inner().into_inner())
            }
        }
    }
}

enum FileSlot {
    Idle(ZipSource),
    Reading {
        input: EntryInput,
        index: usize,
        written: u64,
        hasher: Hasher,
    },
    Closed,
}

struct ZipFileState {
    slot: FileSlot,
    file_size: u64,
    cd_offset: u64,
    entries: Arc<Vec<ZipEntryRecord>>,
    limits: ResolvedLimits,
    actual_total_bytes: u64,
    cancelled: Arc<AtomicBool>,
}

impl ZipFileState {
    fn open_source(
        mut source: ZipSource,
        file_size: u64,
        limits: ResolvedLimits,
        cancelled: Arc<AtomicBool>,
    ) -> std::result::Result<(Self, Arc<Vec<ZipEntryRecord>>), ZipError> {
        let loc = locate_central_directory(&mut source, file_size, &cancelled)?;
        let entries = Arc::new(parse_central_directory(
            &mut source,
            loc,
            limits,
            &cancelled,
        )?);
        let state = Self {
            slot: FileSlot::Idle(source),
            file_size,
            cd_offset: loc.cd_offset,
            entries: Arc::clone(&entries),
            limits,
            actual_total_bytes: 0,
            cancelled,
        };
        Ok((state, entries))
    }

    fn open(
        path: &str,
        limits: ResolvedLimits,
        cancelled: Arc<AtomicBool>,
    ) -> std::result::Result<(Self, Arc<Vec<ZipEntryRecord>>), ZipError> {
        if limits.strip_mcpb_signature {
            return Err(ZipError::Unsupported(
                "stripMcpbSignature is only supported when opening a ZIP buffer.".to_string(),
            ));
        }
        let file = File::open(Path::new(path)).map_err(|err| ZipError::Io(err.to_string()))?;
        let file_size = file
            .metadata()
            .map_err(|err| ZipError::Io(err.to_string()))?
            .len();
        Self::open_source(ZipSource::File(file), file_size, limits, cancelled)
    }

    fn open_buffer(
        mut bytes: Vec<u8>,
        limits: ResolvedLimits,
        cancelled: Arc<AtomicBool>,
    ) -> std::result::Result<(Self, Arc<Vec<ZipEntryRecord>>), ZipError> {
        if limits.strip_mcpb_signature {
            let zip_end = mcpb_zip_end(&bytes);
            bytes.truncate(zip_end);
        }
        let file_size = bytes.len() as u64;
        Self::open_source(
            ZipSource::Memory(io::Cursor::new(bytes)),
            file_size,
            limits,
            cancelled,
        )
    }

    fn open_entry(
        &mut self,
        index: u32,
        max_bytes_override: Option<u64>,
    ) -> std::result::Result<(), ZipError> {
        if self.cancelled.load(Ordering::Acquire) {
            self.slot = FileSlot::Closed;
            return Err(ZipError::Closed);
        }
        let Some(entry) = self.entries.get(index as usize) else {
            return Err(ZipError::InvalidArg("ZIP entry index out of range."));
        };

        let limit = max_bytes_override.unwrap_or(self.limits.max_entry_bytes);
        if entry.uncompressed_size > limit {
            return Err(ZipError::EntryTooLarge(entry.path.clone()));
        }
        if entry.kind == EntryKind::File
            && entry.uncompressed_size
                > self
                    .limits
                    .max_total_bytes
                    .saturating_sub(self.actual_total_bytes)
        {
            return Err(ZipError::TotalTooLarge);
        }

        if entry.compression_method != ZIP_METHOD_STORE
            && entry.compression_method != ZIP_METHOD_DEFLATE
        {
            return Err(ZipError::Unsupported(format!(
                "Unsupported ZIP compression method {} for \"{}\".",
                entry.compression_method, entry.path
            )));
        }
        if entry.compression_method == ZIP_METHOD_STORE
            && entry.compressed_size != entry.uncompressed_size
        {
            return Err(ZipError::Corrupt(format!(
                "Malformed stored ZIP entry \"{}\": compressed and uncompressed sizes differ.",
                entry.path
            )));
        }

        let mut file = match std::mem::replace(&mut self.slot, FileSlot::Closed) {
            FileSlot::Idle(file) => file,
            FileSlot::Reading { .. } => {
                return Err(ZipError::InvalidArg("Previous ZIP entry is still open."));
            }
            FileSlot::Closed => return Err(ZipError::Closed),
        };
        let mut lfh = [0u8; ZIP_LOCAL_FIXED_BYTES];
        read_exact_at(
            &mut file,
            entry.local_header_offset,
            &mut lfh,
            &self.cancelled,
            &format!("Malformed ZIP local file header for \"{}\".", entry.path),
        )?;

        if read_u32_le(&lfh[0..4]) != ZIP_LOCAL_SIG {
            return Err(ZipError::Corrupt(format!(
                "Malformed ZIP local file header for \"{}\".",
                entry.path
            )));
        }
        let local_flags = read_u16_le(&lfh[6..8]);
        if (local_flags & (ZIP_FLAG_ENCRYPTED | ZIP_FLAG_STRONG_ENCRYPTED)) != 0 {
            return Err(ZipError::Unsupported(
                "Encrypted ZIP entries are not supported.".to_string(),
            ));
        }
        let local_method = read_u16_le(&lfh[8..10]);
        if local_method != entry.compression_method {
            return Err(ZipError::Corrupt(format!(
                "ZIP local file header compression method mismatch for \"{}\".",
                entry.path
            )));
        }
        if (local_flags & ZIP_FLAG_DATA_DESCRIPTOR) == 0 {
            let local_crc = read_u32_le(&lfh[14..18]);
            let local_comp = read_u32_le(&lfh[18..22]);
            let local_uncomp = read_u32_le(&lfh[22..26]);
            if local_crc != entry.crc32 {
                return Err(ZipError::Corrupt(format!(
                    "ZIP local file header CRC-32 mismatch for \"{}\".",
                    entry.path
                )));
            }
            if local_comp != 0xffff_ffff && u64::from(local_comp) != entry.compressed_size {
                return Err(ZipError::Corrupt(format!(
                    "ZIP local file header compressed size mismatch for \"{}\".",
                    entry.path
                )));
            }
            if local_uncomp != 0xffff_ffff && u64::from(local_uncomp) != entry.uncompressed_size {
                return Err(ZipError::Corrupt(format!(
                    "ZIP local file header uncompressed size mismatch for \"{}\".",
                    entry.path
                )));
            }
        }

        let local_name_len = u64::from(read_u16_le(&lfh[26..28]));
        let local_extra_len = u64::from(read_u16_le(&lfh[28..30]));
        let data_start = entry
            .local_header_offset
            .checked_add(ZIP_LOCAL_FIXED_BYTES as u64)
            .and_then(|v| v.checked_add(local_name_len))
            .and_then(|v| v.checked_add(local_extra_len))
            .ok_or_else(|| {
                ZipError::Corrupt(format!(
                    "Malformed ZIP local file header for \"{}\".",
                    entry.path
                ))
            })?;
        let data_end = data_start
            .checked_add(entry.compressed_size)
            .ok_or_else(|| {
                ZipError::Corrupt(format!(
                    "Truncated ZIP entry payload for \"{}\".",
                    entry.path
                ))
            })?;
        if data_end > self.cd_offset || data_end > self.file_size {
            return Err(ZipError::Corrupt(format!(
                "Truncated ZIP entry payload for \"{}\".",
                entry.path
            )));
        }

        file.seek(SeekFrom::Start(data_start))
            .map_err(|err| ZipError::Io(err.to_string()))?;

        let take = file.take(entry.compressed_size);
        let input = if entry.compression_method == ZIP_METHOD_STORE {
            EntryInput::Stored(take)
        } else {
            let buffered = BufReader::with_capacity(IO_BUFFER_BYTES, take);
            EntryInput::Deflated(Box::new(DeflateDecoder::new(buffered)))
        };
        self.slot = FileSlot::Reading {
            input,
            index: index as usize,
            written: 0,
            hasher: Hasher::new(),
        };
        Ok(())
    }

    fn read_chunk(&mut self, max_bytes: usize) -> std::result::Result<Option<Vec<u8>>, ZipError> {
        if self.cancelled.load(Ordering::Acquire) {
            self.slot = FileSlot::Closed;
            return Err(ZipError::Closed);
        }
        let (mut input, index, mut written, mut hasher) =
            match std::mem::replace(&mut self.slot, FileSlot::Closed) {
                FileSlot::Closed => return Err(ZipError::Closed),
                FileSlot::Idle(file) => {
                    self.slot = FileSlot::Idle(file);
                    return Ok(None);
                }
                FileSlot::Reading {
                    input,
                    index,
                    written,
                    hasher,
                } => (input, index, written, hasher),
            };
        let entry = &self.entries[index];
        // Opening checked the declared size against both budgets. Never pass more
        // than that to the caller, even if the central directory understates it.
        let remaining = entry.uncompressed_size - written;
        let want = remaining.min(max_bytes.clamp(1, MAX_CHUNK_BYTES) as u64) as usize;
        let mut buf = vec![0u8; want];
        let count = input.read(&mut buf, &self.cancelled)?;
        if count == 0 && remaining != 0 {
            return Err(ZipError::Corrupt("Truncated ZIP entry payload.".into()));
        }
        buf.truncate(count);
        hasher.update(&buf);
        written += count as u64;
        if entry.kind == EntryKind::File {
            self.actual_total_bytes += count as u64;
        }

        if written == entry.uncompressed_size {
            // Validate empty entries too, and check CRC before returning the final chunk.
            if input.read(&mut [0; 1], &self.cancelled)? != 0 {
                return Err(ZipError::DeclaredSizeExceeded);
            }
            if hasher.finalize() != entry.crc32 {
                return Err(ZipError::CrcMismatch(entry.path.clone()));
            }
            self.slot = FileSlot::Idle(input.finish(entry)?);
        } else {
            self.slot = FileSlot::Reading {
                input,
                index,
                written,
                hasher,
            };
        }
        Ok((count != 0).then_some(buf))
    }
}

struct ZipReaderShared {
    state: AsyncMutex<Option<ZipFileState>>,
    entries: Arc<Vec<ZipEntryRecord>>,
    cancelled: Arc<AtomicBool>,
    closed: AtomicBool,
}

impl ZipReaderShared {
    fn new(
        state: ZipFileState,
        entries: Arc<Vec<ZipEntryRecord>>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            state: AsyncMutex::new(Some(state)),
            entries,
            cancelled,
            closed: AtomicBool::new(false),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.closed.store(true, Ordering::Release);
    }

    fn entries(&self, start: u32) -> Result<Vec<NativeZipEntry>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ZipError::Closed.into_napi());
        }
        // Bound synchronous N-API object creation on the host event loop.
        Ok(self
            .entries
            .iter()
            .skip(start as usize)
            .take(256)
            .map(ZipEntryRecord::to_native)
            .collect())
    }

    async fn with_state<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut ZipFileState) -> std::result::Result<T, ZipError> + Send + 'static,
    ) -> Result<T> {
        let mut guard = self.state.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(ZipError::Closed.into_napi());
        }
        let mut state = guard.take().ok_or_else(|| ZipError::Closed.into_napi())?;
        let outcome = tokio::task::spawn_blocking(move || {
            let result = operation(&mut state)?;
            Ok::<_, ZipError>((state, result))
        })
        .await;
        match outcome {
            Ok(Ok((state, result))) => {
                *guard = Some(state);
                Ok(result)
            }
            failure => {
                self.cancel();
                match failure {
                    Ok(Err(err)) => Err(err.into_napi()),
                    _ => Err(Error::from_reason(
                        "ZIP_IO: ZIP reader background task failed.",
                    )),
                }
            }
        }
    }

    async fn open_entry(&self, index: u32, max_bytes: Option<f64>) -> Result<()> {
        let limit = parse_optional_max_bytes(max_bytes).map_err(ZipError::into_napi)?;
        self.with_state(move |state| state.open_entry(index, limit))
            .await
    }

    async fn read_chunk(&self, max_bytes: Option<u32>) -> Result<Option<Buffer>> {
        let want = max_bytes.map_or(DEFAULT_CHUNK_BYTES, |n| n as usize);
        let chunk = self.with_state(move |state| state.read_chunk(want)).await?;
        Ok(chunk.map(Buffer::from))
    }

    async fn close(&self) -> Result<()> {
        self.cancel();
        let mut guard = self.state.lock().await;
        if let Some(state) = guard.take() {
            tokio::task::spawn_blocking(move || drop(state))
                .await
                .map_err(|_| Error::from_reason("ZIP_IO: ZIP reader close failed."))?;
        }
        Ok(())
    }
}

#[napi]
pub struct NativeZipReader {
    inner: Arc<ZipReaderShared>,
}

impl Drop for NativeZipReader {
    fn drop(&mut self) {
        self.inner.cancel();
    }
}

#[napi]
impl NativeZipReader {
    #[napi]
    pub fn entries(&self, start: u32) -> Result<Vec<NativeZipEntry>> {
        self.inner.entries(start)
    }

    #[napi]
    pub fn open_entry<'env>(
        &self,
        env: &'env Env,
        index: u32,
        max_bytes: Option<f64>,
    ) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.open_entry(index, max_bytes).await })
    }

    #[napi]
    pub fn read_chunk<'env>(
        &self,
        env: &'env Env,
        max_bytes: Option<u32>,
    ) -> Result<PromiseRaw<'env, Option<Buffer>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.read_chunk(max_bytes).await })
    }

    #[napi]
    pub fn close<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.close().await })
    }
}

#[napi]
pub fn open_zip_file<'env>(
    env: &'env Env,
    path: String,
    options: Option<NativeZipOpenOptions>,
) -> Result<PromiseRaw<'env, NativeZipReader>> {
    env.spawn_future(async move {
        let limits = ResolvedLimits::from_options(options).map_err(ZipError::into_napi)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancelled);
        let (state, entries) =
            tokio::task::spawn_blocking(move || ZipFileState::open(&path, limits, cancel_clone))
                .await
                .map_err(|_| Error::from_reason("ZIP_IO: ZIP open task failed."))?
                .map_err(ZipError::into_napi)?;
        Ok(NativeZipReader {
            inner: Arc::new(ZipReaderShared::new(state, entries, cancelled)),
        })
    })
}

#[napi]
pub fn open_zip_buffer<'env>(
    env: &'env Env,
    data: Buffer,
    options: Option<NativeZipOpenOptions>,
) -> Result<PromiseRaw<'env, NativeZipReader>> {
    env.spawn_future(async move {
        let limits = ResolvedLimits::from_options(options).map_err(ZipError::into_napi)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancelled);
        let (state, entries) = tokio::task::spawn_blocking(move || {
            let bytes = data.as_ref().to_vec();
            drop(data);
            ZipFileState::open_buffer(bytes, limits, cancel_clone)
        })
        .await
        .map_err(|_| Error::from_reason("ZIP_IO: ZIP open task failed."))?
        .map_err(ZipError::into_napi)?;
        Ok(NativeZipReader {
            inner: Arc::new(ZipReaderShared::new(state, entries, cancelled)),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;

    use flate2::Compression;
    use flate2::write::DeflateEncoder;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempZip {
        path: PathBuf,
    }

    impl TempZip {
        fn write(bytes: &[u8]) -> Self {
            let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("kettu-zip-archive-{}-{id}.zip", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            Self { path }
        }

        fn path_str(&self) -> &str {
            self.path.to_str().unwrap()
        }
    }

    impl Drop for TempZip {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[derive(Clone)]
    struct SpecEntry<'a> {
        name: &'a str,
        data: &'a [u8],
        method: u16,
        unix_mode: u32,
        flags: u16,
        crc_override: Option<u32>,
        declared_uncomp_override: Option<u64>,
    }

    impl<'a> SpecEntry<'a> {
        fn stored(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                method: ZIP_METHOD_STORE,
                unix_mode: 0o100_644,
                flags: 0x0800,
                crc_override: None,
                declared_uncomp_override: None,
            }
        }

        fn deflated(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                method: ZIP_METHOD_DEFLATE,
                unix_mode: 0o100_644,
                flags: 0x0800,
                crc_override: None,
                declared_uncomp_override: None,
            }
        }
    }

    fn deflate_raw(data: &[u8]) -> Vec<u8> {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn crc32_of(data: &[u8]) -> u32 {
        let mut h = Hasher::new();
        h.update(data);
        h.finalize()
    }

    fn build_zip(entries: &[SpecEntry<'_>], zip64: bool) -> Vec<u8> {
        let mut local = Vec::new();
        let mut central = Vec::new();

        for entry in entries {
            let name_bytes = entry.name.as_bytes();
            let payload = if entry.method == ZIP_METHOD_DEFLATE {
                deflate_raw(entry.data)
            } else {
                entry.data.to_vec()
            };
            let crc = entry.crc_override.unwrap_or_else(|| crc32_of(entry.data));
            let uncomp = entry
                .declared_uncomp_override
                .unwrap_or(entry.data.len() as u64);
            let comp = payload.len() as u64;
            let local_offset = local.len() as u64;
            let external_attrs = entry.unix_mode << 16;

            let mut local_extra = Vec::new();
            if zip64 {
                local_extra.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
                local_extra.extend_from_slice(&16u16.to_le_bytes());
                local_extra.extend_from_slice(&uncomp.to_le_bytes());
                local_extra.extend_from_slice(&comp.to_le_bytes());
            }

            let lfh_comp = if zip64 { 0xffff_ffff } else { comp as u32 };
            let lfh_uncomp = if zip64 { 0xffff_ffff } else { uncomp as u32 };
            let ver_needed: u16 = if zip64 { 45 } else { 20 };

            local.extend_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
            local.extend_from_slice(&ver_needed.to_le_bytes());
            local.extend_from_slice(&entry.flags.to_le_bytes());
            local.extend_from_slice(&entry.method.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&crc.to_le_bytes());
            local.extend_from_slice(&lfh_comp.to_le_bytes());
            local.extend_from_slice(&lfh_uncomp.to_le_bytes());
            local.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            local.extend_from_slice(&(local_extra.len() as u16).to_le_bytes());
            local.extend_from_slice(name_bytes);
            local.extend_from_slice(&local_extra);
            local.extend_from_slice(&payload);

            let mut cd_extra = Vec::new();
            if zip64 {
                cd_extra.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
                cd_extra.extend_from_slice(&24u16.to_le_bytes());
                cd_extra.extend_from_slice(&uncomp.to_le_bytes());
                cd_extra.extend_from_slice(&comp.to_le_bytes());
                cd_extra.extend_from_slice(&local_offset.to_le_bytes());
            }

            let cd_comp = if zip64 { 0xffff_ffff } else { comp as u32 };
            let cd_uncomp = if zip64 { 0xffff_ffff } else { uncomp as u32 };
            let cd_off = if zip64 {
                0xffff_ffff
            } else {
                local_offset as u32
            };

            central.extend_from_slice(&ZIP_CD_SIG.to_le_bytes());
            central.extend_from_slice(&((3u16 << 8) | ver_needed).to_le_bytes());
            central.extend_from_slice(&ver_needed.to_le_bytes());
            central.extend_from_slice(&entry.flags.to_le_bytes());
            central.extend_from_slice(&entry.method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&cd_comp.to_le_bytes());
            central.extend_from_slice(&cd_uncomp.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&(cd_extra.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&external_attrs.to_le_bytes());
            central.extend_from_slice(&cd_off.to_le_bytes());
            central.extend_from_slice(name_bytes);
            central.extend_from_slice(&cd_extra);
        }

        let cd_offset = local.len() as u64;
        let cd_size = central.len() as u64;
        let count = entries.len() as u64;

        let mut out = local;
        out.extend_from_slice(&central);

        if zip64 {
            let z64_eocd_offset = out.len() as u64;
            out.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
            out.extend_from_slice(&44u64.to_le_bytes());
            out.extend_from_slice(&45u16.to_le_bytes());
            out.extend_from_slice(&45u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&cd_size.to_le_bytes());
            out.extend_from_slice(&cd_offset.to_le_bytes());

            out.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&z64_eocd_offset.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());

            out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0xffffu16.to_le_bytes());
            out.extend_from_slice(&0xffffu16.to_le_bytes());
            out.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
            out.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
        } else {
            out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&(count as u16).to_le_bytes());
            out.extend_from_slice(&(count as u16).to_le_bytes());
            out.extend_from_slice(&(cd_size as u32).to_le_bytes());
            out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
        }

        out
    }

    fn read_entry_all(
        state: &mut ZipFileState,
        index: u32,
        max_bytes: Option<u64>,
        chunk_size: usize,
    ) -> std::result::Result<Vec<u8>, ZipError> {
        state.open_entry(index, max_bytes)?;
        let mut out = Vec::new();
        while let Some(chunk) = state.read_chunk(chunk_size)? {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    #[test]
    fn reads_zip_and_zip64_store_deflate_empty_and_symlink_in_chunks() {
        let large_payload = vec![0x5a_u8; 3_000];
        let mut symlink_entry = SpecEntry::stored("bin/agent", b"../libexec/agent");
        symlink_entry.unix_mode = 0o120_777;
        let mut exec_entry = SpecEntry::deflated("libexec/agent", &large_payload);
        exec_entry.unix_mode = 0o100_755;
        let empty_deflate = SpecEntry::deflated("empty.txt", b"");
        let stored_file = SpecEntry::stored("readme.txt", b"hello zip");

        for zip64 in [false, true] {
            let bytes = build_zip(
                &[
                    SpecEntry {
                        name: "libexec/",
                        data: b"",
                        method: ZIP_METHOD_STORE,
                        unix_mode: 0o040_755,
                        flags: 0x0800,
                        crc_override: None,
                        declared_uncomp_override: None,
                    },
                    exec_entry.clone(),
                    symlink_entry.clone(),
                    empty_deflate.clone(),
                    stored_file.clone(),
                ],
                zip64,
            );
            let tmp = TempZip::write(&bytes);
            let limits = ResolvedLimits::from_options(None).unwrap();
            let (mut state, entries) =
                ZipFileState::open(tmp.path_str(), limits, Arc::new(AtomicBool::new(false)))
                    .unwrap();

            assert_eq!(entries.len(), 5);
            assert_eq!(entries[0].kind, EntryKind::Directory);
            assert_eq!(entries[1].kind, EntryKind::File);
            assert_eq!(entries[1].mode, 0o100_755);
            assert_eq!(entries[2].kind, EntryKind::Symlink);
            assert_eq!(entries[3].kind, EntryKind::File);
            assert_eq!(entries[4].kind, EntryKind::File);

            // Open symlink out of order first, then files.
            assert_eq!(
                read_entry_all(&mut state, 2, Some(4096), 7).unwrap(),
                b"../libexec/agent"
            );
            assert_eq!(
                read_entry_all(&mut state, 1, None, 137).unwrap(),
                large_payload
            );
            assert_eq!(read_entry_all(&mut state, 3, None, 64).unwrap(), b"");
            assert_eq!(
                read_entry_all(&mut state, 4, None, 4).unwrap(),
                b"hello zip"
            );
            drop(state);
        }
    }

    #[test]
    fn enforces_crc_limits_forged_size_encryption_and_method_checks() {
        // Bad CRC on deflated entry.
        let mut bad_crc = SpecEntry::deflated("bad.txt", b"hello world");
        bad_crc.crc_override = Some(0x1234_5678);
        let tmp = TempZip::write(&build_zip(&[bad_crc], false));
        let limits = ResolvedLimits::from_options(None).unwrap();
        let (mut state, _) =
            ZipFileState::open(tmp.path_str(), limits, Arc::new(AtomicBool::new(false))).unwrap();
        let err = read_entry_all(&mut state, 0, None, 64).unwrap_err();
        assert!(matches!(err, ZipError::CrcMismatch(_)));
        drop(state);

        // Forged small declared uncompressed size hiding larger deflate payload.
        let bomb_data = vec![b'A'; 8192];
        let mut forged = SpecEntry::deflated("forged.bin", &bomb_data);
        forged.declared_uncomp_override = Some(16);
        let tmp = TempZip::write(&build_zip(&[forged], false));
        let limits = ResolvedLimits::from_options(Some(NativeZipOpenOptions {
            max_total_bytes: Some(1024.0),
            ..Default::default()
        }))
        .unwrap();
        let (mut state, _) =
            ZipFileState::open(tmp.path_str(), limits, Arc::new(AtomicBool::new(false))).unwrap();
        let err = read_entry_all(&mut state, 0, None, 128).unwrap_err();
        assert!(matches!(err, ZipError::DeclaredSizeExceeded));
        drop(state);

        // Encrypted entry rejected at open.
        let mut encrypted = SpecEntry::stored("secret.txt", b"abc");
        encrypted.flags |= ZIP_FLAG_ENCRYPTED;
        let tmp = TempZip::write(&build_zip(&[encrypted], false));
        let limits = ResolvedLimits::from_options(None).unwrap();
        let err = ZipFileState::open(tmp.path_str(), limits, Arc::new(AtomicBool::new(false)))
            .err()
            .unwrap();
        assert!(matches!(err, ZipError::Unsupported(_)));

        // Unsupported compression method rejected on open_entry.
        let mut unsupported = SpecEntry::stored("weird.bin", b"abc");
        unsupported.method = 99;
        let tmp = TempZip::write(&build_zip(&[unsupported], false));
        let (mut state, _) =
            ZipFileState::open(tmp.path_str(), limits, Arc::new(AtomicBool::new(false))).unwrap();
        let err = state.open_entry(0, None).unwrap_err();
        assert!(matches!(err, ZipError::Unsupported(_)));
        drop(state);

        // Entry count limit rejected at open.
        let tmp = TempZip::write(&build_zip(
            &[
                SpecEntry::stored("a.txt", b"1"),
                SpecEntry::stored("b.txt", b"2"),
            ],
            true,
        ));
        let tight = ResolvedLimits::from_options(Some(NativeZipOpenOptions {
            max_entries: Some(1),
            ..Default::default()
        }))
        .unwrap();
        let err = ZipFileState::open(tmp.path_str(), tight, Arc::new(AtomicBool::new(false)))
            .err()
            .unwrap();
        assert!(matches!(err, ZipError::TooManyEntries(1)));
    }

    #[test]
    fn reads_zip_and_zip64_from_memory_preserving_raw_paths_types_and_duplicates() {
        let mut symlink_entry = SpecEntry::stored("links/escape", b"../secret");
        symlink_entry.unix_mode = 0o120_777;
        let mut fifo_slash = SpecEntry::stored("special/fifo/", b"");
        fifo_slash.unix_mode = 0o010_644;

        for zip64 in [false, true] {
            let bytes = build_zip(
                &[
                    SpecEntry::deflated("../raw/escape.txt", b"first"),
                    SpecEntry::stored("dup.txt", b"one"),
                    SpecEntry::deflated("dup.txt", b"two"),
                    symlink_entry.clone(),
                    fifo_slash.clone(),
                ],
                zip64,
            );
            let limits = ResolvedLimits::from_options(None).unwrap();
            let (mut state, entries) =
                ZipFileState::open_buffer(bytes, limits, Arc::new(AtomicBool::new(false))).unwrap();

            assert_eq!(entries.len(), 5);
            assert_eq!(entries[0].path, "../raw/escape.txt");
            assert_eq!(entries[0].kind, EntryKind::File);
            assert_eq!(entries[1].path, "dup.txt");
            assert_eq!(entries[2].path, "dup.txt");
            assert_eq!(entries[3].kind, EntryKind::Symlink);
            assert_eq!(entries[4].kind, EntryKind::Other);

            assert_eq!(read_entry_all(&mut state, 0, None, 16).unwrap(), b"first");
            assert_eq!(read_entry_all(&mut state, 1, None, 16).unwrap(), b"one");
            assert_eq!(read_entry_all(&mut state, 2, None, 16).unwrap(), b"two");
            assert_eq!(
                read_entry_all(&mut state, 3, None, 16).unwrap(),
                b"../secret"
            );
        }
    }

    #[test]
    fn handles_mcpb_signed_container_boundaries_without_false_positives() {
        let mut sig_block = Vec::new();
        let sig_payload = vec![0xab_u8; 64];
        sig_block.extend_from_slice(MCPB_SIGNATURE);
        sig_block.extend_from_slice(&(sig_payload.len() as u32).to_le_bytes());
        sig_block.extend_from_slice(&sig_payload);
        sig_block.extend_from_slice(MCPB_SIGNATURE_END);

        let zip_bytes = build_zip(
            &[SpecEntry::deflated("manifest.json", b"{\"ok\":true}")],
            false,
        );
        let mut signed = zip_bytes.clone();
        signed.extend_from_slice(&sig_block);

        // Strict ZIP open rejects trailing signature bytes by default.
        let strict = ResolvedLimits::from_options(None).unwrap();
        assert!(matches!(
            ZipFileState::open_buffer(signed.clone(), strict, Arc::new(AtomicBool::new(false))),
            Err(ZipError::Corrupt(_))
        ));

        // Opting in strips only a complete trailing MCPB signature block after EOCD.
        let mcpb_limits = ResolvedLimits::from_options(Some(NativeZipOpenOptions {
            strip_mcpb_signature: Some(true),
            ..Default::default()
        }))
        .unwrap();
        let (mut state, entries) =
            ZipFileState::open_buffer(signed, mcpb_limits, Arc::new(AtomicBool::new(false)))
                .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            read_entry_all(&mut state, 0, Some(1024), 32).unwrap(),
            b"{\"ok\":true}"
        );

        // Unsigned bundle whose stored file contains the signature markers still opens cleanly.
        let marker_payload = b"const a = \"MCPB_SIG_V1\"; const b = \"MCPB_SIG_END\";";
        let unsigned = build_zip(
            &[SpecEntry::stored("server/index.js", marker_payload)],
            false,
        );
        let (mut state, _) =
            ZipFileState::open_buffer(unsigned, mcpb_limits, Arc::new(AtomicBool::new(false)))
                .unwrap();
        assert_eq!(
            read_entry_all(&mut state, 0, Some(1024), 32).unwrap(),
            marker_payload
        );

        // Corrupted signature length after MCPB_SIG_V1 is rejected.
        let mut bad_sig = zip_bytes;
        bad_sig.extend_from_slice(MCPB_SIGNATURE);
        bad_sig.extend_from_slice(&999u32.to_le_bytes());
        bad_sig.extend_from_slice(&sig_payload);
        bad_sig.extend_from_slice(MCPB_SIGNATURE_END);
        assert!(matches!(
            ZipFileState::open_buffer(bad_sig, mcpb_limits, Arc::new(AtomicBool::new(false))),
            Err(ZipError::Corrupt(_))
        ));
    }
}
