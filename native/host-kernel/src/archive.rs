//! Read-only, bounded, streaming decompression and TAR archive parsing.
//!
//! Supports raw `.tar`, `.tar.gz` (single and multi-member gzip), and `.tar.bz2`
//! (single and multi-stream bzip2) from files or in-memory buffers. All I/O and
//! decompression run on Tokio's blocking pool so the JS event loop never blocks,
//! and strict bounds on entry count, entry size, total regular-file bytes,
//! total decompressed stream bytes, and extended metadata headers are enforced
//! without ever writing to disk or invoking external binaries.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};

use bzip2::bufread::MultiBzDecoder;
use flate2::bufread::MultiGzDecoder;
use napi::Status;
use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use tokio::sync::Mutex as AsyncMutex;

const MIB: u64 = 1024 * 1024;
const TAR_BLOCK_BYTES: usize = 512;
const TAR_BLOCK_U64: u64 = 512;
const IO_BUFFER_BYTES: usize = 32 * 1024;
const SKIP_SCRATCH_BYTES: usize = 16 * 1024;
const DEFAULT_CHUNK_BYTES: usize = 64 * 1024;
const MAX_CHUNK_BYTES: usize = 1024 * 1024;

const DEFAULT_MAX_ENTRIES: u32 = 25_000;
const DEFAULT_MAX_TOTAL_BYTES: u64 = 1024 * MIB;
const DEFAULT_MAX_ENTRY_BYTES: u64 = 512 * MIB;
const DEFAULT_MAX_META_BYTES: u32 = 64 * 1024;
const MAX_ALLOWED_META_BYTES: u32 = 1024 * 1024;
const MAX_CONSECUTIVE_META_HEADERS: u32 = 64;
const MAX_SAFE_JS_INT: u64 = 9_007_199_254_740_991;
const MAX_SAFE_JS_INT_F64: f64 = 9_007_199_254_740_991.0;

#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct NativeTarOpenOptions {
    /// Archive container format: `"auto"` (default), `"tar"`, `"gzip"`, or `"bzip2"`.
    pub format: Option<String>,
    /// Maximum number of TAR entries (excluding PAX/GNU extended metadata headers).
    pub max_entries: Option<u32>,
    /// Maximum cumulative regular-file payload bytes across all entries.
    pub max_total_bytes: Option<f64>,
    /// Maximum single-entry payload bytes.
    pub max_entry_bytes: Option<f64>,
    /// Maximum total decompressed stream bytes (headers, metadata, payloads, padding, trailer).
    pub max_stream_bytes: Option<f64>,
    /// Maximum size in bytes of any single PAX/GNU extended metadata block.
    pub max_meta_bytes: Option<u32>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTarEntry {
    pub path: String,
    /// Normalized entry kind: `"file"`, `"directory"`, `"symlink"`, `"link"`, or `"other"`.
    pub kind: String,
    /// Raw single-character TAR typeflag (e.g. `"0"`, `"1"`, `"2"`, `"5"`).
    pub raw_type: String,
    pub mode: u32,
    pub size: i64,
    pub linkname: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestedFormat {
    Auto,
    Tar,
    Gzip,
    Bzip2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveFormat {
    Tar,
    Gzip,
    Bzip2,
}

#[derive(Debug, Clone, Copy)]
struct ResolvedLimits {
    format: RequestedFormat,
    max_entries: u32,
    max_total_bytes: u64,
    max_entry_bytes: u64,
    max_stream_bytes: u64,
    max_meta_bytes: u32,
}

#[derive(Debug)]
enum ArchiveError {
    InvalidArg(&'static str),
    UnsupportedFormat(&'static str),
    StreamTooLarge,
    TotalTooLarge,
    EntryTooLarge(String),
    TooManyEntries(u32),
    MetaTooLarge,
    CorruptStream(String),
    CorruptTar(String),
    Closed,
    Io(String),
}

impl ArchiveError {
    fn into_napi(self) -> Error {
        match self {
            Self::InvalidArg(msg) => Error::new(Status::InvalidArg, msg),
            Self::UnsupportedFormat(msg) => {
                Error::from_reason(format!("ARCHIVE_UNSUPPORTED_FORMAT: {msg}"))
            }
            Self::StreamTooLarge => Error::from_reason(
                "ARCHIVE_STREAM_TOO_LARGE: Archive exceeds maximum decompressed size limit.",
            ),
            Self::TotalTooLarge => Error::from_reason(
                "ARCHIVE_TOTAL_TOO_LARGE: Archive exceeds maximum total decompressed size limit.",
            ),
            Self::EntryTooLarge(path) => Error::from_reason(format!(
                "ARCHIVE_ENTRY_TOO_LARGE: Archive entry \"{path}\" exceeds maximum file size limit."
            )),
            Self::TooManyEntries(max) => Error::from_reason(format!(
                "ARCHIVE_TOO_MANY_ENTRIES: Archive exceeds maximum entry count ({max})."
            )),
            Self::MetaTooLarge => Error::from_reason(
                "ARCHIVE_META_TOO_LARGE: Archive metadata header exceeds safety limit.",
            ),
            Self::CorruptStream(reason) => {
                Error::from_reason(format!("ARCHIVE_CORRUPT_STREAM: {reason}"))
            }
            Self::CorruptTar(reason) => {
                Error::from_reason(format!("ARCHIVE_CORRUPT_TAR: {reason}"))
            }
            Self::Closed => Error::from_reason("ARCHIVE_CLOSED: Archive reader is closed."),
            Self::Io(reason) => Error::from_reason(format!("ARCHIVE_IO: {reason}")),
        }
    }
}

fn parse_non_negative_limit(
    value: Option<f64>,
    default: u64,
    err_msg: &'static str,
) -> std::result::Result<u64, ArchiveError> {
    let Some(v) = value else {
        return Ok(default);
    };
    if !v.is_finite() || v < 0.0 || v > MAX_SAFE_JS_INT_F64 || v.fract() != 0.0 {
        return Err(ArchiveError::InvalidArg(err_msg));
    }
    Ok(v as u64)
}

impl ResolvedLimits {
    fn from_options(
        options: Option<NativeTarOpenOptions>,
    ) -> std::result::Result<Self, ArchiveError> {
        let opts = options.unwrap_or_default();
        let format = match opts.format.as_deref() {
            None | Some("auto") => RequestedFormat::Auto,
            Some("tar") => RequestedFormat::Tar,
            Some("gzip") => RequestedFormat::Gzip,
            Some("bzip2") => RequestedFormat::Bzip2,
            Some(_) => return Err(ArchiveError::InvalidArg("Invalid archive format.")),
        };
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
        let default_stream_bytes = max_total_bytes
            .saturating_add(u64::from(max_entries).saturating_mul(1024))
            .saturating_add(MIB)
            .min(MAX_SAFE_JS_INT);
        let max_stream_bytes = parse_non_negative_limit(
            opts.max_stream_bytes,
            default_stream_bytes,
            "Invalid maxStreamBytes archive limit.",
        )?;
        let max_meta_bytes = opts
            .max_meta_bytes
            .unwrap_or(DEFAULT_MAX_META_BYTES)
            .min(MAX_ALLOWED_META_BYTES);

        Ok(Self {
            format,
            max_entries,
            max_total_bytes,
            max_entry_bytes,
            max_stream_bytes,
            max_meta_bytes,
        })
    }
}

fn format_io_error(err: &io::Error) -> String {
    err.to_string()
}

fn read_prefix<R: Read>(reader: &mut R) -> std::result::Result<Vec<u8>, ArchiveError> {
    let mut prefix = vec![0u8; TAR_BLOCK_BYTES];
    let mut filled = 0usize;
    while filled < TAR_BLOCK_BYTES {
        match reader.read(&mut prefix[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(ArchiveError::Io(format_io_error(&err))),
        }
    }
    prefix.truncate(filled);
    Ok(prefix)
}

fn is_gzip_magic(prefix: &[u8]) -> bool {
    prefix.len() >= 2 && prefix[0] == 0x1f && prefix[1] == 0x8b
}

fn is_bzip2_magic(prefix: &[u8]) -> bool {
    prefix.len() >= 3 && prefix[0] == b'B' && prefix[1] == b'Z' && prefix[2] == b'h'
}

fn is_all_zero_block(block: &[u8]) -> bool {
    block.iter().all(|&b| b == 0)
}

fn detect_format(
    requested: RequestedFormat,
    prefix: &[u8],
) -> std::result::Result<ArchiveFormat, ArchiveError> {
    match requested {
        RequestedFormat::Gzip => {
            if is_gzip_magic(prefix) {
                Ok(ArchiveFormat::Gzip)
            } else {
                Err(ArchiveError::UnsupportedFormat(
                    "Expected a gzip-compressed tar archive.",
                ))
            }
        }
        RequestedFormat::Bzip2 => {
            if is_bzip2_magic(prefix) {
                Ok(ArchiveFormat::Bzip2)
            } else {
                Err(ArchiveError::UnsupportedFormat(
                    "Expected a bzip2-compressed tar archive.",
                ))
            }
        }
        RequestedFormat::Tar => {
            if prefix.is_empty() {
                Err(ArchiveError::UnsupportedFormat(
                    "Unsupported or corrupted archive format.",
                ))
            } else {
                Ok(ArchiveFormat::Tar)
            }
        }
        RequestedFormat::Auto => {
            if is_gzip_magic(prefix) {
                return Ok(ArchiveFormat::Gzip);
            }
            if is_bzip2_magic(prefix) {
                return Ok(ArchiveFormat::Bzip2);
            }
            if prefix.len() >= TAR_BLOCK_BYTES {
                let block = &prefix[..TAR_BLOCK_BYTES];
                if &block[257..262] == b"ustar" {
                    return Ok(ArchiveFormat::Tar);
                }
                if !is_all_zero_block(block) && verify_tar_checksum(block).is_ok() {
                    return Ok(ArchiveFormat::Tar);
                }
            }
            Err(ArchiveError::UnsupportedFormat(
                "Unsupported or corrupted archive format.",
            ))
        }
    }
}

fn wrap_decoder<R: BufRead + Send + 'static>(
    format: ArchiveFormat,
    source: R,
) -> Box<dyn Read + Send> {
    match format {
        ArchiveFormat::Tar => Box::new(source),
        ArchiveFormat::Gzip => Box::new(MultiGzDecoder::new(source)),
        ArchiveFormat::Bzip2 => Box::new(MultiBzDecoder::new(source)),
    }
}

/// Strictly bounded stream reader that tracks total decompressed bytes and aborts
/// immediately on cancellation or byte-budget exhaustion without overshoot.
struct BoundedReader {
    inner: Box<dyn Read + Send>,
    compressed: bool,
    read_bytes: u64,
    max_bytes: u64,
    cancelled: Arc<AtomicBool>,
}

impl BoundedReader {
    fn new(
        inner: Box<dyn Read + Send>,
        compressed: bool,
        max_bytes: u64,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            compressed,
            read_bytes: 0,
            max_bytes,
            cancelled,
        }
    }

    fn read_raw(&mut self, buf: &mut [u8]) -> std::result::Result<usize, ArchiveError> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(ArchiveError::Closed);
        }
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(ArchiveError::Closed);
            }
            // Ask for at most one byte past max_bytes so exact-boundary streams succeed
            // while any overflow is caught immediately without decompressing an extra block.
            let allowed = if self.read_bytes >= self.max_bytes {
                1usize
            } else {
                let remaining_plus_one = self
                    .max_bytes
                    .saturating_sub(self.read_bytes)
                    .saturating_add(1);
                remaining_plus_one.min(buf.len() as u64) as usize
            };
            match self.inner.read(&mut buf[..allowed]) {
                Ok(0) => return Ok(0),
                Ok(n) => {
                    let next = self.read_bytes.saturating_add(n as u64);
                    if next > self.max_bytes {
                        return Err(ArchiveError::StreamTooLarge);
                    }
                    self.read_bytes = next;
                    return Ok(n);
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    let reason = format_io_error(&err);
                    return Err(if self.compressed {
                        ArchiveError::CorruptStream(reason)
                    } else {
                        ArchiveError::Io(reason)
                    });
                }
            }
        }
    }

    fn read_exact_or_eof(&mut self, buf: &mut [u8]) -> std::result::Result<bool, ArchiveError> {
        let mut filled = 0usize;
        while filled < buf.len() {
            let n = self.read_raw(&mut buf[filled..])?;
            if n == 0 {
                if filled == 0 {
                    return Ok(false);
                }
                return Err(ArchiveError::CorruptTar(
                    "Unexpected end of archive stream.".to_string(),
                ));
            }
            filled += n;
        }
        Ok(true)
    }

    fn read_exact_bytes(
        &mut self,
        buf: &mut [u8],
        eof_message: &str,
    ) -> std::result::Result<(), ArchiveError> {
        let mut filled = 0usize;
        while filled < buf.len() {
            let n = self.read_raw(&mut buf[filled..])?;
            if n == 0 {
                return Err(ArchiveError::CorruptTar(eof_message.to_string()));
            }
            filled += n;
        }
        Ok(())
    }

    fn skip_exact(&mut self, mut count: u64) -> std::result::Result<(), ArchiveError> {
        let mut scratch = [0u8; SKIP_SCRATCH_BYTES];
        while count > 0 {
            let want = (count.min(scratch.len() as u64)) as usize;
            let n = self.read_raw(&mut scratch[..want])?;
            if n == 0 {
                return Err(ArchiveError::CorruptTar(
                    "Unexpected end of archive stream.".to_string(),
                ));
            }
            count -= n as u64;
        }
        Ok(())
    }

    fn drain_to_eof(&mut self) -> std::result::Result<(), ArchiveError> {
        let mut scratch = [0u8; IO_BUFFER_BYTES];
        loop {
            let n = self.read_raw(&mut scratch)?;
            if n == 0 {
                return Ok(());
            }
            if !is_all_zero_block(&scratch[..n]) {
                return Err(ArchiveError::CorruptTar(
                    "Unexpected data after the end of the archive.".to_string(),
                ));
            }
        }
    }
}

fn read_tar_string(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

fn parse_tar_number(slice: &[u8], allow_empty: bool) -> std::result::Result<u64, ArchiveError> {
    if slice.is_empty() {
        return if allow_empty {
            Ok(0)
        } else {
            Err(ArchiveError::CorruptTar(
                "Invalid tar header checksum.".to_string(),
            ))
        };
    }
    let first = slice[0];
    // GNU base-256 binary encoding for numbers exceeding 11 octal digits.
    if (first & 0x80) != 0 {
        if (first & 0x40) != 0 {
            return Err(ArchiveError::CorruptTar(
                "Negative binary number in tar header.".to_string(),
            ));
        }
        let mut value = u64::from(first & 0x7f);
        for &byte in &slice[1..] {
            value = value
                .checked_mul(256)
                .and_then(|v| v.checked_add(u64::from(byte)))
                .ok_or_else(|| {
                    ArchiveError::CorruptTar(
                        "Archive entry size overflows safe integer range.".to_string(),
                    )
                })?;
            if value > MAX_SAFE_JS_INT {
                return Err(ArchiveError::CorruptTar(
                    "Archive entry size overflows safe integer range.".to_string(),
                ));
            }
        }
        return Ok(value);
    }

    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let trimmed = slice[..end].trim_ascii();
    if trimmed.is_empty() {
        return if allow_empty {
            Ok(0)
        } else {
            Err(ArchiveError::CorruptTar(
                "Invalid tar header checksum.".to_string(),
            ))
        };
    }
    let mut value: u64 = 0;
    for &byte in trimmed {
        if !(b'0'..=b'7').contains(&byte) {
            let raw = String::from_utf8_lossy(trimmed);
            return Err(ArchiveError::CorruptTar(format!(
                "Invalid octal value in tar header: \"{raw}\""
            )));
        }
        value = value
            .checked_mul(8)
            .and_then(|v| v.checked_add(u64::from(byte - b'0')))
            .ok_or_else(|| {
                ArchiveError::CorruptTar(
                    "Archive entry size overflows safe integer range.".to_string(),
                )
            })?;
        if value > MAX_SAFE_JS_INT {
            return Err(ArchiveError::CorruptTar(
                "Archive entry size overflows safe integer range.".to_string(),
            ));
        }
    }
    Ok(value)
}

fn verify_tar_checksum(header: &[u8]) -> std::result::Result<(), ArchiveError> {
    let expected = parse_tar_number(&header[148..156], false)? as i64;
    let mut unsigned_sum: i64 = 0;
    let mut signed_sum: i64 = 0;
    for (idx, &raw_byte) in header.iter().enumerate() {
        let byte = if (148..156).contains(&idx) {
            b' '
        } else {
            raw_byte
        };
        unsigned_sum += i64::from(byte);
        signed_sum += i64::from(byte as i8);
    }
    if expected != unsigned_sum && expected != signed_sum {
        return Err(ArchiveError::CorruptTar(
            "Invalid tar header checksum.".to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Default)]
struct PaxOverrides {
    path: Option<String>,
    linkpath: Option<String>,
    size: Option<u64>,
    comment: Option<String>,
}

impl PaxOverrides {
    fn merge(&mut self, other: Self) {
        if other.path.is_some() {
            self.path = other.path;
        }
        if other.linkpath.is_some() {
            self.linkpath = other.linkpath;
        }
        if other.size.is_some() {
            self.size = other.size;
        }
        if other.comment.is_some() {
            self.comment = other.comment;
        }
    }
}

fn parse_pax_records(payload: &[u8]) -> std::result::Result<PaxOverrides, ArchiveError> {
    let mut overrides = PaxOverrides::default();
    let mut offset = 0usize;
    while offset < payload.len() {
        let rest = &payload[offset..];
        if rest.iter().all(|&b| b == 0) {
            break;
        }
        let Some(rel_space) = rest.iter().position(|&b| b == b' ') else {
            return Err(ArchiveError::CorruptTar(
                "Malformed PAX extended header in tar archive.".to_string(),
            ));
        };
        if rel_space == 0 {
            return Err(ArchiveError::CorruptTar(
                "Malformed PAX extended header in tar archive.".to_string(),
            ));
        }
        let len_bytes = &rest[..rel_space];
        if !len_bytes.iter().all(u8::is_ascii_digit) {
            return Err(ArchiveError::CorruptTar(
                "Malformed PAX extended header in tar archive.".to_string(),
            ));
        }
        let record_len = std::str::from_utf8(len_bytes)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| {
                ArchiveError::CorruptTar(
                    "Malformed PAX extended header in tar archive.".to_string(),
                )
            })?;
        let prefix_len = rel_space + 1;
        let end = offset.checked_add(record_len).ok_or_else(|| {
            ArchiveError::CorruptTar("Malformed PAX extended header in tar archive.".to_string())
        })?;
        if record_len <= prefix_len || end > payload.len() {
            return Err(ArchiveError::CorruptTar(
                "Malformed PAX extended header in tar archive.".to_string(),
            ));
        }
        let body_start = offset + prefix_len;
        let body_end = if payload[end - 1] == b'\n' {
            end - 1
        } else {
            end
        };
        let body = &payload[body_start..body_end];
        if let Some(eq) = body.iter().position(|&b| b == b'=')
            && eq > 0
        {
            let key = &body[..eq];
            let val_bytes = &body[eq + 1..];
            if key == b"path" {
                overrides.path = Some(String::from_utf8_lossy(val_bytes).into_owned());
            } else if key == b"linkpath" {
                overrides.linkpath = Some(String::from_utf8_lossy(val_bytes).into_owned());
            } else if key == b"comment" {
                overrides.comment = Some(String::from_utf8_lossy(val_bytes).into_owned());
            } else if key == b"size" {
                if val_bytes.is_empty() || !val_bytes.iter().all(u8::is_ascii_digit) {
                    return Err(ArchiveError::CorruptTar(
                        "Invalid PAX entry size in tar archive.".to_string(),
                    ));
                }
                let parsed = std::str::from_utf8(val_bytes)
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|&v| v <= MAX_SAFE_JS_INT)
                    .ok_or_else(|| {
                        ArchiveError::CorruptTar(
                            "Invalid PAX entry size in tar archive.".to_string(),
                        )
                    })?;
                overrides.size = Some(parsed);
            }
        }
        offset = end;
    }
    Ok(overrides)
}

fn tar_padding(size: u64) -> u64 {
    let rem = size % TAR_BLOCK_U64;
    if rem == 0 { 0 } else { TAR_BLOCK_U64 - rem }
}

struct TarStreamState {
    reader: BoundedReader,
    limits: ResolvedLimits,
    entry_count: u32,
    total_file_bytes: u64,
    entry_remaining: u64,
    entry_padding: u64,
    eof: bool,
    pax_comment: Option<String>,
}

impl TarStreamState {
    fn from_file(
        path: &str,
        limits: ResolvedLimits,
        cancelled: Arc<AtomicBool>,
    ) -> std::result::Result<Self, ArchiveError> {
        let mut file =
            File::open(Path::new(path)).map_err(|err| ArchiveError::Io(format_io_error(&err)))?;
        let prefix = read_prefix(&mut file)?;
        let format = detect_format(limits.format, &prefix)?;
        let chained = Cursor::new(prefix).chain(file);
        let buffered = BufReader::with_capacity(IO_BUFFER_BYTES, chained);
        let decoded = wrap_decoder(format, buffered);
        let compressed = !matches!(format, ArchiveFormat::Tar);
        Ok(Self {
            reader: BoundedReader::new(decoded, compressed, limits.max_stream_bytes, cancelled),
            limits,
            entry_count: 0,
            total_file_bytes: 0,
            entry_remaining: 0,
            entry_padding: 0,
            eof: false,
            pax_comment: None,
        })
    }

    fn from_buffer(
        bytes: Vec<u8>,
        limits: ResolvedLimits,
        cancelled: Arc<AtomicBool>,
    ) -> std::result::Result<Self, ArchiveError> {
        let prefix_len = bytes.len().min(TAR_BLOCK_BYTES);
        let format = detect_format(limits.format, &bytes[..prefix_len])?;
        let cursor = Cursor::new(bytes);
        let decoded = wrap_decoder(format, cursor);
        let compressed = !matches!(format, ArchiveFormat::Tar);
        Ok(Self {
            reader: BoundedReader::new(decoded, compressed, limits.max_stream_bytes, cancelled),
            limits,
            entry_count: 0,
            total_file_bytes: 0,
            entry_remaining: 0,
            entry_padding: 0,
            eof: false,
            pax_comment: None,
        })
    }

    fn finish_current_entry(&mut self) -> std::result::Result<(), ArchiveError> {
        if self.entry_remaining > 0 {
            let rem = self.entry_remaining;
            self.entry_remaining = 0;
            self.reader.skip_exact(rem)?;
        }
        if self.entry_padding > 0 {
            let pad = self.entry_padding;
            self.entry_padding = 0;
            self.reader.skip_exact(pad)?;
        }
        Ok(())
    }

    fn next_entry(&mut self) -> std::result::Result<Option<NativeTarEntry>, ArchiveError> {
        if self.eof {
            return Ok(None);
        }
        self.finish_current_entry()?;

        let mut gnu_long_name: Option<String> = None;
        let mut gnu_long_link: Option<String> = None;
        let mut pax_next: Option<PaxOverrides> = None;
        let mut consecutive_meta: u32 = 0;
        let mut header = [0u8; TAR_BLOCK_BYTES];

        loop {
            let got_header = self.reader.read_exact_or_eof(&mut header)?;
            if !got_header || is_all_zero_block(&header) {
                if gnu_long_name.is_some() || gnu_long_link.is_some() || pax_next.is_some() {
                    return Err(ArchiveError::CorruptTar(
                        "Unexpected end of archive after extended header.".to_string(),
                    ));
                }
                if got_header {
                    // Drain trailing zero blocks and verify compressed stream trailers within
                    // the bounded stream budget.
                    self.reader.drain_to_eof()?;
                }
                self.eof = true;
                return Ok(None);
            }

            verify_tar_checksum(&header)?;

            let type_byte = header[156];
            let type_char = if type_byte == 0 {
                '0'
            } else {
                type_byte as char
            };
            let header_size = parse_tar_number(&header[124..136], true)?;
            let header_padding = tar_padding(header_size);

            if matches!(type_char, 'L' | 'K' | 'x' | 'g') {
                consecutive_meta += 1;
                if consecutive_meta > MAX_CONSECUTIVE_META_HEADERS {
                    return Err(ArchiveError::MetaTooLarge);
                }
                if header_size > u64::from(self.limits.max_meta_bytes) {
                    return Err(ArchiveError::MetaTooLarge);
                }
                let mut meta_buf = vec![0u8; header_size as usize];
                self.reader
                    .read_exact_bytes(&mut meta_buf, "Unexpected end of archive metadata entry.")?;
                if header_padding > 0 {
                    self.reader.skip_exact(header_padding)?;
                }
                match type_char {
                    'L' => {
                        let s = String::from_utf8_lossy(&meta_buf);
                        gnu_long_name = Some(s.trim_end_matches('\0').to_string());
                    }
                    'K' => {
                        let s = String::from_utf8_lossy(&meta_buf);
                        gnu_long_link = Some(s.trim_end_matches('\0').to_string());
                    }
                    'x' => {
                        let parsed = parse_pax_records(&meta_buf)?;
                        match &mut pax_next {
                            Some(existing) => existing.merge(parsed),
                            None => pax_next = Some(parsed),
                        }
                    }
                    'g' => {
                        let parsed = parse_pax_records(&meta_buf)?;
                        // Only the first global header identifies a GitHub
                        // archive. A later header cannot change its commit.
                        if self.reader.read_bytes == TAR_BLOCK_U64 + header_size + header_padding
                            && let Some(comment) = parsed.comment
                        {
                            self.pax_comment = Some(comment);
                        }
                    }
                    _ => unreachable!(),
                }
                continue;
            }

            let base_name = read_tar_string(&header[0..100]);
            // Only POSIX ustar headers (`ustar\0`) carry the 155-byte path prefix at 345..500;
            // GNU tar headers (`ustar `) repurpose those bytes for timestamps/sparse metadata.
            let prefix = if &header[257..263] == b"ustar\0" {
                read_tar_string(&header[345..500])
            } else {
                String::new()
            };
            let default_path = if prefix.is_empty() {
                base_name
            } else {
                format!("{prefix}/{base_name}")
            };

            let pax_path = pax_next.as_mut().and_then(|p| p.path.take());
            let pax_link = pax_next.as_mut().and_then(|p| p.linkpath.take());
            let pax_size = pax_next.as_mut().and_then(|p| p.size.take());

            let raw_path = pax_path.or(gnu_long_name).unwrap_or(default_path);
            let raw_link = pax_link
                .or(gnu_long_link)
                .unwrap_or_else(|| read_tar_string(&header[157..257]));
            let size = pax_size.unwrap_or(header_size);
            let mode = parse_tar_number(&header[100..108], true)? as u32;

            self.entry_count = self.entry_count.saturating_add(1);
            if self.entry_count > self.limits.max_entries {
                return Err(ArchiveError::TooManyEntries(self.limits.max_entries));
            }

            let kind =
                if type_char == '5' || (type_char == '0' && raw_path.ends_with('/') && size == 0) {
                    "directory"
                } else if type_char == '0' {
                    "file"
                } else if type_char == '2' {
                    "symlink"
                } else if type_char == '1' {
                    "link"
                } else {
                    "other"
                };

            if size > self.limits.max_entry_bytes {
                return Err(ArchiveError::EntryTooLarge(raw_path));
            }
            if kind == "file" {
                self.total_file_bytes = self
                    .total_file_bytes
                    .checked_add(size)
                    .ok_or(ArchiveError::TotalTooLarge)?;
                if self.total_file_bytes > self.limits.max_total_bytes {
                    return Err(ArchiveError::TotalTooLarge);
                }
            }

            self.entry_remaining = size;
            self.entry_padding = tar_padding(size);

            let linkname = if kind == "symlink" || kind == "link" {
                Some(raw_link)
            } else {
                None
            };

            return Ok(Some(NativeTarEntry {
                path: raw_path,
                kind: kind.to_string(),
                raw_type: type_char.to_string(),
                mode,
                size: size as i64,
                linkname,
            }));
        }
    }

    fn read_chunk(
        &mut self,
        max_bytes: usize,
    ) -> std::result::Result<Option<Vec<u8>>, ArchiveError> {
        if self.entry_remaining == 0 {
            if self.entry_padding > 0 {
                let pad = self.entry_padding;
                self.entry_padding = 0;
                self.reader.skip_exact(pad)?;
            }
            return Ok(None);
        }

        let want = max_bytes.clamp(1, MAX_CHUNK_BYTES);
        let to_read = (self.entry_remaining.min(want as u64)) as usize;
        let mut buf = vec![0u8; to_read];
        self.reader
            .read_exact_bytes(&mut buf, "Unexpected end of archive entry.")?;
        self.entry_remaining -= to_read as u64;

        if self.entry_remaining == 0 && self.entry_padding > 0 {
            let pad = self.entry_padding;
            self.entry_padding = 0;
            self.reader.skip_exact(pad)?;
        }

        Ok(Some(buf))
    }
}

struct ReaderShared {
    state: AsyncMutex<Option<TarStreamState>>,
    cancelled: Arc<AtomicBool>,
    eof: AtomicBool,
    closed: AtomicBool,
    pax_comment: StdMutex<Option<String>>,
}

impl ReaderShared {
    fn new(state: TarStreamState, cancelled: Arc<AtomicBool>) -> Self {
        Self {
            state: AsyncMutex::new(Some(state)),
            cancelled,
            eof: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            pax_comment: StdMutex::new(None),
        }
    }

    fn store_pax_comment(&self, comment: Option<String>) {
        if let Some(comment) = comment {
            let mut guard = self
                .pax_comment
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *guard = Some(comment);
        }
    }

    fn pax_comment(&self) -> Option<String> {
        self.pax_comment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.closed.store(true, Ordering::Release);
    }

    async fn next_entry(&self) -> Result<Option<NativeTarEntry>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ArchiveError::Closed.into_napi());
        }
        if self.eof.load(Ordering::Acquire) {
            return Ok(None);
        }

        let mut guard = self.state.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(ArchiveError::Closed.into_napi());
        }
        if self.eof.load(Ordering::Acquire) {
            return Ok(None);
        }
        let Some(mut state) = guard.take() else {
            return Err(ArchiveError::Closed.into_napi());
        };

        let outcome = tokio::task::spawn_blocking(move || {
            let result = state.next_entry();
            let comment = state.pax_comment.take();
            match result {
                Ok(Some(entry)) => (Some(state), comment, Ok(Some(entry))),
                Ok(None) => {
                    // Release file descriptors and decompressor buffers on the blocking thread.
                    drop(state);
                    (None, comment, Ok(None))
                }
                Err(err) => {
                    drop(state);
                    (None, comment, Err(err))
                }
            }
        })
        .await;

        match outcome {
            Ok((next_state, comment, Ok(Some(entry)))) => {
                self.store_pax_comment(comment);
                *guard = next_state;
                Ok(Some(entry))
            }
            Ok((_, comment, Ok(None))) => {
                self.store_pax_comment(comment);
                self.eof.store(true, Ordering::Release);
                Ok(None)
            }
            Ok((_, comment, Err(err))) => {
                self.store_pax_comment(comment);
                self.closed.store(true, Ordering::Release);
                Err(err.into_napi())
            }
            Err(_) => {
                self.closed.store(true, Ordering::Release);
                Err(Error::from_reason(
                    "ARCHIVE_IO: Archive reader background task failed.",
                ))
            }
        }
    }

    async fn read_chunk(&self, max_bytes: Option<u32>) -> Result<Option<Buffer>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ArchiveError::Closed.into_napi());
        }
        if self.eof.load(Ordering::Acquire) {
            return Ok(None);
        }

        let want = max_bytes.map_or(DEFAULT_CHUNK_BYTES, |n| {
            (n as usize).clamp(1, MAX_CHUNK_BYTES)
        });
        let mut guard = self.state.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(ArchiveError::Closed.into_napi());
        }
        if self.eof.load(Ordering::Acquire) {
            return Ok(None);
        }
        let Some(mut state) = guard.take() else {
            return Err(ArchiveError::Closed.into_napi());
        };

        let outcome = tokio::task::spawn_blocking(move || {
            let result = state.read_chunk(want);
            match result {
                Ok(chunk) => (Some(state), Ok(chunk)),
                Err(err) => {
                    drop(state);
                    (None, Err(err))
                }
            }
        })
        .await;

        match outcome {
            Ok((next_state, Ok(chunk))) => {
                *guard = next_state;
                Ok(chunk.map(Buffer::from))
            }
            Ok((_, Err(err))) => {
                self.closed.store(true, Ordering::Release);
                Err(err.into_napi())
            }
            Err(_) => {
                self.closed.store(true, Ordering::Release);
                Err(Error::from_reason(
                    "ARCHIVE_IO: Archive reader background task failed.",
                ))
            }
        }
    }

    async fn close(&self) -> Result<()> {
        self.cancel();
        let mut guard = self.state.lock().await;
        if let Some(state) = guard.take() {
            tokio::task::spawn_blocking(move || drop(state))
                .await
                .map_err(|_| Error::from_reason("ARCHIVE_IO: TAR reader close failed."))?;
        }
        Ok(())
    }
}

#[napi]
pub struct NativeTarReader {
    inner: Arc<ReaderShared>,
}

impl Drop for NativeTarReader {
    fn drop(&mut self) {
        self.inner.cancel();
    }
}

#[napi]
impl NativeTarReader {
    #[napi]
    pub fn next_entry<'env>(
        &self,
        env: &'env Env,
    ) -> Result<PromiseRaw<'env, Option<NativeTarEntry>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.next_entry().await })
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
    pub fn pax_comment(&self) -> Option<String> {
        self.inner.pax_comment()
    }

    #[napi]
    pub fn close<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.close().await })
    }
}

#[napi]
pub fn open_tar_file<'env>(
    env: &'env Env,
    path: String,
    options: Option<NativeTarOpenOptions>,
) -> Result<PromiseRaw<'env, NativeTarReader>> {
    env.spawn_future(async move {
        let limits = ResolvedLimits::from_options(options).map_err(ArchiveError::into_napi)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancelled);
        let state = tokio::task::spawn_blocking(move || {
            TarStreamState::from_file(&path, limits, cancel_clone)
        })
        .await
        .map_err(|_| Error::from_reason("ARCHIVE_IO: Archive open task failed."))?
        .map_err(ArchiveError::into_napi)?;
        Ok(NativeTarReader {
            inner: Arc::new(ReaderShared::new(state, cancelled)),
        })
    })
}

#[napi]
pub fn open_tar_buffer<'env>(
    env: &'env Env,
    data: Buffer,
    options: Option<NativeTarOpenOptions>,
) -> Result<PromiseRaw<'env, NativeTarReader>> {
    let bytes = data.as_ref().to_vec();
    env.spawn_future(async move {
        let limits = ResolvedLimits::from_options(options).map_err(ArchiveError::into_napi)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancelled);
        let state = tokio::task::spawn_blocking(move || {
            TarStreamState::from_buffer(bytes, limits, cancel_clone)
        })
        .await
        .map_err(|_| Error::from_reason("ARCHIVE_IO: Archive open task failed."))?
        .map_err(ArchiveError::into_napi)?;
        Ok(NativeTarReader {
            inner: Arc::new(ReaderShared::new(state, cancelled)),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use bzip2::Compression as BzCompression;
    use bzip2::write::BzEncoder;
    use flate2::Compression as GzCompression;
    use flate2::write::GzEncoder;

    fn make_header(
        name: &str,
        typeflag: u8,
        size: u64,
        mode: u32,
        linkname: &str,
        prefix: &str,
    ) -> [u8; 512] {
        let mut h = [0u8; 512];
        let nb = name.as_bytes();
        let nlen = nb.len().min(100);
        h[..nlen].copy_from_slice(&nb[..nlen]);
        let mode_s = format!("{mode:07o}\0");
        h[100..108].copy_from_slice(mode_s.as_bytes());
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        let size_s = format!("{size:011o}\0");
        h[124..136].copy_from_slice(size_s.as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[148..156].fill(b' ');
        h[156] = typeflag;
        let lb = linkname.as_bytes();
        let llen = lb.len().min(100);
        h[157..157 + llen].copy_from_slice(&lb[..llen]);
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let pb = prefix.as_bytes();
        let plen = pb.len().min(155);
        h[345..345 + plen].copy_from_slice(&pb[..plen]);
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        let sum_s = format!("{sum:06o}\0 ");
        h[148..156].copy_from_slice(sum_s.as_bytes());
        h
    }

    fn append_padded(out: &mut Vec<u8>, data: &[u8]) {
        out.extend_from_slice(data);
        let pad = tar_padding(data.len() as u64) as usize;
        out.extend(std::iter::repeat_n(0u8, pad));
    }

    fn pax_record(key: &str, value: &str) -> Vec<u8> {
        let body = format!(" {key}={value}\n");
        let mut len = body.len() + 1;
        loop {
            let full = format!("{len}{body}");
            if full.len() == len {
                return full.into_bytes();
            }
            len = full.len();
        }
    }

    fn gzip_bytes(data: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), GzCompression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn bzip2_bytes(data: &[u8]) -> Vec<u8> {
        let mut enc = BzEncoder::new(Vec::new(), BzCompression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn read_all_entries(
        state: &mut TarStreamState,
        chunk_size: usize,
    ) -> std::result::Result<Vec<(NativeTarEntry, Vec<u8>)>, ArchiveError> {
        let mut out = Vec::new();
        while let Some(entry) = state.next_entry()? {
            let mut data = Vec::new();
            while let Some(chunk) = state.read_chunk(chunk_size)? {
                data.extend_from_slice(&chunk);
            }
            out.push((entry, data));
        }
        Ok(out)
    }

    #[test]
    fn parses_tar_gzip_and_bzip2_with_pax_gnu_ustar_and_chunked_reads() {
        let commit = "2c5958ecac7cee2b583967a2c4981d0f4a75c579";
        let long_path = format!("repo-main/{}file.txt", "deep-segment/".repeat(12));
        let long_link = format!("../{}target.bin", "link-segment/".repeat(10));
        let pax_path = format!("repo-main/{}pax.bin", "pax-dir/".repeat(12));
        let payload = vec![0x5a_u8; 2500];

        let mut tar = Vec::new();
        // Global PAX comment (GitHub style).
        let g_rec = pax_record("comment", commit);
        tar.extend_from_slice(&make_header(
            "pax_global_header",
            b'g',
            g_rec.len() as u64,
            0o644,
            "",
            "",
        ));
        append_padded(&mut tar, &g_rec);

        // USTAR prefix + name entry.
        tar.extend_from_slice(&make_header("tool.sh", b'0', 5, 0o755, "", "repo-main/bin"));
        append_padded(&mut tar, b"hello");

        // GNU LongName + LongLink symlink entry.
        let mut long_name_bytes = long_path.as_bytes().to_vec();
        long_name_bytes.push(0);
        tar.extend_from_slice(&make_header(
            "././@LongLink",
            b'L',
            long_name_bytes.len() as u64,
            0o644,
            "",
            "",
        ));
        append_padded(&mut tar, &long_name_bytes);
        let mut long_link_bytes = long_link.as_bytes().to_vec();
        long_link_bytes.push(0);
        tar.extend_from_slice(&make_header(
            "././@LongLink",
            b'K',
            long_link_bytes.len() as u64,
            0o644,
            "",
            "",
        ));
        append_padded(&mut tar, &long_link_bytes);
        tar.extend_from_slice(&make_header("truncated", b'2', 0, 0o777, "short", ""));

        // PAX extended header with path and size.
        let mut x_rec = pax_record("path", &pax_path);
        x_rec.extend_from_slice(&pax_record("size", &payload.len().to_string()));
        tar.extend_from_slice(&make_header(
            "PaxHeader",
            b'x',
            x_rec.len() as u64,
            0o644,
            "",
            "",
        ));
        append_padded(&mut tar, &x_rec);
        tar.extend_from_slice(&make_header("short", b'0', 0, 0o644, "", ""));
        append_padded(&mut tar, &payload);

        // Hardlink entry.
        tar.extend_from_slice(&make_header(
            "repo-main/hard",
            b'1',
            0,
            0o644,
            "repo-main/bin/tool.sh",
            "",
        ));

        tar.extend_from_slice(&[0u8; 1024]);

        for bytes in [tar.clone(), gzip_bytes(&tar), bzip2_bytes(&tar)] {
            let limits = ResolvedLimits::from_options(None).unwrap();
            let mut state =
                TarStreamState::from_buffer(bytes, limits, Arc::new(AtomicBool::new(false)))
                    .unwrap();
            let entries = read_all_entries(&mut state, 137).unwrap();
            assert_eq!(state.pax_comment.as_deref(), Some(commit));
            assert_eq!(entries.len(), 4);
            assert_eq!(entries[0].0.path, "repo-main/bin/tool.sh");
            assert_eq!(entries[0].0.kind, "file");
            assert_eq!(entries[0].0.mode, 0o755);
            assert_eq!(entries[0].1, b"hello");

            assert_eq!(entries[1].0.path, long_path);
            assert_eq!(entries[1].0.kind, "symlink");
            assert_eq!(entries[1].0.linkname.as_deref(), Some(long_link.as_str()));

            assert_eq!(entries[2].0.path, pax_path);
            assert_eq!(entries[2].0.kind, "file");
            assert_eq!(entries[2].1, payload);

            assert_eq!(entries[3].0.path, "repo-main/hard");
            assert_eq!(entries[3].0.kind, "link");
            assert_eq!(
                entries[3].0.linkname.as_deref(),
                Some("repo-main/bin/tool.sh")
            );
        }
    }

    #[test]
    fn enforces_stream_entry_total_and_meta_limits() {
        let mut tar = Vec::new();
        let data = vec![b'A'; 4096];
        tar.extend_from_slice(&make_header(
            "a.bin",
            b'0',
            data.len() as u64,
            0o644,
            "",
            "",
        ));
        append_padded(&mut tar, &data);
        tar.extend_from_slice(&[0u8; 1024]);

        // Stream byte limit stops gzip/bz2 decompression early.
        for compressed in [gzip_bytes(&tar), bzip2_bytes(&tar)] {
            let limits = ResolvedLimits::from_options(Some(NativeTarOpenOptions {
                format: Some("auto".to_string()),
                max_stream_bytes: Some(2048.0),
                ..Default::default()
            }))
            .unwrap();
            let mut state =
                TarStreamState::from_buffer(compressed, limits, Arc::new(AtomicBool::new(false)))
                    .unwrap();
            let err = read_all_entries(&mut state, 512).unwrap_err();
            assert!(matches!(err, ArchiveError::StreamTooLarge));
        }

        // Entry size limit rejects on header before reading payload.
        let limits = ResolvedLimits::from_options(Some(NativeTarOpenOptions {
            max_entry_bytes: Some(1024.0),
            ..Default::default()
        }))
        .unwrap();
        let mut state =
            TarStreamState::from_buffer(tar.clone(), limits, Arc::new(AtomicBool::new(false)))
                .unwrap();
        let err = state.next_entry().unwrap_err();
        assert!(matches!(err, ArchiveError::EntryTooLarge(_)));

        // Entry count limit rejects.
        let limits = ResolvedLimits::from_options(Some(NativeTarOpenOptions {
            max_entries: Some(0),
            ..Default::default()
        }))
        .unwrap();
        let mut state =
            TarStreamState::from_buffer(tar, limits, Arc::new(AtomicBool::new(false))).unwrap();
        let err = state.next_entry().unwrap_err();
        assert!(matches!(err, ArchiveError::TooManyEntries(0)));
    }

    #[test]
    fn rejects_corrupt_streams_checksums_truncation_and_bad_pax() {
        // Corrupt bzip2 stream.
        let mut tar = Vec::new();
        tar.extend_from_slice(&make_header("a.txt", b'0', 3, 0o644, "", ""));
        append_padded(&mut tar, b"abc");
        tar.extend_from_slice(&[0u8; 1024]);

        let mut bad_bz2 = bzip2_bytes(&tar);
        let mid = bad_bz2.len() / 2;
        bad_bz2[mid] ^= 0xff;
        let limits = ResolvedLimits::from_options(None).unwrap();
        let mut state =
            TarStreamState::from_buffer(bad_bz2, limits, Arc::new(AtomicBool::new(false))).unwrap();
        let err = read_all_entries(&mut state, 1024).unwrap_err();
        assert!(matches!(err, ArchiveError::CorruptStream(_)));

        // Truncated gzip stream (missing trailer).
        let mut trunc_gz = gzip_bytes(&tar);
        trunc_gz.truncate(trunc_gz.len() - 4);
        let mut state =
            TarStreamState::from_buffer(trunc_gz, limits, Arc::new(AtomicBool::new(false)))
                .unwrap();
        let err = read_all_entries(&mut state, 1024).unwrap_err();
        assert!(matches!(err, ArchiveError::CorruptStream(_)));

        // Bad tar header checksum inside valid gzip.
        let mut bad_tar = tar.clone();
        bad_tar[0] ^= 0x01;
        let mut state = TarStreamState::from_buffer(
            gzip_bytes(&bad_tar),
            limits,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let err = state.next_entry().unwrap_err();
        assert!(matches!(err, ArchiveError::CorruptTar(_)));

        // Truncated entry payload.
        let mut trunc_tar = Vec::new();
        trunc_tar.extend_from_slice(&make_header("a.txt", b'0', 100, 0o644, "", ""));
        trunc_tar.extend_from_slice(b"short");
        let mut state = TarStreamState::from_buffer(
            gzip_bytes(&trunc_tar),
            limits,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(state.next_entry().unwrap().is_some());
        let err = state.read_chunk(1024).unwrap_err();
        assert!(matches!(err, ArchiveError::CorruptTar(_)));

        // Malformed PAX extended header.
        let mut bad_pax = Vec::new();
        let broken = b"999 path=oops\n";
        bad_pax.extend_from_slice(&make_header(
            "PaxHeader",
            b'x',
            broken.len() as u64,
            0o644,
            "",
            "",
        ));
        append_padded(&mut bad_pax, broken);
        bad_pax.extend_from_slice(&make_header("a.txt", b'0', 0, 0o644, "", ""));
        bad_pax.extend_from_slice(&[0u8; 1024]);
        let mut state = TarStreamState::from_buffer(
            gzip_bytes(&bad_pax),
            limits,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let err = state.next_entry().unwrap_err();
        assert!(matches!(err, ArchiveError::CorruptTar(_)));
    }
}
