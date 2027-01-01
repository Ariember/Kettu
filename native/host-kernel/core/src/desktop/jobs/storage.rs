//! Safe filesystem, atomic JSON persistence, SQLite access, and shared
//! validation helpers for the local desktop `"tasks"` and `"inbox"` services.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Map, Value};
use tempfile::NamedTempFile;

use crate::desktop::agents::catalog::{harness_of, is_agent_id};

pub(crate) const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_SMALL_JSON_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_THREADS_DB_VERSION: i64 = 20;
pub(crate) const EXPECTED_THREADS_DB_VERSION: i64 = 20;
pub(crate) const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;

const SQLITE_READ_BUSY_MS: u64 = 250;
const SQLITE_WRITE_BUSY_MS: u64 = 500;

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(crate) fn canonical_profile_key(profile: &Path) -> PathBuf {
    fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf())
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(crate) fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("invalid_path");
    }
    if profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("invalid_path");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

pub(crate) fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

/// Resolves `parts` beneath `profile` while refusing symlinks/reparse points at every step.
/// Returns `Ok(None)` if any component is missing.
pub(crate) fn resolve_safe_path(
    profile: &Path,
    parts: &[&str],
    expect_dir: bool,
) -> Result<Option<PathBuf>, &'static str> {
    if parts.is_empty() {
        return Err("invalid_path");
    }
    if !validate_profile_dir(profile)? {
        return Ok(None);
    }
    let mut cur = profile.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        if !is_safe_segment(part) {
            return Err("invalid_path");
        }
        cur.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if is_last {
                    if expect_dir && !meta.is_dir() {
                        return Err("request_failed");
                    }
                    if !expect_dir && !meta.is_file() {
                        return Err("request_failed");
                    }
                } else if !meta.is_dir() {
                    return Err("request_failed");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(Some(cur))
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) {
        return Err("operation_restricted");
    }
    if !lstat_meta.is_file() {
        return Err("request_failed");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| "request_failed")?;
    let opened_meta = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&opened_meta) {
        return Err("operation_restricted");
    }
    if !opened_meta.is_file() {
        return Err("request_failed");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err("operation_restricted");
        }
    }
    Ok(file)
}

pub(crate) fn read_safe_bytes(
    profile: &Path,
    parts: &[&str],
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, &'static str> {
    let Some(path) = resolve_safe_path(profile, parts, false)? else {
        return Ok(None);
    };
    let meta = fs::symlink_metadata(&path).map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    if !meta.is_file() || meta.len() > max_bytes {
        return Err("request_failed");
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity(meta.len().min(65_536) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() as u64 > max_bytes {
        return Err("request_failed");
    }
    Ok(Some(buf))
}

pub(crate) fn read_safe_json(
    profile: &Path,
    parts: &[&str],
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
    let Some(buf) = read_safe_bytes(profile, parts, max_bytes)? else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_slice(&buf).map_err(|_| "request_failed")?;
    Ok(Some(parsed))
}

/// Rejects symlinks and fails closed whenever pending startup recovery or
/// project-move markers indicate the profile is busy.
pub(crate) fn check_profile_ready(profile: &Path) -> Result<bool, &'static str> {
    if !validate_profile_dir(profile)? {
        return Ok(false);
    }
    for marker in [
        &["update-resume.json"][..],
        &["state", "project-move"][..],
        &["state", "project-move-request.json"][..],
    ] {
        let mut cur = profile.to_path_buf();
        let mut missing = false;
        for (idx, part) in marker.iter().enumerate() {
            cur.push(part);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if is_symlink_or_reparse(&meta) {
                        return Err("operation_restricted");
                    }
                    if idx + 1 == marker.len() {
                        return Err("profile_busy");
                    }
                    if !meta.is_dir() {
                        return Err("request_failed");
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    missing = true;
                    break;
                }
                Err(_) => return Err("request_failed"),
            }
        }
        if !missing {
            return Err("profile_busy");
        }
    }
    Ok(true)
}

fn write_bytes_atomic(
    profile: &Path,
    parts: &[&str],
    bytes: &[u8],
    restrict_mode: bool,
) -> Result<(), &'static str> {
    if parts.is_empty() {
        return Err("request_failed");
    }
    if !validate_profile_dir(profile)? {
        return Err("request_failed");
    }
    let mut cur = profile.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        if !is_safe_segment(part) {
            return Err("request_failed");
        }
        cur.push(part);
        let is_last = idx + 1 == parts.len();
        if is_last {
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if is_symlink_or_reparse(&meta) {
                        return Err("operation_restricted");
                    }
                    if !meta.is_file() {
                        return Err("request_failed");
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err("request_failed"),
            }
        } else {
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if is_symlink_or_reparse(&meta) {
                        return Err("operation_restricted");
                    }
                    if !meta.is_dir() {
                        return Err("request_failed");
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    fs::create_dir(&cur).map_err(|_| "request_failed")?;
                }
                Err(_) => return Err("request_failed"),
            }
        }
    }

    let parent = cur.parent().ok_or("request_failed")?;
    let mut tmp = NamedTempFile::new_in(parent).map_err(|_| "request_failed")?;
    #[cfg(unix)]
    if restrict_mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = restrict_mode;
    tmp.write_all(bytes).map_err(|_| "request_failed")?;
    tmp.as_file().sync_all().map_err(|_| "request_failed")?;
    tmp.persist(&cur).map_err(|_| "request_failed")?;
    Ok(())
}

/// Atomically writes a pretty-printed JSON document (`2`-space indent + trailing `\n`),
/// matching `JsonFile` in `src/agent-host/storage.ts`.
pub(crate) fn write_json_atomic(
    profile: &Path,
    parts: &[&str],
    value: &Value,
) -> Result<(), &'static str> {
    let mut serialized = serde_json::to_string_pretty(value).map_err(|_| "request_failed")?;
    serialized.push('\n');
    write_bytes_atomic(profile, parts, serialized.as_bytes(), false)
}

/// Atomically writes compact JSON (`0o600` on Unix), matching `overview-layout.json`.
pub(crate) fn write_compact_json_atomic(
    profile: &Path,
    parts: &[&str],
    value: &Value,
) -> Result<(), &'static str> {
    let serialized = serde_json::to_string(value).map_err(|_| "request_failed")?;
    write_bytes_atomic(profile, parts, serialized.as_bytes(), true)
}

// ---------------------------------------------------------------------------
// SQLite helpers for state/threads.db
// ---------------------------------------------------------------------------

fn validate_sqlite_sidecars(path: &Path) -> Result<(), &'static str> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::symlink_metadata(&sidecar) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if !meta.is_file() {
                    return Err("request_failed");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(())
}

pub(crate) fn open_threads_readonly(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some(path) = resolve_safe_path(profile, &["state", "threads.db"], false)? else {
        return Ok(None);
    };
    validate_sqlite_sidecars(&path)?;
    let conn = crate::desktop::read_database(&path).map_err(|_| "request_failed")?;
    conn.busy_timeout(Duration::from_millis(SQLITE_READ_BUSY_MS))
        .map_err(|_| "request_failed")?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| "request_failed")?;
    if !(0..=MAX_THREADS_DB_VERSION).contains(&version) {
        return Err("request_failed");
    }
    Ok(Some(conn))
}

/// Opens an existing `state/threads.db` read-write without creating or migrating it.
/// Fails closed if symlinks exist or `user_version != 20`.
pub(crate) fn open_threads_readwrite(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some(path) = resolve_safe_path(profile, &["state", "threads.db"], false)? else {
        return Ok(None);
    };
    validate_sqlite_sidecars(&path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&path, flags).map_err(|_| "request_failed")?;
    conn.busy_timeout(Duration::from_millis(SQLITE_WRITE_BUSY_MS))
        .map_err(|_| "request_failed")?;
    conn.execute_batch("PRAGMA trusted_schema = OFF;")
        .map_err(|_| "request_failed")?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| "request_failed")?;
    if version != EXPECTED_THREADS_DB_VERSION {
        return Err("request_failed");
    }
    Ok(Some(conn))
}

pub(crate) fn sqlite_table_exists(conn: &Connection, table: &str) -> Result<bool, &'static str> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            rusqlite::params![table],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    Ok(found.is_some())
}

pub(crate) fn sqlite_column_exists(
    conn: &Connection,
    table: &str,
    column: &str,
) -> Result<bool, &'static str> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma).map_err(|_| "request_failed")?;
    let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let name: String = row.get(1).map_err(|_| "request_failed")?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------
// Shared string, numeric, URL, path, and agent validators
// ---------------------------------------------------------------------------

pub(crate) fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

pub(crate) fn has_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

pub(crate) fn has_forbidden_multiline_chars(value: &str) -> bool {
    value.chars().any(|ch| {
        matches!(
            ch as u32,
            0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f
        )
    })
}

pub(crate) fn check_allowed_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.iter().any(|k| k == key) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

pub(crate) fn json_safe_non_neg_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return (0..=MAX_SAFE_INT).contains(&n).then_some(n);
    }
    if let Some(u) = value.as_u64() {
        return (u <= MAX_SAFE_INT as u64).then_some(u as i64);
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f >= 0.0
        && f <= MAX_SAFE_INT as f64
    {
        return Some(f as i64);
    }
    None
}

pub(crate) fn json_safe_pos_i64(value: &Value) -> Option<i64> {
    json_safe_non_neg_i64(value).filter(|&n| n >= 1)
}

pub(crate) fn json_finite_non_neg_f64(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_i64() {
        return (n >= 0).then_some(n as f64);
    }
    if let Some(u) = value.as_u64() {
        return Some(u as f64);
    }
    value.as_f64().filter(|f| f.is_finite() && *f >= 0.0)
}

pub(crate) fn truncate_utf16_ellipsis(value: &str, max_len: usize) -> String {
    if utf16_len(value) <= max_len {
        return value.to_owned();
    }
    if max_len == 0 {
        return String::new();
    }
    let budget = max_len.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in value.chars() {
        let width = ch.len_utf16();
        if used + width > budget {
            break;
        }
        out.push(ch);
        used += width;
    }
    out.push('\u{2026}');
    out
}

pub(crate) fn cut_text_utf16(value: &str, max_len: usize) -> String {
    if utf16_len(value) <= max_len {
        return value.to_owned();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in value.chars() {
        let width = ch.len_utf16();
        if used + width > max_len {
            break;
        }
        out.push(ch);
        used += width;
    }
    out
}

/// Validates an `http://` or `https://` URL with non-empty host, bounded length,
/// no control characters or internal whitespace, and no embedded credentials.
pub(crate) fn sanitize_http_url_no_creds(raw: &str, max_len: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || utf16_len(trimmed) > max_len
        || has_control_chars(trimmed)
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }
    let rest = if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        &trimmed[7..]
    } else if trimmed.len() >= 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        &trimmed[8..]
    } else {
        return None;
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let ipv6 = &after_open[..close];
        if ipv6.is_empty() {
            return None;
        }
        let trailing = &after_open[close + 1..];
        if !trailing.is_empty() {
            let port = trailing.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            if port.parse::<u16>().is_err() {
                return None;
            }
        }
        ipv6
    } else if let Some((h, port)) = authority.rsplit_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if port.parse::<u16>().is_err() {
            return None;
        }
        h
    } else {
        authority
    };
    if host.is_empty() || host.contains(':') {
        return None;
    }
    Some(trimmed.to_owned())
}

pub(crate) fn folder_basename(project_path: &str) -> String {
    let trimmed = project_path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return project_path.to_owned();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(sep) => {
            let base = &trimmed[sep + 1..];
            if base.is_empty() {
                trimmed.to_owned()
            } else {
                base.to_owned()
            }
        }
        None => trimmed.to_owned(),
    }
}

pub(crate) fn is_fake_agent(agent_id: Option<&str>, harness: Option<&str>) -> bool {
    if harness == Some("fake-agent") {
        return true;
    }
    agent_id.is_some_and(|id| is_agent_id(id) && harness_of(id) == "fake-agent")
}

pub(crate) fn can_run_workflow_steps(agent_id: &str) -> bool {
    is_agent_id(agent_id) && harness_of(agent_id) != "external"
}

pub(crate) fn is_workflow_permission_mode(value: &str) -> bool {
    matches!(value, "ask" | "accept-edits" | "auto" | "full-access")
}

pub(crate) fn same_workspace_path(a: &str, b: &str) -> bool {
    let norm = |raw: &str| -> String {
        let s = if cfg!(windows) {
            raw.replace('/', "\\")
        } else {
            raw.to_owned()
        };
        let trimmed = s.trim_end_matches(['/', '\\']);
        let kept = if trimmed.is_empty() {
            s.as_str()
        } else if cfg!(windows) && trimmed.len() == 2 && trimmed.ends_with(':') {
            &s[..3.min(s.len())]
        } else {
            trimmed
        };
        if cfg!(windows) {
            kept.to_lowercase()
        } else {
            kept.to_owned()
        }
    };
    norm(a) == norm(b)
}

// ---------------------------------------------------------------------------
// Profile snapshots (projects.json, sessions.json, running-sessions.json)
// ---------------------------------------------------------------------------

pub(crate) fn load_authorized_projects(
    profile: &Path,
    explicit: Option<&[(String, String)]>,
) -> Result<Vec<String>, &'static str> {
    if let Some(list) = explicit {
        return Ok(list.iter().map(|(path, _)| path.clone()).collect());
    }
    let Some(raw) = read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)? else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err("request_failed");
    }
    let Some(projects) = obj.get("projects").and_then(Value::as_array) else {
        return Err("request_failed");
    };
    let mut out = Vec::new();
    for entry in projects {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        if let Some(path) = rec
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(path.to_owned());
        }
    }
    Ok(out)
}

pub(crate) fn resolve_authorized_project(authorized: &[String], raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    authorized
        .iter()
        .find(|known| same_workspace_path(known, trimmed))
        .cloned()
}

#[derive(Clone, Debug)]
pub(crate) struct SessionRecord {
    pub(crate) id: String,
    pub(crate) agent_id: String,
    pub(crate) title: Option<String>,
    pub(crate) parent_id: Option<String>,
    pub(crate) origin: Option<String>,
    pub(crate) updated_at: i64,
    pub(crate) archived_at: Option<i64>,
    pub(crate) unread: bool,
    pub(crate) manual_unread: bool,
    pub(crate) task_id: Option<String>,
    pub(crate) step_id: Option<String>,
    pub(crate) round_id: Option<String>,
    pub(crate) bot_id: Option<String>,
    pub(crate) routine_id: Option<String>,
    pub(crate) last_turn_reason: Option<String>,
    pub(crate) last_turn_ended_at: Option<i64>,
    pub(crate) pull_requests: Vec<String>,
}

impl SessionRecord {
    pub(crate) fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }

    pub(crate) fn is_subagent(&self) -> bool {
        self.parent_id.is_some() || self.origin.as_deref() == Some("subagent")
    }

    pub(crate) fn sender_key(&self) -> (&'static str, &str) {
        if let Some(routine_id) = self.routine_id.as_deref().filter(|s| !s.is_empty()) {
            return ("routine", routine_id);
        }
        if let Some(task_id) = self.task_id.as_deref().filter(|s| !s.is_empty()) {
            return ("task", task_id);
        }
        if let Some(bot_id) = self.bot_id.as_deref().filter(|s| !s.is_empty()) {
            return ("bot", bot_id);
        }
        ("session", self.id.as_str())
    }
}

#[derive(Default)]
pub(crate) struct SessionsSnapshot {
    pub(crate) by_id: HashMap<String, SessionRecord>,
    pub(crate) running_ids: HashSet<String>,
    pub(crate) has_unreadable: bool,
}

impl SessionsSnapshot {
    pub(crate) fn load(profile: &Path) -> Result<Self, &'static str> {
        let mut snap = Self::default();
        if resolve_safe_path(profile, &["state", "sessions-unreadable.json"], false)?.is_some() {
            snap.has_unreadable = true;
        }
        if let Some(raw) = read_safe_json(
            profile,
            &["state", "running-sessions.json"],
            MAX_SMALL_JSON_BYTES,
        )? {
            let obj = raw.as_object().ok_or("request_failed")?;
            if obj.get("version").and_then(Value::as_i64) != Some(1) {
                return Err("request_failed");
            }
            if let Some(entries) = obj.get("sessions").and_then(Value::as_array) {
                for entry in entries {
                    if let Some(id) = entry
                        .as_str()
                        .or_else(|| entry.get("sessionId").and_then(Value::as_str))
                        .or_else(|| entry.get("id").and_then(Value::as_str))
                        && !id.is_empty()
                    {
                        snap.running_ids.insert(id.to_owned());
                    } else {
                        return Err("request_failed");
                    }
                }
            } else if obj.get("sessions").is_some() {
                return Err("request_failed");
            }
        }
        let Some(raw) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)?
        else {
            return Ok(snap);
        };
        let obj = raw.as_object().ok_or("request_failed")?;
        if obj.get("version").and_then(Value::as_i64) != Some(1) {
            return Err("request_failed");
        }
        let sessions = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or("request_failed")?;
        for entry in sessions {
            let Some(rec) = entry.as_object() else {
                continue;
            };
            let Some(id) = rec
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(agent_id) = rec
                .get("agentId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let title = rec.get("title").and_then(Value::as_str).map(str::to_owned);
            let parent_id = rec
                .get("parentId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let origin = rec
                .get("origin")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let updated_at = rec
                .get("updatedAt")
                .and_then(json_safe_non_neg_i64)
                .or_else(|| rec.get("createdAt").and_then(json_safe_non_neg_i64))
                .unwrap_or(0);
            let archived_at = rec.get("archivedAt").and_then(json_safe_non_neg_i64);
            let unread = rec.get("unread").and_then(Value::as_bool).unwrap_or(false);
            let manual_unread = rec
                .get("manualUnread")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let task_obj = rec.get("task").and_then(Value::as_object);
            let task_id = task_obj
                .and_then(|t| t.get("taskId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let step_id = task_obj
                .and_then(|t| t.get("stepId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let round_id = task_obj
                .and_then(|t| t.get("roundId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let bot_id = rec
                .get("botId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    rec.get("bot")
                        .and_then(Value::as_object)
                        .and_then(|b| b.get("botId"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });
            let routine_id = rec
                .get("routineId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    rec.get("routine")
                        .and_then(Value::as_object)
                        .and_then(|r| r.get("routineId"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });
            let last_turn = rec.get("lastTurn").and_then(Value::as_object);
            let last_turn_reason = last_turn
                .and_then(|t| t.get("reason"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let last_turn_ended_at = last_turn
                .and_then(|t| t.get("endedAt"))
                .and_then(json_safe_non_neg_i64);
            let mut pull_requests = Vec::new();
            if let Some(prs) = rec.get("pullRequests").and_then(Value::as_array) {
                let mut seen = HashSet::new();
                for pr in prs {
                    if let Some(url) = pr
                        .as_str()
                        .and_then(|u| sanitize_http_url_no_creds(u, 2_048))
                        && seen.insert(url.clone())
                    {
                        pull_requests.push(url);
                    }
                }
            }
            snap.by_id.insert(
                id.to_owned(),
                SessionRecord {
                    id: id.to_owned(),
                    agent_id: agent_id.to_owned(),
                    title,
                    parent_id,
                    origin,
                    updated_at,
                    archived_at,
                    unread,
                    manual_unread,
                    task_id,
                    step_id,
                    round_id,
                    bot_id,
                    routine_id,
                    last_turn_reason,
                    last_turn_ended_at,
                    pull_requests,
                },
            );
        }
        Ok(snap)
    }
}

/// Synchronizes `unread` and `manualUnread` on non-archived, non-subagent sessions in
/// `state/sessions.json`, matching `HostInboxController::markRead` and `markAllRead`.
pub(crate) fn sync_sessions_unread(
    profile: &Path,
    session_ids: &HashSet<String>,
    unread: bool,
) -> Result<(), &'static str> {
    if session_ids.is_empty() {
        return Ok(());
    }
    let Some(mut raw) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)?
    else {
        return Ok(());
    };
    let obj = raw.as_object_mut().ok_or("request_failed")?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err("request_failed");
    }
    let sessions = obj
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .ok_or("request_failed")?;
    let mut changed = false;
    for entry in sessions.iter_mut() {
        let Some(rec) = entry.as_object_mut() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !session_ids.contains(id) {
            continue;
        }
        let is_archived = rec.get("archivedAt").is_some_and(|v| !v.is_null());
        let is_subagent = rec
            .get("parentId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            || rec.get("origin").and_then(Value::as_str) == Some("subagent");
        if is_archived || is_subagent {
            continue;
        }
        if unread {
            let cur_unread = rec.get("unread").and_then(Value::as_bool) == Some(true);
            let cur_manual = rec.get("manualUnread").and_then(Value::as_bool) == Some(true);
            if !cur_unread || !cur_manual {
                rec.insert("unread".into(), Value::Bool(true));
                rec.insert("manualUnread".into(), Value::Bool(true));
                rec.insert("lastViewedAt".into(), serde_json::json!(0));
                changed = true;
            }
        } else {
            let cur_unread = rec.get("unread").and_then(Value::as_bool) == Some(true);
            let cur_manual = rec.get("manualUnread").and_then(Value::as_bool) == Some(true);
            if cur_unread || cur_manual {
                rec.insert("unread".into(), Value::Bool(false));
                rec.remove("manualUnread");
                let updated_at = rec
                    .get("updatedAt")
                    .and_then(json_safe_non_neg_i64)
                    .unwrap_or(0);
                if rec
                    .get("lastViewedAt")
                    .and_then(json_safe_non_neg_i64)
                    .is_some_and(|ts| ts < updated_at)
                {
                    rec.insert("lastViewedAt".into(), serde_json::json!(updated_at));
                }
                changed = true;
            }
        }
    }
    if changed {
        write_json_atomic(profile, &["state", "sessions.json"], &raw)?;
    }
    Ok(())
}

/// Propagates a workflow task rename to local step sessions in `state/sessions.json`.
pub(crate) fn sync_task_title_in_sessions(
    profile: &Path,
    session_ids: &[String],
    new_title: &str,
) -> Result<(), &'static str> {
    if session_ids.is_empty() {
        return Ok(());
    }
    let Some(mut raw) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)?
    else {
        return Ok(());
    };
    let obj = raw.as_object_mut().ok_or("request_failed")?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err("request_failed");
    }
    let sessions = obj
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .ok_or("request_failed")?;
    let target: HashSet<&str> = session_ids.iter().map(String::as_str).collect();
    let mut changed = false;
    for entry in sessions.iter_mut() {
        let Some(rec) = entry.as_object_mut() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !target.contains(id) {
            continue;
        }
        let Some(task_obj) = rec.get_mut("task").and_then(Value::as_object_mut) else {
            continue;
        };
        if task_obj.get("taskTitle").and_then(Value::as_str) != Some(new_title) {
            task_obj.insert("taskTitle".into(), Value::String(new_title.to_owned()));
            changed = true;
        }
    }
    if changed {
        write_json_atomic(profile, &["state", "sessions.json"], &raw)?;
    }
    Ok(())
}
