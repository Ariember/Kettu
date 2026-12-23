//! Shared helpers for native usage log decoding: SHA-1 tail fingerprinting,
//! model name normalization, RFC3339/ISO-8601 timestamp parsing, OS error code
//! mapping, and shared N-API data types.

use std::fs::Metadata;
use std::io;

use napi::Status;
use napi::bindgen_prelude::Error;
use napi_derive::napi;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::process_status::os_error_code;
use crate::usage_lines::{MAX_SAFE_OFFSET, ScannerError};

/// Structured error propagated across N-API without leaking file contents or secrets.
#[derive(Debug)]
pub(crate) enum UsageError {
    InvalidArg(String),
    Cancelled,
    InflateLimit(u64),
    OffsetOverflow,
    Io {
        code: &'static str,
        message: String,
    },
    Processing(&'static str),
    /// Internal early-stop signal when a Codex continuation page needs its baseline.
    NeedsBaseline,
}

impl UsageError {
    pub(crate) fn from_io(err: &io::Error) -> Self {
        let code = os_error_code(err);
        Self::Io {
            code,
            message: io_code_description(code).to_string(),
        }
    }

    pub(crate) fn into_napi(self) -> Error {
        match self {
            Self::InvalidArg(msg) => Error::new(Status::InvalidArg, msg),
            Self::Cancelled => Error::from_reason("USAGE_ERR:ECANCELLED:The operation was aborted"),
            Self::InflateLimit(limit) => Error::from_reason(format!(
                "USAGE_ERR:EFBIG:it inflates to more than {limit} bytes"
            )),
            Self::OffsetOverflow => {
                Error::from_reason("Line scanner offset exceeds JavaScript safe integer range")
            }
            Self::Io { code, message } => Error::from_reason(format!("USAGE_ERR:{code}:{message}")),
            Self::Processing(message) => Error::from_reason(format!("USAGE_ERR:EIO:{message}")),
            Self::NeedsBaseline => {
                Error::from_reason("USAGE_ERR:EIO:Unexpected continuation baseline state")
            }
        }
    }
}

impl From<ScannerError> for UsageError {
    fn from(value: ScannerError) -> Self {
        match value {
            ScannerError::InvalidStartOffset => {
                Self::InvalidArg("Invalid line scanner start offset".to_string())
            }
            ScannerError::OffsetOverflow => Self::OffsetOverflow,
        }
    }
}

/// Shared row shape returned directly to TypeScript without JSON re-serialization.
#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeUsageRow {
    pub key: String,
    pub source: String,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub project: Option<String>,
    pub model: String,
    pub at: f64,
    pub input: f64,
    pub output: f64,
    pub reasoning: Option<f64>,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_hour: f64,
    pub turn: u32,
    pub cost: Option<f64>,
    pub copied: Option<bool>,
}

pub(crate) fn io_code_description(code: &'static str) -> &'static str {
    match code {
        "ENOENT" => "no such file or directory",
        "EACCES" => "permission denied",
        "EPERM" => "operation not permitted",
        "EISDIR" => "illegal operation on a directory",
        "ENOTDIR" => "not a directory",
        "EBUSY" => "resource busy or locked",
        "ELOOP" => "too many symbolic links encountered",
        "ENAMETOOLONG" => "name too long",
        "EMFILE" => "too many open files",
        "ENFILE" => "file table overflow",
        "ENOMEM" => "not enough memory",
        "EINVAL" => "invalid argument",
        "EAGAIN" => "resource temporarily unavailable",
        "EFBIG" => "file too large",
        _ => "i/o error",
    }
}

/// Matches Node.js `stat(path, { bigint: true }).mtimeNs` exactly across platforms.
pub(crate) fn file_mtime_ns(meta: &Metadata) -> i128 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const WINDOWS_TO_UNIX_100NS: i128 = 116_444_736_000_000_000;
        (i128::from(meta.last_write_time()) - WINDOWS_TO_UNIX_100NS) * 100
    }
    #[cfg(not(any(unix, windows)))]
    {
        match meta.modified() {
            Ok(time) => match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(dur) => {
                    i128::from(dur.as_secs()) * 1_000_000_000 + i128::from(dur.subsec_nanos())
                }
                Err(err) => {
                    let dur = err.duration();
                    -(i128::from(dur.as_secs()) * 1_000_000_000 + i128::from(dur.subsec_nanos()))
                }
            },
            Err(_) => 0,
        }
    }
}

/// Decodes a JSON line directly from UTF-8 bytes, falling back to lossy UTF-8
/// only when the bytes are not valid UTF-8 (matching `NativeLineScanner` + `JSON.parse`).
pub(crate) fn parse_json_line<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    if let Ok(parsed) = serde_json::from_slice::<T>(line) {
        return Some(parsed);
    }
    if std::str::from_utf8(line).is_err() {
        let lossy = String::from_utf8_lossy(line);
        return serde_json::from_str::<T>(lossy.as_ref()).ok();
    }
    None
}

/// Safe non-negative integer matching JS `typeof v === 'number' && Number.isSafeInteger(v) && v >= 0`.
pub(crate) fn json_non_neg_safe_int(value: Option<&Value>) -> Option<u64> {
    let Value::Number(num) = value? else {
        return None;
    };
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_OFFSET).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_OFFSET).then_some(i as u64);
    }
    let f = num.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && (0.0..=(MAX_SAFE_OFFSET as f64)).contains(&f) {
        Some(f as u64)
    } else {
        None
    }
}

/// Positive safe integer matching `count(value) -> > 0 ? value : 0`.
pub(crate) fn json_pos_safe_int(value: Option<&Value>) -> u64 {
    json_non_neg_safe_int(value).unwrap_or(0)
}

/// Non-negative finite f64 matching `typeof v === 'number' && Number.isFinite(v) && v >= 0`.
pub(crate) fn json_non_neg_f64(value: Option<&Value>) -> Option<f64> {
    let Value::Number(num) = value? else {
        return None;
    };
    let f = num.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f)
}

pub(crate) fn json_non_empty_str(value: Option<&Value>) -> Option<&str> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

pub(crate) fn json_trimmed_non_empty(value: Option<&Value>) -> Option<&str> {
    match value {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        _ => None,
    }
}

/// First 32 bits (big-endian u32) of SHA-1 across the given slices, matching
/// `createHash('sha1').update(bytes).digest().readUInt32BE(0)` for existing
/// cursor tail fingerprint compatibility.
pub(crate) fn sha1_u32_be(slices: &[&[u8]]) -> u32 {
    let mut hasher = Sha1::new();
    for slice in slices {
        if !slice.is_empty() {
            hasher.update(slice);
        }
    }
    let digest = hasher.finalize();
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
}

// ---------------------------------------------------------------------------
// Model normalization (exact parity with `src/agent-host/usage/model.ts`)
// ---------------------------------------------------------------------------

const EFFORTS: &[&str] = &[
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "x-high",
    "extra-high",
    "max",
    "persistent",
    "none",
    "off",
];

const PAREN_TAGS: &[&str] = &[
    "extra-high",
    "x-high",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "persistent",
    "thinking",
    "tiered",
    "none",
    "off",
];

fn strip_one_trailing_tag(s: &str) -> Option<&str> {
    if let Some(before_close) = s.strip_suffix(']') {
        let open = before_close.rfind('[')?;
        if !before_close[open + 1..].contains(']') {
            return Some(before_close[..open].trim_end());
        }
        return None;
    }
    if let Some(before_close) = s.strip_suffix(')') {
        let open = before_close.rfind('(')?;
        let inner = &before_close[open + 1..];
        if PAREN_TAGS.contains(&inner) {
            return Some(before_close[..open].trim_end());
        }
    }
    None
}

fn strip_dashed_date_suffix(s: &str) -> &str {
    let bytes = s.as_bytes();
    // Matches `-\d{4}-\d{2}-\d{2}$`
    if bytes.len() >= 11
        && bytes[bytes.len() - 11] == b'-'
        && bytes[bytes.len() - 10..bytes.len() - 6]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 6] == b'-'
        && bytes[bytes.len() - 5..bytes.len() - 3]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        return &s[..bytes.len() - 11];
    }
    s
}

const HELIUM_SUFFIXES: &[&str] = &[
    "extra-high",
    "persistent",
    "thinking",
    "minimal",
    "medium",
    "tiered",
    "x-high",
    "xhigh",
    "high",
    "none",
    "low",
    "max",
    "off",
];

/// The one name a stored model counts under, for rows written before its aliases were merged.
/// Matches `^gemini-4-helium(?=(?:[-:](?:extra-high|x-high|minimal|low|medium|high|xhigh|max|persistent|thinking|tiered|none|off))*$)`.
pub(crate) fn canonical_model(model: &str) -> String {
    let Some(rest) = model.strip_prefix("gemini-4-helium") else {
        return model.to_string();
    };
    let mut rem = rest;
    while !rem.is_empty() {
        let Some(after_sep) = rem.strip_prefix('-').or_else(|| rem.strip_prefix(':')) else {
            return model.to_string();
        };
        let Some(matched) = HELIUM_SUFFIXES.iter().copied().find(|suffix| {
            after_sep.strip_prefix(suffix).is_some_and(|tail| {
                tail.is_empty() || tail.starts_with('-') || tail.starts_with(':')
            })
        }) else {
            return model.to_string();
        };
        rem = &after_sep[matched.len()..];
    }
    format!("gemini-helium{rest}")
}

/// Exact Rust equivalent of `normalizeModel` in `src/agent-host/usage/model.ts`.
pub(crate) fn normalize_model(name: Option<&str>) -> String {
    let Some(raw) = name else {
        return String::new();
    };
    let lower = raw.trim().to_lowercase();
    let mut current = lower.as_str();
    for _ in 0..3 {
        let Some(next) = strip_one_trailing_tag(current) else {
            break;
        };
        let next = next.trim();
        if next.len() == current.len() {
            break;
        }
        current = next;
    }

    let mut parts: Vec<&str> = current.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 1
        && let Some(last) = parts.last()
        && EFFORTS.contains(last)
    {
        parts.pop();
    }
    let model = parts.last().copied().unwrap_or("");
    // Apply `-\d{8}$` then `-\d{4}-\d{2}-\d{2}$` (same order as TS).
    let after_compact = {
        let b = model.as_bytes();
        if b.len() >= 9 && b[b.len() - 9] == b'-' && b[b.len() - 8..].iter().all(u8::is_ascii_digit)
        {
            &model[..b.len() - 9]
        } else {
            model
        }
    };
    canonical_model(strip_dashed_date_suffix(after_compact))
}

// ---------------------------------------------------------------------------
// Exact RFC3339 / ISO-8601 timestamp parsing
// ---------------------------------------------------------------------------

fn parse_ascii_digits(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut val: u32 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(val)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses strict Codex RFC3339 (`YYYY-MM-DD[Tt ]HH:MM:SS(.frac)?(Z|z|[+-]HH:MM)`) into
/// exact nanoseconds since Unix epoch (matching `codex.ts::parseTime`).
pub(crate) fn parse_rfc3339_ns(raw: &str) -> Option<i128> {
    let b = raw.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    if !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    let year = i64::from(parse_ascii_digits(&b[0..4])?);
    let month = parse_ascii_digits(&b[5..7])?;
    let day = parse_ascii_digits(&b[8..10])?;
    let hour = parse_ascii_digits(&b[11..13])?;
    let minute = parse_ascii_digits(&b[14..16])?;
    let second = parse_ascii_digits(&b[17..19])?;

    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let mut pos = 19;
    let mut nanos: u32 = 0;
    if pos < b.len() && b[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac_len = pos - frac_start;
        if frac_len == 0 {
            return None;
        }
        let mut scale = 100_000_000u32;
        for &digit in &b[frac_start..frac_start + frac_len.min(9)] {
            nanos += u32::from(digit - b'0') * scale;
            scale /= 10;
        }
    }

    let tz = &b[pos..];
    let offset_secs: i64 = if tz.len() == 1 && matches!(tz[0], b'Z' | b'z') {
        0
    } else if tz.len() == 6 && matches!(tz[0], b'+' | b'-') && tz[3] == b':' {
        let oh = parse_ascii_digits(&tz[1..3])?;
        let om = parse_ascii_digits(&tz[4..6])?;
        if oh > 23 || om > 59 {
            return None;
        }
        let mag = i64::from(oh) * 3600 + i64::from(om) * 60;
        if tz[0] == b'-' { -mag } else { mag }
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
        - offset_secs;
    Some(i128::from(secs) * 1_000_000_000 + i128::from(nanos))
}

/// Parses ISO-8601 timestamps into epoch milliseconds, matching `Date.parse(str)` for
/// RFC3339 (`YYYY-MM-DDTHH:MM:SS(.fff)?(Z|[+-]HH:MM)`), date-only (`YYYY-MM-DD`),
/// and compact timezone offset forms used in agent logs.
pub(crate) fn parse_iso_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ns) = parse_rfc3339_ns(trimmed) {
        return Some((ns / 1_000_000) as i64);
    }
    let b = trimmed.as_bytes();
    if b.len() == 10 && b[4] == b'-' && b[7] == b'-' {
        let year = i64::from(parse_ascii_digits(&b[0..4])?);
        let month = parse_ascii_digits(&b[5..7])?;
        let day = parse_ascii_digits(&b[8..10])?;
        if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
            return None;
        }
        return Some(days_from_civil(year, month, day) * 86_400_000);
    }
    if b.len() >= 24
        && matches!(b[b.len() - 5], b'+' | b'-')
        && b[b.len() - 4..].iter().all(u8::is_ascii_digit)
    {
        let mut normalized = String::with_capacity(trimmed.len() + 1);
        normalized.push_str(&trimmed[..trimmed.len() - 2]);
        normalized.push(':');
        normalized.push_str(&trimmed[trimmed.len() - 2..]);
        if let Some(ns) = parse_rfc3339_ns(&normalized) {
            return Some((ns / 1_000_000) as i64);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_tail_prefix_matches_split_slices() {
        assert_eq!(sha1_u32_be(&[b""]), 0xda39_a3ee);
        assert_eq!(sha1_u32_be(&[b"abc"]), 0xa999_3e36);
        assert_eq!(sha1_u32_be(&[b"a", b"bc"]), 0xa999_3e36);
    }

    #[test]
    fn normalize_model_matches_typescript_semantics() {
        assert_eq!(normalize_model(None), "");
        assert_eq!(normalize_model(Some("  ")), "");
        assert_eq!(normalize_model(Some("openai/gpt-5.4/high")), "gpt-5.4");
        assert_eq!(
            normalize_model(Some("anthropic/claude-sonnet-4-5-20250929 [1m] (thinking)")),
            "claude-sonnet-4-5"
        );
        assert_eq!(
            normalize_model(Some("gpt-5.4-2026-03-05 (extra-high)")),
            "gpt-5.4"
        );
        assert_eq!(
            normalize_model(Some("claude-opus-4-6 (persistent) [200k]")),
            "claude-opus-4-6"
        );
        assert_eq!(normalize_model(Some("openai/high")), "openai");
        assert_eq!(normalize_model(Some("high")), "high");
    }

    #[test]
    fn parses_rfc3339_nanos_and_iso_ms() {
        assert_eq!(parse_rfc3339_ns("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ns("2026-12-18T10:00:00.123456789Z"),
            Some(1_797_588_000_123_456_789)
        );
        assert_eq!(
            parse_rfc3339_ns("2026-12-18 18:00:00.5+08:00"),
            Some(1_797_588_000_500_000_000)
        );
        assert_eq!(
            parse_iso_ms("2026-12-18T10:00:00.000Z"),
            Some(1_797_588_000_000)
        );
        assert_eq!(parse_rfc3339_ns("2026-02-29T00:00:00Z"), None);
        assert_eq!(
            parse_rfc3339_ns("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000_000_000)
        );
        assert_eq!(parse_rfc3339_ns("not-a-date"), None);
        // Non-ASCII / Chinese strings with '-' at len-5 must never panic on char boundary slicing.
        assert_eq!(parse_iso_ms("2026年12月18日时间文本-中文"), None);
        assert_eq!(
            parse_iso_ms("2026-12-18T18:00:00+0800"),
            Some(1_797_588_000_000)
        );
    }
}
