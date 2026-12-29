//! Bounded, async ZIP32 archive writer using `flate2` (raw DEFLATE) and `crc32fast`.
//!
//! Produces portable ZIP32 archives with UTF-8 entry names (`0x0800`), valid MS-DOS timestamps,
//! UNIX + DOS external file attributes, and exact local/central header metadata. Compression and
//! CRC-32 hashing run on Tokio's blocking pool so the Node.js event loop never blocks.

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{self, Write};

use crc32fast::Hasher;
use flate2::Compression;
use flate2::write::DeflateEncoder;
use napi::Status;
use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;

const MIB: u64 = 1024 * 1024;
const MAX_SAFE_JS_INT_F64: f64 = 9_007_199_254_740_991.0;

// Keep every ZIP32 field strictly below the ZIP64 sentinel values (0xffff / 0xffff_ffff).
const ZIP32_MAX_ENTRIES: u32 = 0xfffe;
const ZIP32_MAX_U32: u64 = 0xffff_fffe;
const MAX_ENTRY_NAME_BYTES: usize = 0xffff;

const DEFAULT_MAX_ENTRIES: u32 = 25_000;
const DEFAULT_MAX_TOTAL_BYTES: u64 = 512 * MIB;
const DEFAULT_MAX_OUTPUT_BYTES: u64 = 512 * MIB;
const DEFAULT_DEFLATE_LEVEL: u32 = 6;
const MAX_DEFLATE_LEVEL: u32 = 9;

const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;
const ZIP_CD_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;

const ZIP_VERSION_NEEDED: u16 = 20;
const ZIP_VERSION_MADE_BY_UNIX: u16 = (3 << 8) | 20;
const ZIP_FLAG_UTF8: u16 = 0x0800;
const ZIP_METHOD_STORE: u16 = 0;
const ZIP_METHOD_DEFLATE: u16 = 8;

const ZIP_LOCAL_FIXED_BYTES: u64 = 30;
const ZIP_CD_FIXED_BYTES: u64 = 46;
const ZIP_EOCD_BYTES: u64 = 22;

const ZIP_TYPE_MASK: u32 = 0o170_000;
const ZIP_MODE_FILE: u32 = 0o100_000;
const ZIP_MODE_DIR: u32 = 0o040_000;
const ZIP_MODE_SYMLINK: u32 = 0o120_000;
const DEFAULT_FILE_MODE: u32 = 0o100_644;
const DEFAULT_DIR_MODE: u32 = 0o040_755;
const ZIP_DOS_DIR_ATTR: u32 = 0x10;

// 1980-01-01T00:00:00Z .. 2107-12-31T23:59:58Z
const DOS_MIN_UNIX_SECS: i64 = 315_532_800;
const DOS_MAX_UNIX_SECS: i64 = 4_354_819_198;
const DEFAULT_DOS_TIME: u16 = 0x0000;
const DEFAULT_DOS_DATE: u16 = 0x0021;

#[napi(object)]
pub struct NativeZipWriteEntry {
    /// Entry path inside the archive (UTF-8, no NUL bytes, at most 65,535 UTF-8 bytes).
    pub path: String,
    /// Uncompressed entry bytes (must be empty for directories).
    pub data: Buffer,
    /// A symlink stores its target verbatim as entry data and is never followed.
    pub kind: Option<String>,
    /// Optional compression override: `"deflate"` or `"store"`.
    pub compression: Option<String>,
    /// Optional Unix mode bits (e.g. `0o644` or `0o100644`); `0` uses the default mode.
    pub mode: Option<u32>,
    /// Optional modification time in milliseconds since Unix epoch.
    pub mtime_ms: Option<f64>,
}

#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct NativeZipWriteOptions {
    /// Default compression for entries without an explicit override: `"deflate"` (default) or `"store"`.
    pub compression: Option<String>,
    /// DEFLATE compression level `0..=9` (default `6`).
    pub level: Option<u32>,
    /// Maximum number of entries (default 25,000, hard ZIP32 cap 65,534).
    pub max_entries: Option<u32>,
    /// Maximum cumulative uncompressed bytes across entries (default 512 MiB, hard ZIP32 cap 4 GiB - 2).
    pub max_total_bytes: Option<f64>,
    /// Maximum encoded archive size in bytes (default 512 MiB, hard ZIP32 cap 4 GiB - 2).
    pub max_output_bytes: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteKind {
    File,
    Directory,
    Symlink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteCompression {
    Store,
    Deflate,
}

#[derive(Debug, Clone, Copy)]
struct ResolvedWriteOptions {
    compression: WriteCompression,
    level: u32,
    max_entries: u32,
    max_total_bytes: u64,
    max_output_bytes: u64,
}

struct PreparedEntry {
    path: String,
    data: Buffer,
    kind: WriteKind,
    compression: WriteCompression,
    external_attrs: u32,
    dos_time: u16,
    dos_date: u16,
}

#[derive(Debug)]
enum ZipWriteError {
    InvalidArg(&'static str),
    TooManyEntries(u32),
    TooLarge(&'static str),
    Io(String),
}

impl ZipWriteError {
    fn into_napi(self) -> Error {
        match self {
            Self::InvalidArg(msg) => {
                Error::new(Status::InvalidArg, format!("ZIP_WRITE_INVALID_ARG: {msg}"))
            }
            Self::TooManyEntries(max) => Error::from_reason(format!(
                "ZIP_WRITE_TOO_MANY_ENTRIES: Archive exceeds maximum entry count ({max})."
            )),
            Self::TooLarge(msg) => Error::from_reason(format!("ZIP_WRITE_TOO_LARGE: {msg}")),
            Self::Io(msg) => Error::from_reason(format!("ZIP_WRITE_IO: {msg}")),
        }
    }
}

fn parse_compression(
    value: Option<&str>,
    default: WriteCompression,
) -> std::result::Result<WriteCompression, ZipWriteError> {
    match value {
        None => Ok(default),
        Some("deflate") => Ok(WriteCompression::Deflate),
        Some("store") => Ok(WriteCompression::Store),
        Some(_) => Err(ZipWriteError::InvalidArg(
            "Invalid ZIP compression method; expected \"deflate\" or \"store\".",
        )),
    }
}

fn parse_byte_limit(
    value: Option<f64>,
    default: u64,
    err_msg: &'static str,
) -> std::result::Result<u64, ZipWriteError> {
    let Some(v) = value else {
        return Ok(default);
    };
    if !v.is_finite() || v < 0.0 || v > MAX_SAFE_JS_INT_F64 || v.fract() != 0.0 {
        return Err(ZipWriteError::InvalidArg(err_msg));
    }
    Ok((v as u64).min(ZIP32_MAX_U32))
}

impl ResolvedWriteOptions {
    fn from_options(
        options: Option<NativeZipWriteOptions>,
    ) -> std::result::Result<Self, ZipWriteError> {
        let opts = options.unwrap_or_default();
        let compression =
            parse_compression(opts.compression.as_deref(), WriteCompression::Deflate)?;
        let level = opts.level.unwrap_or(DEFAULT_DEFLATE_LEVEL);
        if level > MAX_DEFLATE_LEVEL {
            return Err(ZipWriteError::InvalidArg(
                "Invalid ZIP compression level; expected integer in 0..=9.",
            ));
        }
        let max_entries = opts
            .max_entries
            .unwrap_or(DEFAULT_MAX_ENTRIES)
            .min(ZIP32_MAX_ENTRIES);
        let max_total_bytes = parse_byte_limit(
            opts.max_total_bytes,
            DEFAULT_MAX_TOTAL_BYTES,
            "Invalid maxTotalBytes archive write limit.",
        )?;
        let max_output_bytes = parse_byte_limit(
            opts.max_output_bytes,
            DEFAULT_MAX_OUTPUT_BYTES,
            "Invalid maxOutputBytes archive write limit.",
        )?;
        Ok(Self {
            compression,
            level,
            max_entries,
            max_total_bytes,
            max_output_bytes,
        })
    }
}

fn parse_kind(
    raw_kind: Option<&str>,
    path: &str,
    data_len: usize,
) -> std::result::Result<WriteKind, ZipWriteError> {
    match raw_kind {
        Some("file") => {
            if path.ends_with('/') {
                return Err(ZipWriteError::InvalidArg(
                    "ZIP file entry path cannot end with '/'.",
                ));
            }
            Ok(WriteKind::File)
        }
        Some("directory") => {
            if data_len != 0 {
                return Err(ZipWriteError::InvalidArg(
                    "ZIP directory entry cannot carry non-empty data.",
                ));
            }
            Ok(WriteKind::Directory)
        }
        Some("symlink") => {
            if path.ends_with('/') || data_len == 0 {
                return Err(ZipWriteError::InvalidArg(
                    "ZIP symlink requires a file path and non-empty target.",
                ));
            }
            Ok(WriteKind::Symlink)
        }
        Some(_) => Err(ZipWriteError::InvalidArg(
            "Invalid ZIP entry kind; expected \"file\", \"directory\" or \"symlink\".",
        )),
        None => {
            if path.ends_with('/') {
                if data_len != 0 {
                    return Err(ZipWriteError::InvalidArg(
                        "ZIP entry ending with '/' cannot carry non-empty data.",
                    ));
                }
                Ok(WriteKind::Directory)
            } else {
                Ok(WriteKind::File)
            }
        }
    }
}

fn resolve_external_attrs(
    kind: WriteKind,
    mode: Option<u32>,
) -> std::result::Result<u32, ZipWriteError> {
    let unix_mode = match mode {
        None | Some(0) => match kind {
            WriteKind::File => DEFAULT_FILE_MODE,
            WriteKind::Directory => DEFAULT_DIR_MODE,
            WriteKind::Symlink => ZIP_MODE_SYMLINK | 0o777,
        },
        Some(raw) => {
            if raw > 0xffff {
                return Err(ZipWriteError::InvalidArg(
                    "Invalid Unix mode for ZIP entry.",
                ));
            }
            let type_bits = raw & ZIP_TYPE_MASK;
            let expected_type = match kind {
                WriteKind::File => ZIP_MODE_FILE,
                WriteKind::Directory => ZIP_MODE_DIR,
                WriteKind::Symlink => ZIP_MODE_SYMLINK,
            };
            if type_bits == 0 {
                expected_type | (raw & 0o7777)
            } else if type_bits == expected_type {
                raw
            } else {
                return Err(ZipWriteError::InvalidArg(
                    "ZIP entry Unix mode does not match entry kind.",
                ));
            }
        }
    };
    let dos_attrs = match kind {
        WriteKind::File | WriteKind::Symlink => 0,
        WriteKind::Directory => ZIP_DOS_DIR_ATTR,
    };
    Ok((unix_mode << 16) | dos_attrs)
}

fn dos_datetime_from_ms(mtime_ms: Option<f64>) -> std::result::Result<(u16, u16), ZipWriteError> {
    let Some(ms) = mtime_ms else {
        return Ok((DEFAULT_DOS_TIME, DEFAULT_DOS_DATE));
    };
    if !ms.is_finite() {
        return Err(ZipWriteError::InvalidArg("Invalid mtimeMs timestamp."));
    }
    let secs = (ms / 1000.0)
        .floor()
        .clamp(DOS_MIN_UNIX_SECS as f64, DOS_MAX_UNIX_SECS as f64) as i64;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400) as u32;
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let second = tod % 60;

    // Howard Hinnant's civil-from-days algorithm (UTC).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = (y + i64::from(month <= 2)) as u32;

    let dos_time = ((hour << 11) | (minute << 5) | (second / 2)) as u16;
    let dos_date = (((year - 1980) << 9) | (month << 5) | day) as u16;
    Ok((dos_time, dos_date))
}

fn prepare_entries(
    entries: Vec<NativeZipWriteEntry>,
    opts: ResolvedWriteOptions,
) -> std::result::Result<Vec<PreparedEntry>, ZipWriteError> {
    if entries.len() > opts.max_entries as usize {
        return Err(ZipWriteError::TooManyEntries(opts.max_entries));
    }

    let mut total_input_bytes: u64 = 0;
    let mut prepared = Vec::with_capacity(entries.len());
    let mut paths = HashSet::with_capacity(entries.len());

    for entry in entries {
        // An exported archive must be safe to extract with either path separator.
        let relative = entry.path.strip_suffix('/').unwrap_or(&entry.path);
        if relative.contains(['\0', '\\'])
            || relative.as_bytes().get(1) == Some(&b':')
            || relative
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(ZipWriteError::InvalidArg(
                "ZIP entries require relative paths without traversal.",
            ));
        }
        if !paths.insert(relative.to_owned()) {
            return Err(ZipWriteError::InvalidArg("Duplicate ZIP entry path."));
        }

        let data_len = entry.data.len();
        let kind = parse_kind(entry.kind.as_deref(), &entry.path, data_len)?;

        let path = if kind == WriteKind::Directory && !entry.path.ends_with('/') {
            format!("{}/", entry.path)
        } else {
            entry.path
        };
        if path.len() > MAX_ENTRY_NAME_BYTES {
            return Err(ZipWriteError::InvalidArg(
                "ZIP entry path exceeds 65,535 UTF-8 bytes.",
            ));
        }

        let compression = parse_compression(entry.compression.as_deref(), opts.compression)?;
        let external_attrs = resolve_external_attrs(kind, entry.mode)?;
        let (dos_time, dos_date) = dos_datetime_from_ms(entry.mtime_ms)?;

        let data_len_u64 = data_len as u64;
        if data_len_u64 > ZIP32_MAX_U32 {
            return Err(ZipWriteError::TooLarge(
                "ZIP entry exceeds ZIP32 maximum entry size.",
            ));
        }
        total_input_bytes =
            total_input_bytes
                .checked_add(data_len_u64)
                .ok_or(ZipWriteError::TooLarge(
                    "Archive input exceeds maximum total uncompressed size limit.",
                ))?;
        if total_input_bytes > opts.max_total_bytes {
            return Err(ZipWriteError::TooLarge(
                "Archive input exceeds maximum total uncompressed size limit.",
            ));
        }

        prepared.push(PreparedEntry {
            path,
            data: entry.data,
            kind,
            compression,
            external_attrs,
            dos_time,
            dos_date,
        });
    }

    Ok(prepared)
}

struct BoundedVecWriter {
    buf: Vec<u8>,
    limit: usize,
    overflowed: bool,
}

impl BoundedVecWriter {
    fn new(limit: usize, initial_cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(initial_cap.min(limit)),
            limit,
            overflowed: false,
        }
    }
}

impl Write for BoundedVecWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            self.overflowed = true;
            return Err(io::Error::other("output limit exceeded"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn deflate_bounded(
    data: &[u8],
    level: u32,
    max_bytes: usize,
) -> std::result::Result<Vec<u8>, ZipWriteError> {
    let initial_cap = data.len().min(64 * 1024);
    let mut encoder = DeflateEncoder::new(
        BoundedVecWriter::new(max_bytes, initial_cap),
        Compression::new(level),
    );
    if let Err(err) = encoder.write_all(data) {
        if encoder.get_ref().overflowed {
            return Err(ZipWriteError::TooLarge(
                "Archive exceeds maximum output size limit.",
            ));
        }
        return Err(ZipWriteError::Io(err.to_string()));
    }
    if let Err(err) = encoder.try_finish() {
        if encoder.get_ref().overflowed {
            return Err(ZipWriteError::TooLarge(
                "Archive exceeds maximum output size limit.",
            ));
        }
        return Err(ZipWriteError::Io(err.to_string()));
    }
    match encoder.finish() {
        Ok(writer) => Ok(writer.buf),
        Err(err) => Err(ZipWriteError::Io(err.to_string())),
    }
}

fn crc32_of(data: &[u8]) -> u32 {
    let mut hasher = Hasher::new();
    hasher.update(data);
    hasher.finalize()
}

fn build_zip_bytes(
    entries: Vec<PreparedEntry>,
    opts: ResolvedWriteOptions,
) -> std::result::Result<Vec<u8>, ZipWriteError> {
    if entries.len() > opts.max_entries as usize {
        return Err(ZipWriteError::TooManyEntries(opts.max_entries));
    }
    let entry_count = u16::try_from(entries.len())
        .map_err(|_| ZipWriteError::TooManyEntries(ZIP32_MAX_ENTRIES))?;

    let mut total_cd_bytes: u64 = 0;
    for entry in &entries {
        total_cd_bytes = total_cd_bytes
            .checked_add(ZIP_CD_FIXED_BYTES + entry.path.len() as u64)
            .ok_or(ZipWriteError::TooLarge(
                "Archive central directory exceeds ZIP32 limit.",
            ))?;
    }
    if total_cd_bytes > ZIP32_MAX_U32 {
        return Err(ZipWriteError::TooLarge(
            "Archive central directory exceeds ZIP32 limit.",
        ));
    }

    let trailer_bytes =
        total_cd_bytes
            .checked_add(ZIP_EOCD_BYTES)
            .ok_or(ZipWriteError::TooLarge(
                "Archive exceeds maximum output size limit.",
            ))?;
    if trailer_bytes > opts.max_output_bytes {
        return Err(ZipWriteError::TooLarge(
            "Archive exceeds maximum output size limit.",
        ));
    }

    let max_local_bytes = (opts.max_output_bytes - trailer_bytes).min(ZIP32_MAX_U32);
    let mut out = Vec::new();
    let mut central = Vec::with_capacity(total_cd_bytes as usize);

    for entry in entries {
        let name_bytes = entry.path.as_bytes();
        let local_header_offset = out.len() as u64;
        if local_header_offset > ZIP32_MAX_U32 {
            return Err(ZipWriteError::TooLarge(
                "Archive exceeds ZIP32 local header offset limit.",
            ));
        }

        let header_size = ZIP_LOCAL_FIXED_BYTES + name_bytes.len() as u64;
        let payload_budget = max_local_bytes
            .checked_sub(local_header_offset)
            .and_then(|rem| rem.checked_sub(header_size))
            .ok_or(ZipWriteError::TooLarge(
                "Archive exceeds maximum output size limit.",
            ))?;

        let uncompressed_size = entry.data.len() as u64;
        if uncompressed_size > ZIP32_MAX_U32 {
            return Err(ZipWriteError::TooLarge(
                "ZIP entry exceeds ZIP32 maximum entry size.",
            ));
        }

        let crc = crc32_of(&entry.data);
        let (method, compressed_payload) = if entry.kind == WriteKind::Directory
            || entry.data.is_empty()
            || entry.compression == WriteCompression::Store
        {
            if uncompressed_size > payload_budget {
                return Err(ZipWriteError::TooLarge(
                    "Archive exceeds maximum output size limit.",
                ));
            }
            (ZIP_METHOD_STORE, Cow::Borrowed(entry.data.as_ref()))
        } else {
            let max_payload =
                usize::try_from(payload_budget.min(ZIP32_MAX_U32)).unwrap_or(usize::MAX);
            let deflated = deflate_bounded(&entry.data, opts.level, max_payload)?;
            (ZIP_METHOD_DEFLATE, Cow::Owned(deflated))
        };

        let compressed_size = compressed_payload.len() as u64;
        if compressed_size > ZIP32_MAX_U32 || compressed_size > payload_budget {
            return Err(ZipWriteError::TooLarge(
                "Archive exceeds maximum output size limit.",
            ));
        }

        let name_len = name_bytes.len() as u16;
        let comp_u32 = compressed_size as u32;
        let uncomp_u32 = uncompressed_size as u32;
        let offset_u32 = local_header_offset as u32;

        // Local file header (30 bytes + name)
        out.extend_from_slice(&ZIP_LOCAL_SIG.to_le_bytes());
        out.extend_from_slice(&ZIP_VERSION_NEEDED.to_le_bytes());
        out.extend_from_slice(&ZIP_FLAG_UTF8.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&entry.dos_time.to_le_bytes());
        out.extend_from_slice(&entry.dos_date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_u32.to_le_bytes());
        out.extend_from_slice(&uncomp_u32.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed_payload);

        // Central directory file header (46 bytes + name)
        central.extend_from_slice(&ZIP_CD_SIG.to_le_bytes());
        central.extend_from_slice(&ZIP_VERSION_MADE_BY_UNIX.to_le_bytes());
        central.extend_from_slice(&ZIP_VERSION_NEEDED.to_le_bytes());
        central.extend_from_slice(&ZIP_FLAG_UTF8.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&entry.dos_time.to_le_bytes());
        central.extend_from_slice(&entry.dos_date.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_u32.to_le_bytes());
        central.extend_from_slice(&uncomp_u32.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&entry.external_attrs.to_le_bytes());
        central.extend_from_slice(&offset_u32.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u64;
    let cd_size = central.len() as u64;
    if cd_offset > ZIP32_MAX_U32 || cd_size > ZIP32_MAX_U32 {
        return Err(ZipWriteError::TooLarge(
            "Archive exceeds ZIP32 size or offset limit.",
        ));
    }

    out.reserve(central.len() + ZIP_EOCD_BYTES as usize);
    out.extend_from_slice(&central);

    // End of central directory record (22 bytes)
    out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&entry_count.to_le_bytes());
    out.extend_from_slice(&(cd_size as u32).to_le_bytes());
    out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    Ok(out)
}

#[napi]
pub fn write_zip_buffer<'env>(
    env: &'env Env,
    entries: Vec<NativeZipWriteEntry>,
    options: Option<NativeZipWriteOptions>,
) -> Result<PromiseRaw<'env, Buffer>> {
    let opts = ResolvedWriteOptions::from_options(options).map_err(ZipWriteError::into_napi)?;
    env.spawn_future(async move {
        let bytes = tokio::task::spawn_blocking(move || {
            let prepared = prepare_entries(entries, opts)?;
            build_zip_bytes(prepared, opts)
        })
        .await
        .map_err(|_| Error::from_reason("ZIP_WRITE_IO: ZIP write task failed."))?
        .map_err(ZipWriteError::into_napi)?;
        Ok(Buffer::from(bytes))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    use flate2::bufread::DeflateDecoder;

    fn read_u16(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn read_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    fn make_entry(
        path: &str,
        data: &[u8],
        kind: WriteKind,
        compression: WriteCompression,
    ) -> PreparedEntry {
        PreparedEntry {
            path: path.to_string(),
            data: Buffer::from(data.to_vec()),
            kind,
            compression,
            external_attrs: resolve_external_attrs(kind, None).unwrap(),
            dos_time: DEFAULT_DOS_TIME,
            dos_date: DEFAULT_DOS_DATE,
        }
    }

    #[test]
    fn writes_portable_zip32_with_deflate_store_empty_dir_and_utf8_names() {
        let repeated = b"Kettu theme and office payload! ".repeat(200);
        let opts = ResolvedWriteOptions::from_options(None).unwrap();
        let entries = vec![
            make_entry(
                "assets/",
                b"",
                WriteKind::Directory,
                WriteCompression::Deflate,
            ),
            make_entry(
                "assets/说明.txt",
                &repeated,
                WriteKind::File,
                WriteCompression::Deflate,
            ),
            make_entry(
                "raw.bin",
                &[1, 2, 3, 4],
                WriteKind::File,
                WriteCompression::Store,
            ),
            make_entry("empty.css", b"", WriteKind::File, WriteCompression::Deflate),
        ];

        let archive = build_zip_bytes(entries, opts).unwrap();
        assert!(archive.len() >= ZIP_EOCD_BYTES as usize);

        let eocd_off = archive.len() - ZIP_EOCD_BYTES as usize;
        assert_eq!(read_u32(&archive, eocd_off), ZIP_EOCD_SIG);
        assert_eq!(read_u16(&archive, eocd_off + 8), 4);
        assert_eq!(read_u16(&archive, eocd_off + 10), 4);

        let cd_size = read_u32(&archive, eocd_off + 12) as usize;
        let cd_off = read_u32(&archive, eocd_off + 16) as usize;
        assert_eq!(cd_off + cd_size, eocd_off);

        let mut cursor = cd_off;
        let mut decoded: Vec<(String, u16, u32, Vec<u8>)> = Vec::new();
        while cursor < eocd_off {
            assert_eq!(read_u32(&archive, cursor), ZIP_CD_SIG);
            assert_eq!(read_u16(&archive, cursor + 4), ZIP_VERSION_MADE_BY_UNIX);
            assert_eq!(read_u16(&archive, cursor + 8), ZIP_FLAG_UTF8);
            let method = read_u16(&archive, cursor + 10);
            let crc = read_u32(&archive, cursor + 16);
            let comp_size = read_u32(&archive, cursor + 20) as usize;
            let uncomp_size = read_u32(&archive, cursor + 24) as usize;
            let name_len = usize::from(read_u16(&archive, cursor + 28));
            let ext_attrs = read_u32(&archive, cursor + 38);
            let lfh_off = read_u32(&archive, cursor + 42) as usize;
            let name =
                String::from_utf8(archive[cursor + 46..cursor + 46 + name_len].to_vec()).unwrap();
            cursor += 46 + name_len;

            assert_eq!(read_u32(&archive, lfh_off), ZIP_LOCAL_SIG);
            assert_eq!(read_u16(&archive, lfh_off + 6), ZIP_FLAG_UTF8);
            assert_eq!(read_u16(&archive, lfh_off + 8), method);
            assert_eq!(read_u32(&archive, lfh_off + 14), crc);
            let data_start = lfh_off + 30 + name_len;
            let raw = &archive[data_start..data_start + comp_size];

            let payload = if method == ZIP_METHOD_STORE {
                raw.to_vec()
            } else {
                let mut dec = DeflateDecoder::new(raw);
                let mut out = Vec::new();
                dec.read_to_end(&mut out).unwrap();
                out
            };
            assert_eq!(payload.len(), uncomp_size);
            assert_eq!(crc32_of(&payload), crc);
            decoded.push((name, method, ext_attrs, payload));
        }

        assert_eq!(decoded[0].0, "assets/");
        assert_eq!(decoded[0].1, ZIP_METHOD_STORE);
        assert_eq!(decoded[0].2, (DEFAULT_DIR_MODE << 16) | ZIP_DOS_DIR_ATTR);
        assert!(decoded[0].3.is_empty());

        assert_eq!(decoded[1].0, "assets/说明.txt");
        assert_eq!(decoded[1].1, ZIP_METHOD_DEFLATE);
        assert_eq!(decoded[1].2, DEFAULT_FILE_MODE << 16);
        assert_eq!(decoded[1].3, repeated);

        assert_eq!(decoded[2].0, "raw.bin");
        assert_eq!(decoded[2].1, ZIP_METHOD_STORE);
        assert_eq!(decoded[2].3, vec![1, 2, 3, 4]);

        assert_eq!(decoded[3].0, "empty.css");
        assert_eq!(decoded[3].1, ZIP_METHOD_STORE);
        assert!(decoded[3].3.is_empty());
    }

    #[test]
    fn encodes_dos_timestamps_and_clamps_out_of_range_dates() {
        assert_eq!(
            dos_datetime_from_ms(None).unwrap(),
            (DEFAULT_DOS_TIME, DEFAULT_DOS_DATE)
        );
        // 1970-01-01 clamps up to 1980-01-01 00:00:00.
        assert_eq!(
            dos_datetime_from_ms(Some(0.0)).unwrap(),
            (DEFAULT_DOS_TIME, DEFAULT_DOS_DATE)
        );
        // 2026-06-15T14:30:20Z -> date: (46<<9)|(6<<5)|15, time: (14<<11)|(30<<5)|10
        let ms = 1_781_533_820_000.0;
        let (time, date) = dos_datetime_from_ms(Some(ms)).unwrap();
        assert_eq!(time, (14 << 11) | (30 << 5) | 10);
        assert_eq!(date, (46 << 9) | (6 << 5) | 15);
        assert!(dos_datetime_from_ms(Some(f64::NAN)).is_err());
    }

    #[test]
    fn enforces_output_and_entry_limits_and_mode_checks() {
        let tight = ResolvedWriteOptions::from_options(Some(NativeZipWriteOptions {
            max_entries: Some(1),
            ..Default::default()
        }))
        .unwrap();
        let too_many = vec![
            make_entry("a.txt", b"a", WriteKind::File, WriteCompression::Store),
            make_entry("b.txt", b"b", WriteKind::File, WriteCompression::Store),
        ];
        assert!(matches!(
            build_zip_bytes(too_many, tight),
            Err(ZipWriteError::TooManyEntries(1))
        ));

        let tiny_out = ResolvedWriteOptions::from_options(Some(NativeZipWriteOptions {
            max_output_bytes: Some(80.0),
            ..Default::default()
        }))
        .unwrap();
        let entry = vec![make_entry(
            "big.bin",
            &[0xaa; 64],
            WriteKind::File,
            WriteCompression::Store,
        )];
        assert!(matches!(
            build_zip_bytes(entry, tiny_out),
            Err(ZipWriteError::TooLarge(_))
        ));

        // Deflate output exceeding max_output_bytes fails during bounded compression.
        let mut pseudo_random = Vec::with_capacity(512);
        let mut x: u32 = 0x1234_5678;
        for _ in 0..512 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            pseudo_random.push((x & 0xff) as u8);
        }
        let deflate_tight = ResolvedWriteOptions::from_options(Some(NativeZipWriteOptions {
            max_output_bytes: Some(180.0),
            ..Default::default()
        }))
        .unwrap();
        assert!(matches!(
            build_zip_bytes(
                vec![make_entry(
                    "rand.bin",
                    &pseudo_random,
                    WriteKind::File,
                    WriteCompression::Deflate,
                )],
                deflate_tight,
            ),
            Err(ZipWriteError::TooLarge(_))
        ));

        // Refuse symlink mode bits on regular files.
        assert!(resolve_external_attrs(WriteKind::File, Some(0o120_777)).is_err());
        assert_eq!(
            resolve_external_attrs(WriteKind::Symlink, None).unwrap(),
            0o120_777 << 16
        );
        assert!(parse_kind(Some("symlink"), "link", 0).is_err());
        assert!(parse_kind(Some("symlink"), "link/", 4).is_err());
        assert_eq!(
            resolve_external_attrs(WriteKind::File, Some(0o755)).unwrap(),
            0o100_755 << 16
        );
        assert_eq!(
            resolve_external_attrs(WriteKind::File, Some(0)).unwrap(),
            DEFAULT_FILE_MODE << 16
        );
    }
}
