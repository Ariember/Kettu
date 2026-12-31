//! Antigravity (Desktop / IDE / CLI) local usage log scanner for desktop usage sync.
//! Mirrors `src/agent-host/usage/readers/antigravity.ts`,
//! `native/host-kernel/src/usage_stats/{agy,agy_wire,discovery,sqlite_readers}.rs`,
//! and `native/host-kernel/src/usage_records/antigravity.rs`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;
use std::time::Duration;

use memchr::memmem::Finder;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::db::{FileCursor, FileCursorInput, UsageRowInput, UsageStore};
use super::super::locations::{
    ScanEnv, canonical_location_key, join_platform, resolve_against_home,
};
use super::super::pricing::{is_agy_placeholder_model, normalize_model};
use super::super::{ParsedSettings, harness_of};
use super::stream::{
    CursorCheck, DEFAULT_MAX_INFLATED, MAX_SAFE_OFFSET, StreamEvent, file_mtime_ns, parse_iso_ms,
    parse_json_line, stream_log_lines,
};

const AGY_APP_DATA_DIRS: &[&str] = &[
    "antigravity-cli",
    "antigravity",
    "antigravity-ide",
    "antigravity-idea",
];
const AGY_EXTRA_HOMES_ENV: &str = "KETTU_ANTIGRAVITY_EXTRA_HOMES";
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_HEADER_BYTES: usize = 100;
const SQLITE_MIN_BYTES: u64 = 4096;
const SQLITE_WAL_HEADER_BYTES: u64 = 32;
const AGY_BUSY_TIMEOUT_MS: u64 = 150;
const AGY_SQLITE_RETRIES: usize = 1;
const SQLITE_BUSY: i32 = 5;
const SQLITE_LOCKED: i32 = 6;
const MAX_WORKSPACE_INHERIT_DEPTH: usize = 16;
const MAX_WORKSPACE_URIS_BYTES: usize = 64 * 1024;
const MAX_EXTRA_HOMES_JSON_BYTES: usize = 256 * 1024;
const MAX_REREAD_STEPS: i64 = 500;
const STOPPED_AFTER_MS: i64 = 10 * 60_000;

type Placeholders = BTreeMap<String, (String, bool)>;

fn trim_js(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn may_be_dir(ft: &fs::FileType) -> bool {
    ft.is_dir() || ft.is_symlink()
}

fn is_uuid_36(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn basename_platform(path: &str, is_windows: bool) -> &str {
    let trimmed = if is_windows {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    };
    if trimmed.is_empty() {
        return "";
    }
    let pos = if is_windows {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match pos {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn dirname_platform(path: &str, is_windows: bool) -> String {
    let trimmed = if is_windows {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    };
    let pos = if is_windows {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match pos {
        Some(0) => {
            if is_windows {
                "\\".to_owned()
            } else {
                "/".to_owned()
            }
        }
        Some(idx) => {
            let head = &trimmed[..idx];
            if is_windows && head.len() == 2 && head.as_bytes()[1] == b':' {
                format!("{head}\\")
            } else {
                head.to_owned()
            }
        }
        None => path.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Static placeholder model mapping and model resolution
// ---------------------------------------------------------------------------

fn resolve_static_agy_placeholder(model: &str) -> Option<&'static str> {
    match model.trim().to_ascii_uppercase().as_str() {
        "MODEL_PLACEHOLDER_M532"
        | "MODEL_PLACEHOLDER_M534"
        | "MODEL_PLACEHOLDER_M535"
        | "MODEL_PLACEHOLDER_M537" => Some("gemini-4-neon"),
        "MODEL_PLACEHOLDER_M525" | "MODEL_PLACEHOLDER_M528" | "MODEL_PLACEHOLDER_M530" => {
            Some("gemini-4-hydrogen")
        }
        "MODEL_PLACEHOLDER_M427" => Some("gemini-4-carbon"),
        "MODEL_PLACEHOLDER_M417"
        | "MODEL_PLACEHOLDER_M418"
        | "MODEL_PLACEHOLDER_M419"
        | "MODEL_PLACEHOLDER_M681" => Some("gemini-4-argon"),
        "MODEL_PLACEHOLDER_M318" | "MODEL_PLACEHOLDER_M320" | "MODEL_PLACEHOLDER_M322" => {
            Some("gemini-3.8-flash")
        }
        "MODEL_PLACEHOLDER_M406" => Some("claude-opus-5-5-max"),
        "MODEL_PLACEHOLDER_M402" => Some("claude-opus-5-5-high"),
        "MODEL_PLACEHOLDER_M401" => Some("claude-opus-5-5-medium"),
        "MODEL_PLACEHOLDER_M400" => Some("claude-opus-5-5-low"),
        "MODEL_PLACEHOLDER_M368" => Some("claude-opus-5-5"),
        "MODEL_PLACEHOLDER_M407" => Some("claude-sonnet-5-5-max"),
        "MODEL_PLACEHOLDER_M405" => Some("claude-sonnet-5-5-high"),
        "MODEL_PLACEHOLDER_M404" => Some("claude-sonnet-5-5-medium"),
        "MODEL_PLACEHOLDER_M403" => Some("claude-sonnet-5-5-low"),
        "MODEL_PLACEHOLDER_M26" => Some("claude-opus-4-6-thinking"),
        "MODEL_PLACEHOLDER_M35" => Some("claude-sonnet-4-6"),
        "MODEL_PLACEHOLDER_M12" => Some("claude-opus-4-5-thinking"),
        "MODEL_PLACEHOLDER_M11" => Some("claude-opus-4-5"),
        "MODEL_PLACEHOLDER_M37" | "MODEL_PLACEHOLDER_M36" => Some("gemini-3.1-pro"),
        "MODEL_PLACEHOLDER_M50" => Some("gemini-3.1-flash-lite"),
        "MODEL_PLACEHOLDER_M47" | "MODEL_PLACEHOLDER_M18" => Some("gemini-3-flash"),
        "MODEL_GOOGLE_GEMINI_2_5_PRO" => Some("gemini-2.5-pro"),
        "MODEL_GOOGLE_GEMINI_2_5_FLASH" | "MODEL_GOOGLE_GEMINI_2_5_FLASH_THINKING" => {
            Some("gemini-2.5-flash")
        }
        "MODEL_GOOGLE_GEMINI_2_5_FLASH_LITE" => Some("gemini-2.5-flash-lite"),
        "MODEL_OPENAI_GPT_OSS_120B_MEDIUM" => Some("gpt-oss-120b-medium"),
        _ => None,
    }
}

fn clean_model(model: Option<&str>) -> Option<&str> {
    model.map(trim_js).filter(|v| {
        !matches!(
            v.to_ascii_lowercase().as_str(),
            "" | "none" | "null" | "undefined" | "unspecified" | "model_unspecified"
        )
    })
}

fn response_model(model: Option<&str>) -> Option<&str> {
    clean_model(model).filter(|v| {
        !is_agy_placeholder_model(v)
            && !v.strip_prefix("MODEL_").is_some_and(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            })
    })
}

fn display_slug(name: &str) -> Option<String> {
    let name = if let Some(rest) = name.strip_suffix(')')
        && let Some((prefix, suffix)) = rest.split_once('(')
        && !suffix.contains(')')
    {
        trim_js(prefix)
    } else {
        name
    };
    if name.is_empty() {
        return None;
    }
    let mut slug = String::new();
    let mut separator = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '.' {
            if separator && !slug.is_empty() {
                slug.push('-');
            }
            slug.push(c);
            separator = false;
        } else {
            separator = true;
        }
    }
    Some(slug)
}

fn resolve_model(
    server: Option<&str>,
    model: Option<&str>,
    extra: Option<&str>,
    display: Option<&str>,
    placeholders: Option<&Placeholders>,
) -> Option<String> {
    if let Some(value) = response_model(server) {
        return Some(value.to_owned());
    }
    let candidates = [clean_model(model), clean_model(extra), clean_model(server)];
    for value in candidates.into_iter().flatten() {
        let key = value.to_uppercase();
        if let Some((resolved, _)) = placeholders.and_then(|m| m.get(&key))
            && !resolved.is_empty()
            && !is_agy_placeholder_model(resolved)
        {
            return Some(resolved.clone());
        }
        if let Some(resolved) = resolve_static_agy_placeholder(&key) {
            return Some(resolved.to_owned());
        }
        if !key.starts_with("MODEL_") {
            return Some(value.to_owned());
        }
    }
    clean_model(display)
        .and_then(display_slug)
        .or_else(|| candidates.into_iter().flatten().next().map(str::to_owned))
}

fn transcript_model(
    server: Option<&str>,
    model: Option<&str>,
    display: Option<&str>,
) -> Option<String> {
    resolve_model(server, model, None, display, None)
        .filter(|name| !name.is_empty())
        .map(|name| normalize_model(&name))
}

fn is_resolved_usage_model(model: Option<&str>) -> bool {
    model.is_some_and(|m| !m.is_empty() && !is_agy_placeholder_model(m))
}

// ---------------------------------------------------------------------------
// Zero-recursion protobuf wire decoder for `steps.metadata` & `gen_metadata.data`
// ---------------------------------------------------------------------------

enum WireVal<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

struct WireFields<'a>(&'a [u8]);

impl<'a> WireFields<'a> {
    fn varint(&mut self) -> u64 {
        let mut n = 0u64;
        let mut shift = 0u32;
        while let Some((&byte, rest)) = self.0.split_first() {
            self.0 = rest;
            if shift < 64 {
                n |= u64::from(byte & 0x7f) << shift;
                shift += 7;
            }
            if byte & 0x80 == 0 {
                break;
            }
        }
        n
    }

    fn take(&mut self, size: usize) -> &'a [u8] {
        let (field, rest) = self.0.split_at(size.min(self.0.len()));
        self.0 = rest;
        field
    }
}

impl<'a> Iterator for WireFields<'a> {
    type Item = (u32, WireVal<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let mut depth = 0usize;
        while !self.0.is_empty() {
            let tag = self.varint() as u32;
            let number = tag >> 3;
            if number == 0 {
                self.0 = &[];
                break;
            }
            let value = match tag & 7 {
                0 => WireVal::Number(self.varint()),
                1 => {
                    self.take(8);
                    continue;
                }
                2 => {
                    let len = self.varint() as u32;
                    WireVal::Bytes(self.take(len as usize))
                }
                3 => {
                    depth += 1;
                    continue;
                }
                4 => {
                    depth = depth.saturating_sub(1);
                    continue;
                }
                5 => {
                    self.take(4);
                    continue;
                }
                _ => {
                    self.0 = &[];
                    break;
                }
            };
            if depth == 0 {
                return Some((number, value));
            }
        }
        None
    }
}

fn wire_trimmed(bytes: &[u8]) -> Option<String> {
    let value = String::from_utf8_lossy(bytes);
    let value = trim_js(&value);
    (!value.is_empty()).then(|| value.to_owned())
}

fn wire_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).into_owned()
}

fn wire_timestamp_ms(bytes: &[u8]) -> Option<i64> {
    let (mut seconds, mut nanos) = (None, None);
    for field in WireFields(bytes) {
        match field {
            (1, WireVal::Number(n)) => seconds = Some(n as i64),
            (2, WireVal::Number(n)) => nanos = Some(n as i32),
            _ => (),
        }
    }
    if seconds.is_none() && nanos.is_none() {
        return None;
    }
    let secs = seconds.unwrap_or(0);
    if secs <= 0 {
        return None;
    }
    let nanos_ms = i64::from(nanos.unwrap_or(0)).div_euclid(1_000_000);
    secs.checked_mul(1000)?.checked_add(nanos_ms)
}

fn wire_model_enum(code: u32) -> Option<String> {
    let name = match code {
        0 => return None,
        246 => "gemini-2.5-pro",
        281 => "claude-4-sonnet",
        282 => "claude-4-sonnet-thinking",
        290 => "claude-4-opus",
        291 => "claude-4-opus-thinking",
        312 => "gemini-2.5-flash",
        313 => "gemini-2.5-flash-thinking",
        330 => "gemini-2.5-flash-lite",
        333 => "claude-sonnet-4-5",
        334 => "claude-sonnet-4-5-thinking",
        340 => "claude-haiku-4-5",
        341 => "claude-haiku-4-5-thinking",
        342 => "gpt-oss-120b-medium",
        _ => {
            let number = code.checked_sub(1000).unwrap_or(code);
            let key = format!("MODEL_PLACEHOLDER_M{number}");
            return Some(
                resolve_static_agy_placeholder(&key)
                    .map(str::to_owned)
                    .unwrap_or(key),
            );
        }
    };
    Some(name.to_owned())
}

#[derive(Default)]
struct WireModelUsage {
    model: Option<String>,
    input_tokens: i64,
    output_tokens: i64,
    cache_read_tokens: i64,
    request_id: Option<String>,
}

fn decode_wire_usage(data: &[u8]) -> WireModelUsage {
    let mut out = WireModelUsage::default();
    for field in WireFields(data) {
        match field {
            (1, WireVal::Number(n)) => out.model = wire_model_enum(n as u32),
            (1, WireVal::Bytes(raw)) => {
                if let Some(m) = wire_trimmed(raw) {
                    out.model = Some(m);
                }
            }
            (2, WireVal::Number(n)) => out.input_tokens = n.min(MAX_SAFE_OFFSET) as i64,
            (3, WireVal::Number(n)) => out.output_tokens = n.min(MAX_SAFE_OFFSET) as i64,
            (5, WireVal::Number(n)) => out.cache_read_tokens = n.min(MAX_SAFE_OFFSET) as i64,
            (7 | 11, WireVal::Bytes(raw)) if out.request_id.is_none() => {
                out.request_id = wire_trimmed(raw);
            }
            _ => (),
        }
    }
    out
}

#[derive(Default)]
struct WireStep {
    created_at_ms: Option<i64>,
    finished_generating_at_ms: Option<i64>,
    completed_at_ms: Option<i64>,
    model_usage: Option<WireModelUsage>,
    generator_model: Option<String>,
    step_index: u32,
    gen_metadata_idx: Option<u32>,
    origin_cascade_id: Option<String>,
}

fn decode_wire_step(data: &[u8], fallback_idx: u32) -> WireStep {
    let mut out = WireStep {
        step_index: fallback_idx,
        ..WireStep::default()
    };
    for field in WireFields(data) {
        match field {
            (1, WireVal::Bytes(raw)) => out.created_at_ms = wire_timestamp_ms(raw),
            (7, WireVal::Bytes(raw)) => out.finished_generating_at_ms = wire_timestamp_ms(raw),
            (8, WireVal::Bytes(raw)) => out.completed_at_ms = wire_timestamp_ms(raw),
            (9, WireVal::Bytes(raw)) => out.model_usage = Some(decode_wire_usage(raw)),
            (11, WireVal::Number(n)) => out.generator_model = wire_model_enum(n as u32),
            (20, WireVal::Bytes(raw)) => {
                for nested in WireFields(raw) {
                    match nested {
                        (2, WireVal::Number(n)) => out.step_index = n as u32,
                        (3, WireVal::Number(n)) => out.gen_metadata_idx = Some(n as u32),
                        (4, WireVal::Bytes(id)) => {
                            if let Some(id) = wire_trimmed(id) {
                                out.origin_cascade_id = Some(id.to_lowercase());
                            }
                        }
                        _ => (),
                    }
                }
            }
            _ => (),
        }
    }
    out
}

#[derive(Default)]
struct WireGeneration {
    model: Option<String>,
    response_model: Option<String>,
    model_display_name: Option<String>,
    usage: Option<WireModelUsage>,
    extra_model_enum: Option<String>,
}

fn decode_wire_generation(data: &[u8]) -> Option<WireGeneration> {
    let chat = WireFields(data).find_map(|field| match field {
        (1, WireVal::Bytes(chat)) => Some(chat),
        _ => None,
    })?;
    let mut out = WireGeneration::default();
    for field in WireFields(chat) {
        match field {
            (3, WireVal::Number(n)) => out.model = wire_model_enum(n as u32),
            (4, WireVal::Bytes(raw)) => out.usage = Some(decode_wire_usage(raw)),
            (19, WireVal::Bytes(raw)) => {
                if let Some(model) = wire_trimmed(raw) {
                    out.response_model = Some(model);
                }
            }
            (20, WireVal::Bytes(raw)) => {
                let mut key = &[][..];
                let mut value = &[][..];
                for entry in WireFields(raw) {
                    match entry {
                        (1, WireVal::Bytes(k)) => key = k,
                        (2, WireVal::Bytes(v)) => value = v,
                        _ => (),
                    }
                }
                if key == b"model_enum" {
                    out.extra_model_enum = Some(wire_text(value));
                }
            }
            (21, WireVal::Bytes(raw)) => {
                if let Some(name) = wire_trimmed(raw) {
                    out.model_display_name = Some(name);
                }
            }
            _ => (),
        }
    }
    Some(out)
}

fn agy_usage_matches(step: &WireModelUsage, candidate: &WireModelUsage) -> bool {
    if let (Some(x), Some(y)) = (step.request_id.as_deref(), candidate.request_id.as_deref())
        && !x.is_empty()
        && !y.is_empty()
    {
        return x == y;
    }
    (step.input_tokens > 0 || step.output_tokens > 0 || step.cache_read_tokens > 0)
        && step.input_tokens == candidate.input_tokens
        && step.output_tokens == candidate.output_tokens
        && step.cache_read_tokens == candidate.cache_read_tokens
}

fn learn_model(meta: &WireGeneration, placeholders: &mut Placeholders) -> bool {
    let server = meta.response_model.as_deref();
    let model = meta.model.as_deref();
    let used = meta.usage.as_ref().and_then(|u| u.model.as_deref());
    let extra = meta.extra_model_enum.as_deref();
    let Some(resolved) = resolve_model(
        server,
        used.or(model),
        extra,
        meta.model_display_name.as_deref(),
        None,
    )
    .filter(|m| !m.is_empty() && !is_agy_placeholder_model(m)) else {
        return false;
    };
    let authoritative = response_model(server).is_some();
    let mut changed = false;
    for raw in [extra, model, used]
        .into_iter()
        .flatten()
        .filter(|v| is_agy_placeholder_model(v))
    {
        let key = trim_js(raw).to_ascii_uppercase();
        if let Some((old, trusted)) = placeholders.get(&key) {
            if *trusted || !authoritative {
                continue;
            }
            changed |= old != &resolved;
        } else {
            changed = true;
        }
        placeholders.insert(key, (resolved.clone(), authoritative));
    }
    changed
}

// ---------------------------------------------------------------------------
// Lock-free SQLite readiness, composite DB+WAL stat, and workspace URI decoding
// ---------------------------------------------------------------------------

fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => {
            let primary = ffi_err.extended_code & 0xff;
            primary == SQLITE_BUSY || primary == SQLITE_LOCKED
        }
        _ => false,
    }
}

fn is_sqlite_ready_for_read(db_path: &Path) -> bool {
    let Ok(info) = fs::metadata(db_path) else {
        return false;
    };
    if !info.is_file() || info.len() < SQLITE_MIN_BYTES {
        return false;
    }
    let journal_path = format!("{}-journal", db_path.to_string_lossy());
    if let Ok(journal) = fs::metadata(&journal_path)
        && journal.len() > 0
    {
        return false;
    }
    let Ok(mut file) = File::open(db_path) else {
        return false;
    };
    let mut header = [0u8; SQLITE_HEADER_BYTES];
    let mut total = 0usize;
    while total < SQLITE_HEADER_BYTES {
        match file.read(&mut header[total..]) {
            Ok(0) => return false,
            Ok(n) => total += n,
            Err(_) => return false,
        }
    }
    if &header[..16] != SQLITE_MAGIC {
        return false;
    }
    let write_version = header[18];
    let read_version = header[19];
    let page_count = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);
    let schema_cookie = u32::from_be_bytes([header[40], header[41], header[42], header[43]]);
    if page_count >= 2 && schema_cookie > 0 {
        return true;
    }
    if write_version == 2 && read_version == 2 {
        let wal_path = format!("{}-wal", db_path.to_string_lossy());
        if let Ok(wal) = fs::metadata(&wal_path) {
            return wal.len() > SQLITE_WAL_HEADER_BYTES;
        }
    }
    false
}

#[derive(Debug, Clone, Copy)]
struct SqliteWalStat {
    size: u64,
    mtime_ns: i128,
}

fn stat_sqlite_with_wal(db_path: &Path) -> std::io::Result<Option<SqliteWalStat>> {
    let db_meta = match fs::metadata(db_path) {
        Ok(m) => m,
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(err) => return Err(err),
    };
    if !db_meta.is_file() {
        return Ok(None);
    }
    let db_size = db_meta.len();
    let db_mtime = file_mtime_ns(&db_meta);

    let mut wal_size = 0u64;
    let mut wal_mtime = 0i128;
    let wal_path = format!("{}-wal", db_path.to_string_lossy());
    if let Ok(wal_meta) = fs::metadata(&wal_path)
        && wal_meta.is_file()
        && wal_meta.len() > 0
    {
        wal_size = wal_meta.len();
        wal_mtime = file_mtime_ns(&wal_meta);
    }

    Ok(Some(SqliteWalStat {
        size: db_size.saturating_add(wal_size),
        mtime_ns: if wal_mtime > db_mtime {
            wal_mtime
        } else {
            db_mtime
        },
    }))
}

fn with_agy_readonly<T, F>(db_file: &Path, mut run: F) -> Result<Option<T>, bool>
where
    F: FnMut(&Connection) -> rusqlite::Result<T>,
{
    if !is_sqlite_ready_for_read(db_file) {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    for attempt in 0..=AGY_SQLITE_RETRIES {
        let res = Connection::open_with_flags(db_file, flags).and_then(|conn| {
            conn.busy_timeout(Duration::from_millis(AGY_BUSY_TIMEOUT_MS))?;
            conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
            run(&conn)
        });
        match res {
            Ok(val) => return Ok(Some(val)),
            Err(err) if attempt < AGY_SQLITE_RETRIES && is_sqlite_busy(&err) => continue,
            Err(err) => return Err(is_sqlite_busy(&err)),
        }
    }
    Ok(None)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decode_workspace_uri(raw: &str, is_windows: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
        let after = &trimmed[7..];
        let slash = after.find('/')?;
        let host = &after[..slash];
        let raw_path = &after[slash..];
        let path_only = raw_path.split(['?', '#']).next().unwrap_or(raw_path);
        let mut pathname = percent_decode(path_only)?;
        if is_windows {
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return Some(format!("\\\\{host}{}", pathname.replace('/', "\\")));
            }
            let pb = pathname.as_bytes();
            if pb.len() >= 3 && pb[0] == b'/' && pb[1].is_ascii_alphabetic() && pb[2] == b':' {
                pathname.remove(0);
            }
            let out = pathname.replace('/', "\\");
            return (!out.is_empty()).then_some(out);
        }
        return (!pathname.is_empty()).then_some(pathname);
    }
    Some(trimmed.to_owned())
}

fn parse_workspace_uris(raw: &str, is_windows: bool) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || text.len() > MAX_WORKSPACE_URIS_BYTES {
        return None;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(text) {
        if let Some(arr) = parsed.as_array() {
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(decoded) = decode_workspace_uri(s, is_windows)
                {
                    return Some(decoded);
                }
            }
            return None;
        }
        if let Some(s) = parsed.as_str() {
            return decode_workspace_uri(s, is_windows);
        }
    }
    decode_workspace_uri(text, is_windows)
}

fn val_text(val: ValueRef<'_>) -> Option<String> {
    match val {
        ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec()).ok(),
        _ => None,
    }
}

fn val_trimmed_text(val: ValueRef<'_>) -> Option<String> {
    val_text(val).and_then(|s| {
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_owned())
    })
}

fn read_workspace_map(roots: &[ProductRoot], is_windows: bool) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for item in roots {
        let db_file = Path::new(&item.root).join("conversation_summaries.db");
        let Ok(Some(entries)) = with_agy_readonly(&db_file, |conn| {
            let mut next: HashMap<String, String> = HashMap::new();
            let mut parents: HashMap<String, String> = HashMap::new();

            let primary = conn.prepare(
                "SELECT conversation_id, workspace_uris, parent_conversation_id \
                 FROM conversation_summaries",
            );
            match primary {
                Ok(mut stmt) => {
                    let mut rows = stmt.query([])?;
                    while let Some(row) = rows.next()? {
                        let id = row
                            .get_ref(0)
                            .ok()
                            .and_then(val_trimmed_text)
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if id.is_empty() {
                            continue;
                        }
                        if !next.contains_key(&id)
                            && let Some(raw_uris) = row.get_ref(1).ok().and_then(val_text)
                            && let Some(project) = parse_workspace_uris(&raw_uris, is_windows)
                        {
                            next.insert(id.clone(), project);
                        }
                        if let Some(pid) = row
                            .get_ref(2)
                            .ok()
                            .and_then(val_trimmed_text)
                            .map(|s| s.to_ascii_lowercase())
                            && pid != id
                        {
                            parents.entry(id).or_insert(pid);
                        }
                    }
                }
                Err(_) => {
                    let mut stmt = conn.prepare(
                        "SELECT conversation_id, workspace_uris \
                         FROM conversation_summaries \
                         WHERE workspace_uris IS NOT NULL AND workspace_uris != ''",
                    )?;
                    let mut rows = stmt.query([])?;
                    while let Some(row) = rows.next()? {
                        let id = row
                            .get_ref(0)
                            .ok()
                            .and_then(val_trimmed_text)
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if id.is_empty() || next.contains_key(&id) {
                            continue;
                        }
                        if let Some(raw_uris) = row.get_ref(1).ok().and_then(val_text)
                            && let Some(project) = parse_workspace_uris(&raw_uris, is_windows)
                        {
                            next.insert(id, project);
                        }
                    }
                }
            }

            if let Ok(mut stmt) =
                conn.prepare("SELECT conversation_id, parent_id FROM conversation_parents")
                && let Ok(mut rows) = stmt.query([])
            {
                while let Ok(Some(row)) = rows.next() {
                    let id = row
                        .get_ref(0)
                        .ok()
                        .and_then(val_trimmed_text)
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    let pid = row
                        .get_ref(1)
                        .ok()
                        .and_then(val_trimmed_text)
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !id.is_empty() && !pid.is_empty() && pid != id {
                        parents.entry(id).or_insert(pid);
                    }
                }
            }

            let child_ids: Vec<String> = parents.keys().cloned().collect();
            for id in child_ids {
                if next.contains_key(&id) {
                    continue;
                }
                let mut visited = HashSet::new();
                visited.insert(id.clone());
                let mut cur = parents.get(&id).cloned();
                for _ in 0..MAX_WORKSPACE_INHERIT_DEPTH {
                    let Some(parent) = cur else {
                        break;
                    };
                    if visited.contains(&parent) {
                        break;
                    }
                    if let Some(inherited) = next.get(&parent).cloned() {
                        next.insert(id.clone(), inherited);
                        break;
                    }
                    visited.insert(parent.clone());
                    cur = parents.get(&parent).cloned();
                }
            }
            Ok(next)
        }) else {
            continue;
        };
        for (id, project) in entries {
            map.entry(id).or_insert(project);
        }
    }
    map
}

// ---------------------------------------------------------------------------
// Root & source discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct ProductRoot {
    pub(super) agent_id: String,
    pub(super) root: String,
}

fn parse_extra_gemini_bases(raw: Option<&str>, is_windows: bool) -> Vec<(String, String)> {
    let Some(text) = raw else {
        return Vec::new();
    };
    if text.len() > MAX_EXTRA_HOMES_JSON_BYTES {
        return Vec::new();
    }
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                out.push((
                    "antigravity".to_owned(),
                    join_platform(trimmed, ".gemini", is_windows),
                ));
            }
            continue;
        }
        if let Some(obj) = item.as_object() {
            let home = obj
                .get("home")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if home.is_empty() {
                continue;
            }
            let agent_id = obj
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("antigravity")
                .to_owned();
            out.push((agent_id, join_platform(home, ".gemini", is_windows)));
        }
    }
    out
}

pub(super) fn discover_antigravity_roots(
    agent_id: &str,
    parsed: &ParsedSettings,
    env: &ScanEnv,
) -> Vec<ProductRoot> {
    let is_windows = env.is_windows;
    let home = env.home.as_str();
    let primary_base = env
        .get("ANTIGRAVITY_GEMINI_DIR")
        .map(|s| resolve_against_home(home, s, is_windows))
        .unwrap_or_else(|| join_platform(home, ".gemini", is_windows));

    let mut bases: Vec<(String, String)> = vec![(agent_id.to_owned(), primary_base)];
    for added in &parsed.added_agents {
        if harness_of(&added.id) != "antigravity" {
            continue;
        }
        let dir = added.config_dir.trim();
        if dir.is_empty() {
            continue;
        }
        bases.push((
            added.id.clone(),
            join_platform(
                &resolve_against_home(home, dir, is_windows),
                ".gemini",
                is_windows,
            ),
        ));
    }
    bases.extend(parse_extra_gemini_bases(
        env.get(AGY_EXTRA_HOMES_ENV),
        is_windows,
    ));

    let mut raw_roots: Vec<ProductRoot> = Vec::new();
    for (owner, base) in &bases {
        for dir in AGY_APP_DATA_DIRS {
            raw_roots.push(ProductRoot {
                agent_id: owner.clone(),
                root: join_platform(base, dir, is_windows),
            });
        }
    }

    // Third-party isolated Antigravity ACP roots (e.g. T3 Code).
    let t3_home = env
        .get("T3CODE_HOME")
        .map(|v| resolve_against_home(home, v, is_windows))
        .unwrap_or_else(|| join_platform(home, ".t3", is_windows));
    let t3_agy_root = join_platform(
        &join_platform(
            &join_platform(&t3_home, "userdata", is_windows),
            "providers",
            is_windows,
        ),
        "antigravity",
        is_windows,
    );
    if let Ok(entries) = fs::read_dir(&t3_agy_root) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !may_be_dir(&ft) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let candidate = join_platform(
                &join_platform(&t3_agy_root, &name, is_windows),
                "antigravity-acp",
                is_windows,
            );
            if Path::new(&candidate).exists() {
                raw_roots.push(ProductRoot {
                    agent_id: agent_id.to_owned(),
                    root: candidate,
                });
            }
        }
    }

    // User-configured custom Antigravity scan paths.
    if let Some(extra_paths) = parsed.custom_log_paths.get(agent_id) {
        for raw in extra_paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resolved = resolve_against_home(home, trimmed, is_windows);
            let base = basename_platform(&resolved, is_windows).to_ascii_lowercase();
            if base == "conversations" || base == "brain" {
                raw_roots.push(ProductRoot {
                    agent_id: agent_id.to_owned(),
                    root: dirname_platform(&resolved, is_windows),
                });
                continue;
            }
            let has_conv =
                Path::new(&join_platform(&resolved, "conversations", is_windows)).exists();
            let has_brain = Path::new(&join_platform(&resolved, "brain", is_windows)).exists();
            if has_conv || has_brain {
                raw_roots.push(ProductRoot {
                    agent_id: agent_id.to_owned(),
                    root: resolved,
                });
                continue;
            }
            let mut matched_child = false;
            if let Ok(entries) = fs::read_dir(&resolved) {
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if !may_be_dir(&ft) {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let child = join_platform(&resolved, &name, is_windows);
                    if name.to_ascii_lowercase().starts_with("antigravity")
                        || Path::new(&join_platform(&child, "conversations", is_windows)).exists()
                        || Path::new(&join_platform(&child, "brain", is_windows)).exists()
                    {
                        raw_roots.push(ProductRoot {
                            agent_id: agent_id.to_owned(),
                            root: child,
                        });
                        matched_child = true;
                    }
                }
            }
            if !matched_child {
                raw_roots.push(ProductRoot {
                    agent_id: agent_id.to_owned(),
                    root: resolved,
                });
            }
        }
    }

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw_roots {
        let key = canonical_location_key(&item.root, home, is_windows);
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

pub(super) fn has_any_antigravity_source_dir(
    agent_id: &str,
    parsed: &ParsedSettings,
    env: &ScanEnv,
) -> bool {
    discover_antigravity_roots(agent_id, parsed, env)
        .iter()
        .any(|item| {
            let root = Path::new(&item.root);
            root.join("conversations").is_dir() || root.join("brain").is_dir()
        })
}

struct DiscoveredDb {
    agent_id: String,
    file: String,
    session_id: String,
    stat: SqliteWalStat,
}

struct DiscoveredTranscript {
    agent_id: String,
    file: String,
    session_id: String,
    size: u64,
    mtime_ns: i128,
}

fn discover_sources(
    roots: &[ProductRoot],
) -> (bool, bool, Vec<DiscoveredDb>, Vec<DiscoveredTranscript>) {
    let mut found_any_root = false;
    let mut had_error = false;
    let mut dbs = Vec::new();
    let mut transcripts = Vec::new();

    for item in roots {
        let conv_dir = Path::new(&item.root).join("conversations");
        match fs::read_dir(&conv_dir) {
            Ok(entries) => {
                found_any_root = true;
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_dir() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Some(stem) = name
                        .strip_suffix(".db")
                        .or_else(|| name.strip_suffix(".DB"))
                    else {
                        continue;
                    };
                    if !is_uuid_36(stem) {
                        continue;
                    }
                    let file_path = entry.path();
                    if !is_sqlite_ready_for_read(&file_path) {
                        continue;
                    }
                    if let Ok(Some(stat)) = stat_sqlite_with_wal(&file_path) {
                        dbs.push(DiscoveredDb {
                            agent_id: item.agent_id.clone(),
                            file: file_path.to_string_lossy().into_owned(),
                            session_id: stem.to_ascii_lowercase(),
                            stat,
                        });
                    }
                }
            }
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => {
                found_any_root = true;
                had_error = true;
            }
        }

        let brain_dir = Path::new(&item.root).join("brain");
        match fs::read_dir(&brain_dir) {
            Ok(entries) => {
                found_any_root = true;
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if !may_be_dir(&ft) {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !is_uuid_36(&name) {
                        continue;
                    }
                    let transcript_path = entry
                        .path()
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    let Ok(meta) = fs::metadata(&transcript_path) else {
                        continue;
                    };
                    if !meta.is_file() || meta.len() == 0 {
                        continue;
                    }
                    transcripts.push(DiscoveredTranscript {
                        agent_id: item.agent_id.clone(),
                        file: transcript_path.to_string_lossy().into_owned(),
                        session_id: name.to_ascii_lowercase(),
                        size: meta.len(),
                        mtime_ns: file_mtime_ns(&meta),
                    });
                }
            }
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => {
                found_any_root = true;
                had_error = true;
            }
        }
    }

    (found_any_root, had_error, dbs, transcripts)
}

// ---------------------------------------------------------------------------
// Step building with neighbor model inference
// ---------------------------------------------------------------------------

struct ExtractedStep {
    step_index: i64,
    at: i64,
    model: Option<String>,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
}

struct BuiltSteps {
    rows: Vec<UsageRowInput>,
    last_resolved_model: Option<String>,
    has_unresolved: bool,
    has_inferred_steps: bool,
}

fn build_step_rows(
    steps: Vec<ExtractedStep>,
    agent_id: &str,
    norm_cid: &str,
    project: Option<&str>,
    seed_prev_model: Option<String>,
) -> BuiltSteps {
    let mut models: Vec<Option<String>> = steps.iter().map(|s| s.model.clone()).collect();
    let mut has_unresolved = false;
    let mut has_inferred_steps = false;
    let mut last_resolved_model: Option<String> = None;

    let first_model = seed_prev_model
        .filter(|m| is_resolved_usage_model(Some(m)))
        .or_else(|| {
            models
                .iter()
                .find(|m| is_resolved_usage_model(m.as_deref()))
                .cloned()
                .flatten()
        });

    for model in &mut models {
        if is_resolved_usage_model(model.as_deref()) {
            last_resolved_model = model.clone();
            continue;
        }
        if let Some(m) = last_resolved_model.as_ref().or(first_model.as_ref()) {
            *model = Some(m.clone());
            has_inferred_steps = true;
            last_resolved_model = model.clone();
        } else {
            has_unresolved = true;
        }
    }

    let rows = steps
        .into_iter()
        .zip(models)
        .map(|(step, model)| UsageRowInput {
            key: format!("antigravity:{norm_cid}:{}", step.step_index),
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(norm_cid.to_owned()),
            project: project.map(str::to_owned),
            model: model.unwrap_or_default(),
            at: step.at,
            input: step.input,
            output: step.output,
            reasoning: None,
            cache_read: step.cache_read,
            cache_write: step.cache_write,
            cache_write_1h: 0,
            turn: 0,
            model_turn: None,
            cost: None,
            copied: false,
            usage_unknown: false,
        })
        .collect();

    BuiltSteps {
        rows,
        last_resolved_model,
        has_unresolved,
        has_inferred_steps,
    }
}

// ---------------------------------------------------------------------------
// Incremental conversation SQLite scan (`conversations/<uuid>.db`)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConvCursor {
    v: u8,
    last_step_idx: i64,
    step_count: i64,
    total_steps: i64,
    last_gen_idx: i64,
    gen_count: i64,
    last_resolved_model: Option<String>,
    #[serde(default)]
    placeholders: Placeholders,
    #[serde(default)]
    has_unresolved: bool,
    #[serde(default)]
    has_inferred_steps: bool,
    project: Option<String>,
}

struct ConvProgress {
    current: bool,
    has_steps: bool,
}

fn conversation_progress(raw: Option<&str>) -> Option<ConvProgress> {
    let val: Value = serde_json::from_str(raw?).ok()?;
    let obj = val.as_object()?;
    let v = obj.get("v")?.as_u64()?;
    if v != 1 && v != 2 {
        return None;
    }
    let count = if v == 2 {
        obj.get("totalSteps")?.as_i64()?
    } else {
        obj.get("stepCount")?.as_i64()?
    };
    if count < 0 {
        return None;
    }
    Some(ConvProgress {
        current: v == 2,
        has_steps: count > 0,
    })
}

struct ConvSnapshot {
    step_count: i64,
    last_step_idx: i64,
    gen_count: i64,
    last_gen_idx: i64,
    has_gen_table: bool,
}

impl ConvSnapshot {
    fn read(db: &Connection) -> rusqlite::Result<Self> {
        let (step_count, last_step_idx) = db.query_row(
            "SELECT count(*), coalesce(max(idx), -1) FROM steps WHERE metadata IS NOT NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let has_gen_table: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='gen_metadata' COLLATE NOCASE AND type IN ('table','view'))",
            [],
            |row| row.get(0),
        )?;
        let (gen_count, last_gen_idx) = if has_gen_table {
            db.query_row(
                "SELECT count(*), coalesce(max(idx), -1) FROM gen_metadata",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        } else {
            (0, -1)
        };
        Ok(Self {
            step_count,
            last_step_idx,
            gen_count,
            last_gen_idx,
            has_gen_table,
        })
    }

    fn can_append(&self, prev: &ConvCursor) -> bool {
        !prev.has_unresolved
            && prev.step_count >= 0
            && prev.gen_count >= 0
            && prev.v == 2
            && prev.total_steps >= prev.step_count
            && self.step_count >= prev.total_steps
            && self.last_step_idx >= prev.last_step_idx
            && self.gen_count >= prev.gen_count
            && self.last_gen_idx >= prev.last_gen_idx
            && (self.step_count > prev.step_count || self.last_step_idx == prev.last_step_idx)
            && (self.gen_count > prev.gen_count || self.last_gen_idx == prev.last_gen_idx)
    }
}

fn read_generation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<WireGeneration>> {
    Ok(row
        .get_ref(0)?
        .as_blob()
        .ok()
        .and_then(decode_wire_generation))
}

fn extract_conv_step(
    step: WireStep,
    candidate: Option<&WireGeneration>,
    hints: &Placeholders,
    fallback_at: i64,
) -> Option<ExtractedStep> {
    let usage = step.model_usage?;
    if usage.input_tokens == 0 && usage.output_tokens == 0 && usage.cache_read_tokens == 0 {
        return None;
    }
    let matched = candidate.filter(|g| {
        g.usage
            .as_ref()
            .is_some_and(|u| agy_usage_matches(&usage, u))
    });
    let model = resolve_model(
        matched.and_then(|m| m.response_model.as_deref()),
        usage
            .model
            .as_deref()
            .or(step.generator_model.as_deref())
            .or_else(|| matched.and_then(|m| m.model.as_deref())),
        matched.and_then(|m| m.extra_model_enum.as_deref()),
        matched.and_then(|m| m.model_display_name.as_deref()),
        Some(hints),
    )
    .filter(|m| !m.is_empty())
    .map(|m| normalize_model(&m));
    Some(ExtractedStep {
        step_index: i64::from(step.step_index),
        at: step
            .finished_generating_at_ms
            .or(step.completed_at_ms)
            .or(step.created_at_ms)
            .unwrap_or(fallback_at),
        model,
        input: usage.input_tokens,
        output: usage.output_tokens,
        cache_read: usage.cache_read_tokens,
        cache_write: 0,
    })
}

#[derive(Clone, Copy)]
struct StepMark {
    idx: i64,
    count: i64,
    used: usize,
}

struct ConvScanResult {
    rows: Vec<UsageRowInput>,
    state: String,
    has_steps: bool,
}

fn scan_conv_pass(
    db: &Connection,
    agent_id: &str,
    session_id: &str,
    project: Option<&str>,
    fallback_at: i64,
    snapshot: &ConvSnapshot,
    previous: Option<ConvCursor>,
) -> rusqlite::Result<Option<ConvScanResult>> {
    let incremental = previous.is_some();
    let mut cursor = previous.unwrap_or_else(|| ConvCursor {
        v: 2,
        last_step_idx: -1,
        last_gen_idx: -1,
        project: project.map(str::to_owned),
        ..Default::default()
    });
    let mut gens: HashMap<i64, Option<WireGeneration>> = HashMap::new();
    if snapshot.has_gen_table && snapshot.gen_count > cursor.gen_count {
        let mut query =
            db.prepare("SELECT data, idx FROM gen_metadata WHERE idx > ? ORDER BY idx")?;
        let mut rows = query.query([cursor.last_gen_idx])?;
        let mut count = cursor.gen_count;
        while let Some(row) = rows.next()? {
            count += 1;
            if let Some(meta) = read_generation_row(row)? {
                if learn_model(&meta, &mut cursor.placeholders) && cursor.has_inferred_steps {
                    return Ok(None);
                }
                let idx: i64 = row.get(1)?;
                gens.insert(idx, Some(meta));
            }
        }
        if incremental && count != snapshot.gen_count {
            return Ok(None);
        }
    }

    let mut steps = Vec::new();
    let mut mark = StepMark {
        idx: cursor.last_step_idx,
        count: cursor.step_count,
        used: 0,
    };
    let mut waiting = VecDeque::<StepMark>::new();
    let mut missing_gen = false;

    let has_type: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('steps') WHERE name='step_type' COLLATE NOCASE)",
        [],
        |row| row.get(0),
    )?;
    let mut query = db.prepare(if has_type {
        "SELECT idx, metadata, step_type FROM steps WHERE idx > ? AND metadata IS NOT NULL ORDER BY idx"
    } else {
        "SELECT idx, metadata, NULL FROM steps WHERE idx > ? AND metadata IS NOT NULL ORDER BY idx"
    })?;
    let mut rows = query.query([cursor.last_step_idx])?;
    while let Some(row) = rows.next()? {
        let before = mark;
        mark.idx = row.get(0)?;
        mark.count += 1;
        while waiting
            .front()
            .is_some_and(|first| mark.count - first.count > MAX_REREAD_STEPS)
        {
            waiting.pop_front();
        }
        let Ok(raw) = row.get_ref(1)?.as_blob() else {
            continue;
        };
        let fallback_idx = u32::try_from(mark.idx).unwrap_or(0);
        let decoded = decode_wire_step(raw, fallback_idx);
        if decoded
            .origin_cascade_id
            .as_deref()
            .is_some_and(|id| id != session_id)
        {
            continue;
        }
        if !decoded.model_usage.as_ref().is_some_and(|usage| {
            usage.input_tokens > 0 || usage.output_tokens > 0 || usage.cache_read_tokens > 0
        }) {
            // PLANNER_RESPONSE (15) and CHECKPOINT (23) may receive usage later.
            if matches!(row.get_ref(2)?.as_i64(), Ok(15 | 23)) {
                waiting.push_back(before);
            }
            continue;
        }
        let idx = i64::from(decoded.gen_metadata_idx.unwrap_or(0));
        if snapshot.has_gen_table
            && incremental
            && idx <= cursor.last_gen_idx
            && let std::collections::hash_map::Entry::Vacant(entry) = gens.entry(idx)
        {
            let meta = db
                .prepare_cached("SELECT data FROM gen_metadata WHERE idx=?")?
                .query_row(params![idx], read_generation_row)
                .optional()?
                .flatten();
            entry.insert(meta);
        }
        let candidate = gens.get(&idx).and_then(Option::as_ref);
        let pending =
            candidate.is_none() && (decoded.gen_metadata_idx.is_some() || snapshot.gen_count == 0);
        if let Some(input) =
            extract_conv_step(decoded, candidate, &cursor.placeholders, fallback_at)
        {
            if input.at <= fallback_at.saturating_sub(STOPPED_AFTER_MS) {
                waiting.clear();
            }
            mark.used += 1;
            missing_gen |= pending;
            steps.push(input);
        }
    }
    if incremental && mark.count != snapshot.step_count {
        return Ok(None);
    }

    let built = build_step_rows(
        steps,
        agent_id,
        session_id,
        project,
        cursor.last_resolved_model.clone(),
    );
    let resume = waiting.front().copied().unwrap_or(mark);
    cursor.step_count = resume.count;
    cursor.total_steps = snapshot.step_count;
    cursor.gen_count = snapshot.gen_count;
    cursor.last_step_idx = resume.idx;
    cursor.last_gen_idx = snapshot.last_gen_idx;
    if let Some(row) = built
        .rows
        .iter()
        .take(resume.used)
        .rev()
        .find(|row| !row.model.is_empty() && !is_agy_placeholder_model(&row.model))
    {
        cursor.last_resolved_model = Some(row.model.clone());
    }
    cursor.has_unresolved = missing_gen || built.has_unresolved;
    cursor.has_inferred_steps |= built.has_inferred_steps;
    let state = serde_json::to_string(&cursor)
        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
    Ok(Some(ConvScanResult {
        rows: built.rows,
        state,
        has_steps: snapshot.step_count > 0,
    }))
}

fn read_conversation_db(
    file: &str,
    agent_id: &str,
    session_id: &str,
    project: Option<&str>,
    fallback_at: i64,
    previous_state: Option<&str>,
) -> Result<Option<ConvScanResult>, bool> {
    with_agy_readonly(Path::new(file), |db| {
        let tx = db.unchecked_transaction()?;
        let snapshot = ConvSnapshot::read(&tx)?;
        let prev = previous_state
            .and_then(|raw| serde_json::from_str::<ConvCursor>(raw).ok())
            .filter(|c| c.project.as_deref() == project && snapshot.can_append(c));
        let result = match scan_conv_pass(
            &tx,
            agent_id,
            session_id,
            project,
            fallback_at,
            &snapshot,
            prev,
        )? {
            Some(result) => result,
            None => scan_conv_pass(
                &tx,
                agent_id,
                session_id,
                project,
                fallback_at,
                &snapshot,
                None,
            )?
            .ok_or(rusqlite::Error::InvalidQuery)?,
        };
        tx.commit()?;
        Ok(result)
    })
}

// ---------------------------------------------------------------------------
// `transcript.jsonl` fallback scanner (uses `StreamSummary.resumed`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptCursorState {
    v: u8,
    next_line_index: i64,
    last_resolved_model: Option<String>,
    has_unresolved: bool,
}

fn parse_transcript_cursor_state(raw: Option<&str>) -> Option<TranscriptCursorState> {
    let val: Value = serde_json::from_str(raw?).ok()?;
    let obj = val.as_object()?;
    if obj.get("v")?.as_u64()? != 1 {
        return None;
    }
    let next_line_index = obj.get("nextLineIndex")?.as_i64()?;
    if next_line_index < 0 {
        return None;
    }
    let last_resolved_model = match obj.get("lastResolvedModel") {
        Some(Value::Null) | None => None,
        Some(Value::String(s)) => is_resolved_usage_model(Some(s)).then(|| s.clone()),
        _ => return None,
    };
    Some(TranscriptCursorState {
        v: 1,
        next_line_index,
        last_resolved_model,
        has_unresolved: obj.get("hasUnresolved").and_then(Value::as_bool) == Some(true),
    })
}

#[derive(Deserialize)]
struct TranscriptLine {
    origin_cascade_id: Option<Value>,
    input_tokens: Option<Value>,
    output_tokens: Option<Value>,
    cache_read_tokens: Option<Value>,
    cache_write_tokens: Option<Value>,
    cache_creation_tokens: Option<Value>,
    step_index: Option<Value>,
    response_model: Option<Value>,
    model: Option<Value>,
    model_display_name: Option<Value>,
    created_at: Option<Value>,
}

fn non_neg_trunc_i64(value: Option<&Value>) -> i64 {
    let Some(Value::Number(num)) = value else {
        return 0;
    };
    let Some(f) = num.as_f64() else {
        return 0;
    };
    if f.is_finite() && f > 0.0 {
        f.trunc().min(MAX_SAFE_OFFSET as f64) as i64
    } else {
        0
    }
}

struct TranscriptScan {
    steps: Vec<ExtractedStep>,
    next_line_index: i64,
    size: u64,
    mtime_ns: i128,
    offset: u64,
    tail: Option<u32>,
    resumed: bool,
}

fn scan_transcript_file(
    path: &str,
    norm_cid: &str,
    check: Option<CursorCheck>,
    initial_line_index: i64,
) -> std::io::Result<TranscriptScan> {
    let finder = Finder::new(b"_tokens\"");
    let mut fallback_at_ms = 0i64;
    let mut line_index = 0i64;
    let mut steps = Vec::new();

    let summary = stream_log_lines(
        Path::new(path),
        check,
        DEFAULT_MAX_INFLATED,
        |ev| match ev {
            StreamEvent::Start { meta, resumed } => {
                fallback_at_ms = meta.fallback_at_ms;
                steps.clear();
                line_index = if resumed { initial_line_index } else { 0 };
            }
            StreamEvent::Line { bytes: line, .. } => {
                if finder.find(line).is_none() {
                    return;
                }
                let Some(record) = parse_json_line::<TranscriptLine>(line) else {
                    return;
                };
                if let Some(Value::String(origin)) = record.origin_cascade_id.as_ref() {
                    let trimmed = origin.trim();
                    if !trimmed.is_empty() && trimmed.to_lowercase() != norm_cid {
                        return;
                    }
                }
                let input = non_neg_trunc_i64(record.input_tokens.as_ref());
                let output = non_neg_trunc_i64(record.output_tokens.as_ref());
                let cache_read = non_neg_trunc_i64(record.cache_read_tokens.as_ref());
                let cw_primary = non_neg_trunc_i64(record.cache_write_tokens.as_ref());
                let cache_write = if cw_primary > 0 {
                    cw_primary
                } else {
                    non_neg_trunc_i64(record.cache_creation_tokens.as_ref())
                };
                if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
                    return;
                }
                let step_index: i64 = if let Some(Value::Number(n)) = record.step_index.as_ref()
                    && let Some(f) = n.as_f64()
                    && f.is_finite()
                {
                    let idx = f.trunc() as i64;
                    if idx >= 0 && (idx as u64) < MAX_SAFE_OFFSET {
                        line_index = line_index.max(idx + 1);
                    }
                    idx
                } else {
                    let idx = line_index;
                    line_index = line_index.saturating_add(1);
                    idx
                };
                let at = record
                    .created_at
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms)
                    .unwrap_or(fallback_at_ms);
                steps.push(ExtractedStep {
                    step_index,
                    at,
                    model: transcript_model(
                        record.response_model.as_ref().and_then(Value::as_str),
                        record.model.as_ref().and_then(Value::as_str),
                        record.model_display_name.as_ref().and_then(Value::as_str),
                    ),
                    input,
                    output,
                    cache_read,
                    cache_write,
                });
            }
            StreamEvent::IncompleteTail(_) => {}
        },
    )?;

    Ok(TranscriptScan {
        steps,
        next_line_index: line_index,
        size: summary.meta.size,
        mtime_ns: summary.meta.mtime_ns,
        offset: summary.offset,
        tail: summary.tail,
        resumed: summary.resumed,
    })
}

fn read_transcript_fallback(
    item: &DiscoveredTranscript,
    project: Option<&str>,
    cursor: Option<&FileCursor>,
) -> std::io::Result<(Vec<UsageRowInput>, FileCursorInput)> {
    let prev_state = cursor
        .filter(|c| c.offset > 0 && c.tail.is_some())
        .and_then(|c| parse_transcript_cursor_state(c.state.as_deref()));
    let check = match (cursor, prev_state.as_ref()) {
        (Some(c), Some(_)) if c.offset > 0 => c.tail.map(|tail| CursorCheck {
            offset: c.offset,
            tail,
        }),
        _ => None,
    };
    let initial_idx = prev_state.as_ref().map(|s| s.next_line_index).unwrap_or(0);
    let read = scan_transcript_file(&item.file, &item.session_id, check, initial_idx)?;
    let resumed = check.is_some() && read.resumed && prev_state.is_some();
    let seed_prev_model = if resumed {
        prev_state
            .as_ref()
            .and_then(|s| s.last_resolved_model.clone())
    } else {
        None
    };
    let prev_has_unresolved = resumed && prev_state.as_ref().is_some_and(|s| s.has_unresolved);

    let mut built = build_step_rows(
        read.steps,
        &item.agent_id,
        &item.session_id,
        project,
        seed_prev_model.clone(),
    );
    let mut next_line_index = read.next_line_index;
    let mut offset = read.offset;
    let mut tail = read.tail;
    let mut size = read.size;
    let mut mtime_ns = read.mtime_ns;
    let newly_resolved = built.last_resolved_model.is_some();
    let mut last_resolved_model = built.last_resolved_model.or(seed_prev_model);
    let mut has_unresolved = prev_has_unresolved || built.has_unresolved;

    // Backfill earlier unresolved steps when a later incremental chunk yields a resolved model.
    if resumed && prev_has_unresolved && newly_resolved {
        let full = scan_transcript_file(&item.file, &item.session_id, None, 0)?;
        built = build_step_rows(full.steps, &item.agent_id, &item.session_id, project, None);
        next_line_index = full.next_line_index;
        offset = full.offset;
        tail = full.tail;
        size = full.size;
        mtime_ns = full.mtime_ns;
        last_resolved_model = built.last_resolved_model;
        has_unresolved = built.has_unresolved;
    }

    let next_state = TranscriptCursorState {
        v: 1,
        next_line_index,
        last_resolved_model,
        has_unresolved,
    };
    Ok((
        built.rows,
        FileCursorInput {
            id: item.file.clone(),
            agent_id: item.agent_id.clone(),
            size,
            mtime_ns,
            offset,
            tail,
            state: serde_json::to_string(&next_state).ok(),
        },
    ))
}

// ---------------------------------------------------------------------------
// Top-level scanner entry point
// ---------------------------------------------------------------------------

/// Scans Antigravity local conversation SQLite DBs and `transcript.jsonl` fallbacks.
/// Returns `(found_any_root, had_error)`.
pub(super) fn scan_antigravity(
    store: &mut UsageStore,
    agent_id: &str,
    parsed: &ParsedSettings,
    env: &ScanEnv,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let roots = discover_antigravity_roots(agent_id, parsed, env);
    let (found_any_root, mut had_error, dbs, transcripts) = discover_sources(&roots);
    if !found_any_root {
        return Ok((false, had_error));
    }

    let mut pending_dbs: Vec<(DiscoveredDb, Option<FileCursor>)> = Vec::new();
    let mut db_sessions_with_usage: HashSet<String> = HashSet::new();

    for entry in dbs {
        let stored = store.cursor(&entry.file)?;
        let effective = stored.filter(|c| c.agent_id == entry.agent_id);
        let progress = conversation_progress(effective.as_ref().and_then(|c| c.state.as_deref()));
        if progress.as_ref().is_some_and(|p| p.current)
            && effective
                .as_ref()
                .is_some_and(|c| c.unchanged(entry.stat.size, entry.stat.mtime_ns))
        {
            if progress.is_some_and(|p| p.has_steps) {
                db_sessions_with_usage.insert(entry.session_id);
            }
            continue;
        }
        pending_dbs.push((entry, effective));
    }

    let mut workspaces: Option<HashMap<String, String>> = None;
    if !pending_dbs.is_empty() {
        workspaces = Some(read_workspace_map(&roots, env.is_windows));
        for (item, cursor) in pending_dbs {
            let project = workspaces
                .as_ref()
                .and_then(|m| m.get(&item.session_id))
                .map(String::as_str);
            let fallback_at = (item.stat.mtime_ns / 1_000_000) as i64;
            match read_conversation_db(
                &item.file,
                &item.agent_id,
                &item.session_id,
                project,
                fallback_at,
                cursor.as_ref().and_then(|c| c.state.as_deref()),
            ) {
                Ok(Some(read)) => {
                    if read.has_steps {
                        db_sessions_with_usage.insert(item.session_id);
                    }
                    let next_cursor = FileCursorInput {
                        id: item.file,
                        agent_id: item.agent_id,
                        size: item.stat.size,
                        mtime_ns: item.stat.mtime_ns,
                        offset: item.stat.size,
                        tail: None,
                        state: Some(read.state),
                    };
                    store.write_batch(&read.rows, Some(&next_cursor), None, now_ms)?;
                }
                Ok(None) => {
                    if conversation_progress(cursor.as_ref().and_then(|c| c.state.as_deref()))
                        .is_some_and(|p| p.has_steps)
                    {
                        db_sessions_with_usage.insert(item.session_id);
                    }
                }
                Err(busy) => {
                    if !busy {
                        had_error = true;
                    }
                    if conversation_progress(cursor.as_ref().and_then(|c| c.state.as_deref()))
                        .is_some_and(|p| p.has_steps)
                    {
                        db_sessions_with_usage.insert(item.session_id);
                    }
                }
            }
        }
    }

    let mut pending_transcripts: Vec<(DiscoveredTranscript, Option<FileCursor>)> = Vec::new();
    for entry in transcripts {
        if db_sessions_with_usage.contains(&entry.session_id) {
            continue;
        }
        let stored = store.cursor(&entry.file)?;
        let effective = stored.filter(|c| c.agent_id == entry.agent_id);
        let prev_state =
            parse_transcript_cursor_state(effective.as_ref().and_then(|c| c.state.as_deref()));
        if effective
            .as_ref()
            .is_some_and(|c| c.unchanged(entry.size, entry.mtime_ns))
            && prev_state.is_some()
        {
            continue;
        }
        pending_transcripts.push((entry, effective));
    }

    if !pending_transcripts.is_empty() {
        let ws = workspaces.get_or_insert_with(|| read_workspace_map(&roots, env.is_windows));
        for (item, cursor) in pending_transcripts {
            let project = ws.get(&item.session_id).map(String::as_str);
            match read_transcript_fallback(&item, project, cursor.as_ref()) {
                Ok((rows, next_cursor)) => {
                    store.write_batch(&rows, Some(&next_cursor), None, now_ms)?;
                }
                Err(_) => {
                    had_error = true;
                }
            }
        }
    }

    Ok((true, had_error))
}
