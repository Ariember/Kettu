//! Safe filesystem, atomic JSON persistence, and SQLite helpers for desktop schedules.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use tempfile::NamedTempFile;

pub(crate) const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_SMALL_JSON_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_SESSIONS_VERSION: i64 = 1;
pub(crate) const MAX_THREADS_DB_VERSION: i64 = 20;
pub(crate) const EXPECTED_THREADS_DB_VERSION: i64 = 20;
const SQLITE_READ_BUSY_MS: u64 = 250;
const SQLITE_WRITE_BUSY_MS: u64 = 500;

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

pub(crate) fn read_safe_json(
    profile: &Path,
    parts: &[&str],
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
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
    let parsed: Value = serde_json::from_slice(&buf).map_err(|_| "request_failed")?;
    Ok(Some(parsed))
}

/// Atomically writes a pretty-printed JSON document (`2`-space indent + trailing `\n`)
/// beneath `profile`, matching `JsonFile` in `src/agent-host/storage.ts`.
///
/// Refuses symlinks/reparse points on the profile root, every parent directory, and any
/// existing target file. Creates missing intermediate directories only beneath an
/// existing validated `profile` directory.
pub(crate) fn write_json_atomic(
    profile: &Path,
    parts: &[&str],
    value: &Value,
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
    let mut serialized = serde_json::to_string_pretty(value).map_err(|_| "request_failed")?;
    serialized.push('\n');

    let mut tmp = NamedTempFile::new_in(parent).map_err(|_| "request_failed")?;
    tmp.write_all(serialized.as_bytes())
        .map_err(|_| "request_failed")?;
    tmp.as_file().sync_all().map_err(|_| "request_failed")?;
    tmp.persist(&cur).map_err(|_| "request_failed")?;
    Ok(())
}

pub(crate) fn canonical_profile_key(profile: &Path) -> PathBuf {
    fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf())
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

/// Opens an existing `state/threads.db` read-write and verifies the `routine_runs` table exists.
/// Fails closed if the DB or table does not exist or `user_version != 20`.
pub(crate) fn open_threads_for_runs_write(profile: &Path) -> Result<Connection, &'static str> {
    let Some(conn) = open_threads_readwrite(profile)? else {
        return Err("request_failed");
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return Err("request_failed");
    }
    Ok(conn)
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
    let query = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&query).map_err(|_| "request_failed")?;
    let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let name: String = row.get(1).map_err(|_| "request_failed")?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn decode_entry_json(raw: &str) -> Result<Option<Value>, &'static str> {
    serde_json::from_str(raw).map_err(|_| "request_failed")
}

// ---------------------------------------------------------------------------
// Sessions index reader (state/sessions.json)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct SessionRecordInfo {
    pub(crate) title: Option<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) acp_session_id: Option<String>,
    pub(crate) archived: bool,
    pub(crate) parent_id: Option<String>,
    pub(crate) origin: Option<String>,
    pub(crate) pinned: bool,
    pub(crate) continued: bool,
    pub(crate) has_drafts: bool,
    pub(crate) has_pending: bool,
    pub(crate) has_worktree: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SessionsIndex {
    pub(crate) file_exists: bool,
    pub(crate) by_id: HashMap<String, SessionRecordInfo>,
}

impl SessionsIndex {
    pub(crate) fn load(profile: &Path) -> Result<Self, &'static str> {
        if resolve_safe_path(profile, &["state", "sessions-unreadable.json"], false)?.is_some() {
            return Err("request_failed");
        }
        let Some(val) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)?
        else {
            return Ok(Self::default());
        };
        let Some(obj) = val.as_object() else {
            return Err("request_failed");
        };
        let version = obj
            .get("version")
            .and_then(Value::as_i64)
            .ok_or("request_failed")?;
        if !(1..=MAX_SESSIONS_VERSION).contains(&version) {
            return Err("request_failed");
        }
        let sessions = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or("request_failed")?;

        let mut parent_of: HashMap<&str, Option<&str>> = HashMap::with_capacity(sessions.len());
        let mut directly_archived: HashSet<&str> = HashSet::new();
        for item in sessions {
            let Some(rec) = item.as_object() else {
                continue;
            };
            let Some(id) = rec.get("id").and_then(Value::as_str) else {
                continue;
            };
            let parent = rec.get("parentId").and_then(Value::as_str);
            parent_of.insert(id, parent);
            if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
                directly_archived.insert(id);
            }
        }

        let is_archived = |id: &str| -> bool {
            let mut cur = Some(id);
            let mut hops = 0usize;
            while let Some(sid) = cur {
                if directly_archived.contains(sid) {
                    return true;
                }
                hops += 1;
                if hops > 128 {
                    break;
                }
                cur = parent_of.get(sid).copied().flatten();
            }
            false
        };

        let mut by_id = HashMap::with_capacity(sessions.len());
        for item in sessions {
            let Some(rec) = item.as_object() else {
                continue;
            };
            let Some(id) = rec.get("id").and_then(Value::as_str) else {
                continue;
            };
            let has_drafts = rec
                .get("draftedOn")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
            let has_pending = rec.get("pendingTurn").is_some_and(|v| !v.is_null())
                || rec
                    .get("pendingMessages")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                || rec
                    .get("queuedMessages")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                || rec
                    .get("lastTurn")
                    .and_then(Value::as_object)
                    .and_then(|lt| lt.get("continuesAt"))
                    .is_some_and(|v| !v.is_null());
            by_id.insert(
                id.to_owned(),
                SessionRecordInfo {
                    title: rec.get("title").and_then(Value::as_str).map(str::to_owned),
                    agent_id: rec
                        .get("agentId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    acp_session_id: rec
                        .get("acpSessionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    archived: is_archived(id),
                    parent_id: rec
                        .get("parentId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    origin: rec.get("origin").and_then(Value::as_str).map(str::to_owned),
                    pinned: rec.get("pinnedAt").is_some_and(|v| !v.is_null()),
                    continued: rec.get("continued") == Some(&Value::Bool(true)),
                    has_drafts,
                    has_pending,
                    has_worktree: rec.get("worktree").is_some_and(|v| !v.is_null()),
                },
            );
        }

        Ok(Self {
            file_exists: true,
            by_id,
        })
    }

    pub(crate) fn is_active(&self, session_id: &str) -> bool {
        self.by_id.get(session_id).is_some_and(|rec| !rec.archived)
    }

    pub(crate) fn is_archived(&self, session_id: &str) -> bool {
        self.by_id.get(session_id).is_some_and(|rec| rec.archived)
    }

    /// Returns `session_id` together with all descendant session IDs under it.
    pub(crate) fn family_ids<'a>(&'a self, root_id: &'a str) -> Vec<&'a str> {
        if !self.by_id.contains_key(root_id) {
            return Vec::new();
        }
        let mut family = vec![root_id];
        let mut seen = HashSet::new();
        seen.insert(root_id);
        let mut cursor = 0usize;
        while cursor < family.len() {
            let parent = family[cursor];
            cursor += 1;
            for (id, rec) in &self.by_id {
                if rec.parent_id.as_deref() == Some(parent) && seen.insert(id.as_str()) {
                    family.push(id.as_str());
                }
            }
        }
        family
    }

    /// Checks static retention holds on `session_id` and its descendants, matching
    /// `src/agent-host/sessions/run-retention.ts::RunRetention::hold`.
    pub(crate) fn retention_hold(&self, session_id: &str) -> Option<&'static str> {
        let family = self.family_ids(session_id);
        if family.is_empty() {
            return Some("gone");
        }
        for id in family {
            let Some(rec) = self.by_id.get(id) else {
                continue;
            };
            if matches!(rec.origin.as_deref(), Some("bot_main" | "bot_work")) {
                return Some("bot");
            }
            if rec.pinned {
                return Some("pinned");
            }
            if rec.continued {
                return Some("continued");
            }
            if rec.has_drafts {
                return Some("draft");
            }
            if rec.has_pending {
                return Some("pending");
            }
            if rec.has_worktree {
                return Some("worktree");
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// ID generation and text sanitization helpers
// ---------------------------------------------------------------------------

pub(crate) fn new_uuid_v4() -> Result<String, &'static str> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "request_failed")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    ))
}

pub(crate) fn new_routine_id() -> Result<String, &'static str> {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).map_err(|_| "request_failed")?;
    Ok(format!(
        "r-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5]
    ))
}

pub(crate) fn new_run_id() -> Result<String, &'static str> {
    let mut b = [0u8; 6];
    getrandom::fill(&mut b).map_err(|_| "request_failed")?;
    Ok(format!(
        "run-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5]
    ))
}

/// Truncates `text` to at most `max_bytes` UTF-8 bytes without splitting a scalar value,
/// matching `src/agent-host/routines/results.ts::cutOutput`.
pub(crate) fn cut_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    text[..end].to_owned()
}

pub(crate) fn json_finite_i64(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    let f = v.as_f64()?;
    if !f.is_finite() || f < (i64::MIN as f64) || f > (i64::MAX as f64) {
        return None;
    }
    Some(f.trunc() as i64)
}

pub(crate) fn json_safe_nonneg_i64(val: Option<&Value>) -> Option<i64> {
    const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
    let v = val?;
    if let Some(i) = v.as_i64() {
        return (0..=MAX_SAFE_INT).contains(&i).then_some(i);
    }
    let f = v.as_f64()?;
    if !f.is_finite() || f.fract() != 0.0 || f < 0.0 || f > (MAX_SAFE_INT as f64) {
        return None;
    }
    Some(f as i64)
}

pub(crate) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.chars().map(char::len_utf16).sum()
}

/// Truncates `text` to at most `max_units` UTF-16 code units without splitting a surrogate pair.
pub(crate) fn cut_text(text: &str, max_units: usize) -> String {
    if utf16_len(text) <= max_units {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

pub(crate) fn has_control_chars(text: &str) -> bool {
    text.chars().any(char::is_control)
}

pub(crate) fn has_forbidden_reminder_multiline(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\x00'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\x7f'))
}

pub(crate) fn safe_one_line(text: &str, max_units: usize) -> Option<String> {
    let mut out = String::with_capacity(text.len().min(max_units * 2));
    let mut prev_space = false;
    for ch in text.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else if ch.is_control() {
            continue;
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cut_text(trimmed, max_units))
}

pub(crate) fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

pub(crate) fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

pub(crate) fn check_allowed_keys(
    obj: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.iter().any(|k| k == key) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}
