//! Persisted state I/O for native workflow execution:
//! - `<profile>/state/threads.db` (`workflow_tasks` table, `PRAGMA user_version == 20`)
//! - `<profile>/state/projects.json` (authorized project resolution)
//! - `<profile>/state/sessions.json` (session existence checks during restart recovery)
//! - `<profile>/marketplace/roles/*.md` (local role discovery and parsing)

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value};

use crate::desktop::workflows::format::is_valid_tool_name;
use crate::desktop::workflows::state::{
    OPERATION_RESTRICTED, REQUEST_FAILED, UNSUPPORTED_VERSION, is_regular_single_link_file,
    is_symlink_or_reparse, probe_safe_dir, utf16_len, validate_profile_root,
};
use crate::desktop::workflows::yaml::{YamlValue, parse_yaml_core};

const EXPECTED_THREADS_DB_VERSION: i64 = 20;
const SQLITE_READ_BUSY_MS: u64 = 250;
const SQLITE_WRITE_BUSY_MS: u64 = 500;
const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
const ROLE_FILE_BYTES: u64 = 64 * 1024;
const ROLE_TITLE_CHARS: usize = 80;
const ROLE_DESCRIPTION_CHARS: usize = 240;
const ROLE_SUGGESTION_CHARS: usize = 120;
const MAX_ROLE_NEEDS: usize = 20;
const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;

static PROFILE_WRITE_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

fn profile_lock_key(profile: &Path) -> PathBuf {
    fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf())
}

/// Serializes mutating workflow execution operations per profile so concurrent
/// callers never race on read-modify-write SQLite state transitions.
pub(super) fn with_profile_write_lock<T, F>(profile: &Path, f: F) -> T
where
    F: FnOnce() -> T,
{
    let key = profile_lock_key(profile);
    let mutex = {
        let table = PROFILE_WRITE_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(guard.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
    };
    let _write_guard = mutex.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Parsed local role from `<profile>/marketplace/roles/<slug>.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LocalRole {
    pub(super) ref_name: String,
    pub(super) slug: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) agent: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) skills: Vec<String>,
    pub(super) mcp: Vec<String>,
    pub(super) instructions: String,
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

fn resolve_safe_path(
    profile: &Path,
    parts: &[&str],
    expect_dir: bool,
) -> Result<Option<PathBuf>, &'static str> {
    if parts.is_empty() {
        return Err("invalid_path");
    }
    if !validate_profile_root(profile)? {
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
                    return Err(OPERATION_RESTRICTED);
                }
                if is_last {
                    if expect_dir && !meta.is_dir() {
                        return Err(REQUEST_FAILED);
                    }
                    if !expect_dir && !meta.is_file() {
                        return Err(REQUEST_FAILED);
                    }
                } else if !meta.is_dir() {
                    return Err(REQUEST_FAILED);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(Some(cur))
}

/// Reports may name files in the project, never a different volume, an
/// alternate data stream or a path reached through a reparse point.
pub(super) fn resolve_deliverable(project: &Path, file: &str) -> Option<String> {
    let path = Path::new(file);
    let relative = if path.is_absolute() {
        path.strip_prefix(project).ok()?
    } else {
        path
    };
    let mut parts = Vec::new();
    for part in relative.components() {
        match part {
            std::path::Component::Normal(name) => {
                let name = name.to_str()?;
                if name.contains(':') || name.chars().any(char::is_control) {
                    return None;
                }
                parts.push(name);
            }
            std::path::Component::CurDir => (),
            _ => return None,
        }
    }
    resolve_safe_path(project, &parts, false)
        .ok()??
        .to_str()
        .map(str::to_owned)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if !is_regular_single_link_file(lstat_meta) {
        return Err(OPERATION_RESTRICTED);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| REQUEST_FAILED)?;
    let opened_meta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&opened_meta) {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err(OPERATION_RESTRICTED);
        }
    }
    Ok(file)
}

fn read_safe_json(
    profile: &Path,
    parts: &[&str],
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
    let Some(path) = resolve_safe_path(profile, parts, false)? else {
        return Ok(None);
    };
    let meta = fs::symlink_metadata(&path).map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    if meta.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity(meta.len().min(65_536) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| REQUEST_FAILED)?;
    if buf.len() as u64 > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(buf).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let parsed: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    Ok(Some(parsed))
}

/// Refuses symlinks and pending profile recovery/move markers before reading or writing.
pub(super) fn check_profile_ready(profile: &Path) -> Result<bool, &'static str> {
    if !validate_profile_root(profile)? {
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
                        return Err(OPERATION_RESTRICTED);
                    }
                    if idx + 1 == marker.len() {
                        return Err("conflict");
                    }
                    if !meta.is_dir() {
                        return Err(REQUEST_FAILED);
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    missing = true;
                    break;
                }
                Err(_) => return Err(REQUEST_FAILED),
            }
        }
        if !missing {
            return Err("conflict");
        }
    }
    Ok(true)
}

fn check_sqlite_sidecars(db_path: &Path) -> Result<bool, &'static str> {
    let mut has_active_log = false;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = db_path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::symlink_metadata(&sidecar) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_file() {
                    return Err(OPERATION_RESTRICTED);
                }
                if (suffix == "-wal" || suffix == "-journal") && meta.len() > 0 {
                    has_active_log = true;
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(has_active_log)
}

fn sqlite_table_exists(conn: &Connection, table: &str) -> Result<bool, &'static str> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            params![table],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| REQUEST_FAILED)?;
    Ok(found.is_some())
}

/// Opens existing `<profile>/state/threads.db` read-only with schema v20 verified.
pub(super) fn open_threads_ro(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some(path) = resolve_safe_path(profile, &["state", "threads.db"], false)? else {
        return Ok(None);
    };
    let has_active_log = check_sqlite_sidecars(&path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = if has_active_log {
        Connection::open_with_flags(&path, flags)
    } else {
        let escaped = path
            .to_str()
            .ok_or("invalid_path")?
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        #[cfg(windows)]
        let escaped = escaped.replace('\\', "/");
        let uri = format!("file:{escaped}?immutable=1");
        Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)
    }
    .map_err(|_| REQUEST_FAILED)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_READ_BUSY_MS))
        .map_err(|_| REQUEST_FAILED)?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| REQUEST_FAILED)?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| REQUEST_FAILED)?;
    if version != EXPECTED_THREADS_DB_VERSION {
        return Err(UNSUPPORTED_VERSION);
    }
    if !sqlite_table_exists(&conn, "workflow_tasks")? {
        return Err(UNSUPPORTED_VERSION);
    }
    Ok(Some(conn))
}

/// Opens existing `<profile>/state/threads.db` read-write without creating or
/// migrating it. Returns `"not_found"` if absent, `"operation_restricted"` on
/// symlink/reparse entries, `"unsupported_version"` on schema mismatch, and
/// `"request_failed"` on SQLite I/O failures.
pub(super) fn open_threads_rw(profile: &Path) -> Result<Connection, &'static str> {
    let path = resolve_safe_path(profile, &["state", "threads.db"], false)?.ok_or("not_found")?;
    check_sqlite_sidecars(&path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&path, flags).map_err(|_| REQUEST_FAILED)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_WRITE_BUSY_MS))
        .map_err(|_| REQUEST_FAILED)?;
    conn.execute_batch("PRAGMA trusted_schema = OFF;")
        .map_err(|_| REQUEST_FAILED)?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| REQUEST_FAILED)?;
    if version != EXPECTED_THREADS_DB_VERSION {
        return Err(UNSUPPORTED_VERSION);
    }
    if !sqlite_table_exists(&conn, "workflow_tasks")? {
        return Err(UNSUPPORTED_VERSION);
    }
    Ok(conn)
}

pub(super) fn json_non_neg_i64(value: &Value) -> Option<i64> {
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

pub(super) fn is_valid_task_id(id: &str) -> bool {
    let Some(hex) = id.strip_prefix("t-") else {
        return false;
    };
    hex.len() == 12 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_stored_task_shape(raw: &Value) -> bool {
    let Some(obj) = raw.as_object() else {
        return false;
    };
    let Some(id) = obj.get("id").and_then(Value::as_str) else {
        return false;
    };
    if !is_valid_task_id(id) {
        return false;
    }
    let has_core_strings = obj.get("projectPath").and_then(Value::as_str).is_some()
        && obj.get("title").and_then(Value::as_str).is_some()
        && obj.get("text").and_then(Value::as_str).is_some()
        && obj.get("workflowId").and_then(Value::as_str).is_some()
        && obj.get("workflowName").and_then(Value::as_str).is_some()
        && obj.get("workflowHash").and_then(Value::as_str).is_some()
        && matches!(
            obj.get("status").and_then(Value::as_str),
            Some("running" | "done" | "dropped" | "cancelled")
        );
    if !has_core_strings {
        return false;
    }
    let Some(wf) = obj.get("workflow").and_then(Value::as_object) else {
        return false;
    };
    let Some(steps) = wf.get("steps").and_then(Value::as_array) else {
        return false;
    };
    if steps.is_empty()
        || wf.get("name").and_then(Value::as_str).is_none()
        || wf.get("sendBackLimit").and_then(json_non_neg_i64).is_none()
    {
        return false;
    }
    let Some(lanes) = obj.get("lanes").and_then(Value::as_array) else {
        return false;
    };
    if lanes.is_empty() {
        return false;
    }
    obj.get("rounds").and_then(Value::as_array).is_some()
        && obj.get("waiting").and_then(Value::as_array).is_some()
        && obj.get("pins").and_then(Value::as_object).is_some()
        && obj.get("arrows").and_then(Value::as_object).is_some()
        && obj.get("notes").and_then(Value::as_array).is_some()
        && obj.get("unread").and_then(Value::as_bool).is_some()
        && obj.get("createdAt").and_then(json_non_neg_i64).is_some()
        && obj.get("updatedAt").and_then(json_non_neg_i64).is_some()
}

pub(super) fn load_task(
    conn: &Connection,
    task_id: &str,
) -> Result<Option<Map<String, Value>>, &'static str> {
    let raw_json: Option<String> = conn
        .query_row(
            "SELECT json FROM workflow_tasks WHERE task_id = ?1",
            params![task_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| REQUEST_FAILED)?;
    let Some(json_str) = raw_json else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&json_str).map_err(|_| REQUEST_FAILED)?;
    if !validate_stored_task_shape(&parsed) {
        return Err(REQUEST_FAILED);
    }
    let Value::Object(obj) = parsed else {
        return Err(REQUEST_FAILED);
    };
    Ok(Some(obj))
}

pub(super) fn load_running_tasks(
    conn: &Connection,
) -> Result<Vec<Map<String, Value>>, &'static str> {
    let mut stmt = conn
        .prepare("SELECT json FROM workflow_tasks WHERE status = 'running' ORDER BY updated_at")
        .map_err(|_| REQUEST_FAILED)?;
    let mut rows = stmt.query([]).map_err(|_| REQUEST_FAILED)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|_| REQUEST_FAILED)? {
        let raw_json: String = row.get(0).map_err(|_| REQUEST_FAILED)?;
        let parsed: Value = serde_json::from_str(&raw_json).map_err(|_| REQUEST_FAILED)?;
        if !validate_stored_task_shape(&parsed) {
            return Err(REQUEST_FAILED);
        }
        if let Value::Object(obj) = parsed {
            out.push(obj);
        }
    }
    Ok(out)
}

pub(super) fn load_all_tasks(conn: &Connection) -> Result<Vec<Map<String, Value>>, &'static str> {
    let mut stmt = conn
        .prepare("SELECT json FROM workflow_tasks ORDER BY updated_at")
        .map_err(|_| REQUEST_FAILED)?;
    let mut rows = stmt.query([]).map_err(|_| REQUEST_FAILED)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|_| REQUEST_FAILED)? {
        let raw_json: String = row.get(0).map_err(|_| REQUEST_FAILED)?;
        let parsed: Value = serde_json::from_str(&raw_json).map_err(|_| REQUEST_FAILED)?;
        if !validate_stored_task_shape(&parsed) {
            return Err(REQUEST_FAILED);
        }
        if let Value::Object(obj) = parsed {
            out.push(obj);
        }
    }
    Ok(out)
}

/// Atomically persists a `TaskRecord` JSON object to `workflow_tasks`.
pub(super) fn save_task(
    conn: &mut Connection,
    task: &Map<String, Value>,
) -> Result<(), &'static str> {
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    let project_path = task
        .get("projectPath")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    let status = task
        .get("status")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    let updated_at = task
        .get("updatedAt")
        .and_then(json_non_neg_i64)
        .ok_or(REQUEST_FAILED)?;
    let serialized = serde_json::to_string(task).map_err(|_| REQUEST_FAILED)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| REQUEST_FAILED)?;
    tx.execute(
        "INSERT INTO workflow_tasks (task_id, project_path, status, updated_at, json) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (task_id) DO UPDATE SET \
           project_path = excluded.project_path, \
           status = excluded.status, \
           updated_at = excluded.updated_at, \
           json = excluded.json",
        params![task_id, project_path, status, updated_at, serialized],
    )
    .map_err(|_| REQUEST_FAILED)?;
    tx.commit().map_err(|_| REQUEST_FAILED)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Project authorization & session existence checks
// ---------------------------------------------------------------------------

fn same_workspace_path(a: &str, b: &str) -> bool {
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

pub(super) fn resolve_authorized_project(
    profile: &Path,
    explicit: Option<&[(String, String)]>,
    raw_path: &str,
) -> Result<String, &'static str> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("invalid_path");
    }
    let authorized: Vec<String> = if let Some(list) = explicit {
        list.iter().map(|(p, _)| p.clone()).collect()
    } else {
        match read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)? {
            None => Vec::new(),
            Some(raw) => {
                let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
                if obj.get("version").and_then(Value::as_i64) != Some(1) {
                    return Err(UNSUPPORTED_VERSION);
                }
                let arr = obj
                    .get("projects")
                    .and_then(Value::as_array)
                    .ok_or(REQUEST_FAILED)?;
                let mut out = Vec::new();
                for entry in arr {
                    let Some(rec) = entry.as_object() else {
                        continue;
                    };
                    if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
                        continue;
                    }
                    if let Some(p) = rec
                        .get("path")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        out.push(p.to_owned());
                    }
                }
                out
            }
        }
    };

    let matched = authorized
        .into_iter()
        .find(|known| same_workspace_path(known, trimmed))
        .ok_or("project_unavailable")?;
    let meta = fs::metadata(&matched).map_err(|_| "project_unavailable")?;
    if !meta.is_dir() {
        return Err("project_unavailable");
    }
    Ok(matched)
}

/// Loads non-archived task session sources from `<profile>/state/sessions.json`.
pub(super) fn session_sources(
    profile: &Path,
) -> Result<std::collections::BTreeMap<String, Value>, &'static str> {
    let mut out = std::collections::BTreeMap::new();
    let Some(raw) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)? else {
        return Ok(out);
    };
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    if let Some(ver) = obj.get("version")
        && ver.as_i64() != Some(1)
    {
        return Err(UNSUPPORTED_VERSION);
    }
    for row in obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?
    {
        if row["origin"] != "task" || !row["archivedAt"].is_null() {
            continue;
        }
        let id = row["id"].as_str().ok_or(REQUEST_FAILED)?;
        if out.insert(id.to_owned(), row["task"].clone()).is_some() {
            return Err(REQUEST_FAILED);
        }
    }
    Ok(out)
}

pub(super) fn load_known_session_ids(
    profile: &Path,
) -> Result<(HashSet<String>, HashSet<String>), &'static str> {
    let mut active = HashSet::new();
    let mut archived = HashSet::new();
    let Some(raw) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)? else {
        return Ok((active, archived));
    };
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(UNSUPPORTED_VERSION);
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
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
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            archived.insert(id.to_owned());
        } else {
            active.insert(id.to_owned());
        }
    }
    Ok((active, archived))
}

// ---------------------------------------------------------------------------
// Local roles loader (`<profile>/marketplace/roles/*.md`)
// ---------------------------------------------------------------------------

fn is_valid_role_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || slug.contains("..") {
        return false;
    }
    let first_ok = bytes[0].is_ascii_alphanumeric();
    let last_ok = bytes[bytes.len() - 1].is_ascii_alphanumeric();
    first_ok
        && last_ok
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn one_line(raw: &str, max_units: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut used = 0usize;
    for ch in collapsed.chars() {
        let w = ch.len_utf16();
        if used + w > max_units {
            break;
        }
        out.push(ch);
        used += w;
    }
    out
}

fn parse_role_needs(val: Option<&YamlValue>) -> Option<Vec<String>> {
    let Some(v) = val else {
        return Some(Vec::new());
    };
    if v.is_null() {
        return Some(Vec::new());
    }
    let items = v.as_seq()?;
    if items.len() > MAX_ROLE_NEEDS {
        return None;
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let s = item.as_str()?.trim();
        if !is_valid_tool_name(s) {
            return None;
        }
        if seen.insert(s.to_owned()) {
            out.push(s.to_owned());
        }
    }
    Some(out)
}

fn parse_role_markdown(slug: &str, text: &str) -> Option<LocalRole> {
    let normalized = text.strip_prefix('\u{feff}').unwrap_or(text);
    let normalized = if normalized.contains('\r') {
        normalized.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        normalized.to_owned()
    };
    let (frontmatter, body) = if let Some(rest) = normalized.strip_prefix("---\n") {
        let close = rest
            .find("\n---\n")
            .map(|i| (i, i + 5))
            .or_else(|| rest.strip_suffix("\n---").map(|r| (r.len(), rest.len())))?;
        (&rest[..close.0], rest[close.1..].trim())
    } else if normalized == "---" || normalized.starts_with("---\n") {
        return None;
    } else {
        ("", normalized.trim())
    };
    if body.is_empty() {
        return None;
    }

    let mut title: Option<String> = None;
    let mut description = String::new();
    let mut agent = None;
    let mut model = None;
    let mut effort = None;
    let mut skills = Vec::new();
    let mut mcp = Vec::new();

    if !frontmatter.trim().is_empty() {
        let doc = parse_yaml_core(frontmatter).ok()?;
        let _ = doc.value.as_map()?;
        if let Some(v) = doc.value.map_get("name")
            && !v.is_null()
        {
            let s = v.as_str()?;
            let clean = one_line(s, ROLE_TITLE_CHARS);
            if !clean.is_empty() {
                title = Some(clean);
            }
        }
        if let Some(v) = doc.value.map_get("description")
            && !v.is_null()
        {
            let s = v.as_str()?;
            description = one_line(s, ROLE_DESCRIPTION_CHARS);
        }
        let read_sugg = |key: &str| -> Result<Option<String>, ()> {
            match doc.value.map_get(key) {
                None => Ok(None),
                Some(v) if v.is_null() => Ok(None),
                Some(v) => {
                    let s = v.as_str().ok_or(())?;
                    let clean = one_line(s, ROLE_SUGGESTION_CHARS);
                    Ok((!clean.is_empty()).then_some(clean))
                }
            }
        };
        agent = read_sugg("agent").ok()?;
        model = read_sugg("model").ok()?;
        effort = read_sugg("effort").ok()?;
        skills = parse_role_needs(doc.value.map_get("skills"))?;
        mcp = parse_role_needs(doc.value.map_get("mcp"))?;
    }

    Some(LocalRole {
        ref_name: slug.to_owned(),
        slug: slug.to_owned(),
        title: title.unwrap_or_else(|| slug.to_owned()),
        description,
        agent,
        model,
        effort,
        skills,
        mcp,
        instructions: body.to_owned(),
    })
}

/// Loads local user roles from `<profile>/marketplace/roles/*.md`.
pub(super) fn load_local_roles(profile: &Path) -> Result<Vec<LocalRole>, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(Vec::new());
    }
    let market_dir = profile.join("marketplace");
    if !probe_safe_dir(&market_dir)? {
        return Ok(Vec::new());
    }
    let roles_dir = market_dir.join("roles");
    if !probe_safe_dir(&roles_dir)? {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&roles_dir).map_err(|_| REQUEST_FAILED)?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| REQUEST_FAILED)?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|_| REQUEST_FAILED)?;
        if is_symlink_or_reparse(&meta) {
            return Err(OPERATION_RESTRICTED);
        }
        if !meta.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".md") {
            continue;
        }
        let slug = &name[..name.len() - 3];
        if !is_valid_role_slug(slug) {
            continue;
        }
        if meta.len() > ROLE_FILE_BYTES {
            continue;
        }
        let slug = slug.to_owned();
        files.push((name, slug, path, meta));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (_, slug, path, meta) in files {
        let Ok(file) = open_safe_regular_file(&path, &meta) else {
            continue;
        };
        let mut bytes = Vec::with_capacity(meta.len().min(16_384) as usize);
        if file
            .take(ROLE_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > ROLE_FILE_BYTES
        {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        if utf16_len(&text) == 0 {
            continue;
        }
        if let Some(role) = parse_role_markdown(&slug, &text) {
            out.push(role);
        }
    }
    Ok(out)
}

/// Matches a role reference (e.g. `"reviewer"` or `"user:reviewer"`) against
/// local user roles, matching `src/agent-host/roles/service.ts::findListedRole`.
pub(super) fn find_local_role<'a>(ref_str: &str, roles: &'a [LocalRole]) -> Option<&'a LocalRole> {
    let (qualifier, name) = match ref_str.split_once(':') {
        Some((q, n)) if !q.is_empty() => (Some(q), n),
        _ => (None, ref_str),
    };
    if let Some(q) = qualifier
        && q != "user"
    {
        return None;
    }
    roles.iter().find(|r| r.slug == name)
}
