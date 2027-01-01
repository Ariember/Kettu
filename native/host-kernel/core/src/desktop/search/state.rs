//! Safe read-only profile state, `sessions.json`/`projects.json` visibility rules,
//! `threads.db` helpers, and `search-5.db` index queries.

pub(super) use crate::desktop::agents::catalog::{harness_of, is_agent_id as is_valid_agent_id};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Statement};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::count_match_byte_spans;

use super::fold::build_snippet;
use super::session::title_without_ahead;

pub(super) const ERR_FAILED: &str = "request_failed";
pub(super) const ERR_RESTRICTED: &str = "operation_restricted";
pub(super) const ERR_CONFLICT: &str = "conflict";
pub(super) const ERR_CANCELLED: &str = "cancelled";
pub(super) const SEARCH_INDEX_FILE: &str = "search-5.db";
pub(super) const INDEX_FORMAT: &str = "5";
pub(super) const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;
pub(super) const MAX_MATCH_SPANS: usize = 2_000;
const MAX_PROJECT_FOLDERS: usize = 64;
const TRIGRAM_MIN_CHARS: usize = 3;
const MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_SMALL_JSON_BYTES: usize = 4 * 1024 * 1024;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 250;
const THREAD_DB_SCHEMA_VERSION: i64 = 20;
const BOT_CONFIG_MAX_VERSION: u64 = 1;
pub(super) const HOST_IS_WINDOWS: bool = cfg!(windows);

#[inline]
pub(super) fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), &'static str> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        Err(ERR_CANCELLED)
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Symlink/reparse-safe filesystem helpers
// ---------------------------------------------------------------------------

pub(super) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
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

pub(super) fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err(ERR_RESTRICTED);
    }
    if profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err(ERR_RESTRICTED);
    }
    for comp in profile.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(ERR_RESTRICTED);
        }
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(ERR_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(ERR_FAILED),
    }
}

pub(super) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err(ERR_RESTRICTED);
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err(ERR_RESTRICTED);
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(ERR_RESTRICTED);
                }
                if is_last {
                    return Ok(Some((current, meta)));
                }
                if !meta.is_dir() {
                    return Err(ERR_RESTRICTED);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ERR_FAILED),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) || !lstat_meta.is_file() {
        return Err(ERR_RESTRICTED);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| ERR_FAILED)?;
    let opened_meta = file.metadata().map_err(|_| ERR_FAILED)?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err(ERR_RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err(ERR_RESTRICTED);
        }
    }
    Ok(file)
}

pub(super) fn read_safe_json(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(ERR_RESTRICTED);
    }
    if meta.len() > max_bytes as u64 {
        return Err(ERR_FAILED);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| ERR_FAILED)?;
    if buf.len() > max_bytes {
        return Err(ERR_FAILED);
    }
    let value: Value = serde_json::from_slice(&buf).map_err(|_| ERR_FAILED)?;
    Ok(Some(value))
}

pub(super) fn open_readonly_db(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<Connection>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(ERR_RESTRICTED);
    }
    // Verify the file handle and SQLite sidecars are not symlinks or reparse points.
    let guard = open_safe_regular_file(&path, &meta)?;
    drop(guard);
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        match fs::symlink_metadata(&side) {
            Ok(side_meta) => {
                if is_symlink_or_reparse(&side_meta) || !side_meta.is_file() {
                    return Err(ERR_RESTRICTED);
                }
                if suffix == "-journal" && side_meta.len() > 0 {
                    return Err(ERR_FAILED);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(ERR_FAILED),
        }
    }
    let conn = super::super::read_database(&path).map_err(|_| ERR_FAILED)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| ERR_FAILED)?;
    Ok(Some(conn))
}

// ---------------------------------------------------------------------------
// Scalar helpers and agent classification
// ---------------------------------------------------------------------------

pub(super) fn json_safe_nonneg_u64(value: &Value) -> Option<u64> {
    let num = value.as_number()?;
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_INT).then_some(i as u64);
    }
    let f = num.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64 {
        Some(f as u64)
    } else {
        None
    }
}

pub(super) fn is_fake_agent_id(agent_id: &str) -> bool {
    agent_id == "fake"
        || agent_id.starts_with("fake~")
        || agent_id == "fake-agent"
        || agent_id.starts_with("fake-agent~")
}

pub(super) fn is_valid_archive_wire_harness(harness: &str) -> bool {
    !harness.is_empty()
        && harness != "fake-agent"
        && harness.len() <= 64
        && harness
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(super) fn listed_set(sessions: &[(String, String)]) -> HashSet<&str> {
    sessions.iter().map(|(id, _)| id.as_str()).collect()
}

pub(super) fn is_listed(sessions: &[(String, String)], session_id: &str) -> bool {
    sessions.iter().any(|(id, _)| id == session_id)
}

// ---------------------------------------------------------------------------
// Persisted session & project metadata for visibility / archival checks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct SessionMeta {
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) acp_session_id: String,
    pub(super) project_path: String,
    pub(super) has_project_path: bool,
    pub(super) project_owner: Option<String>,
    pub(super) scratch: bool,
    pub(super) parent_id: Option<String>,
    pub(super) origin: String,
    pub(super) title: Option<String>,
    pub(super) custom_title: Option<String>,
    pub(super) title_source: Option<String>,
    pub(super) description: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) updated_at: u64,
    pub(super) archived_at: Option<u64>,
    pub(super) has_side: bool,
    pub(super) bot_id: Option<String>,
    pub(super) bot_role: Option<String>,
    pub(super) bot_visibility: Option<String>,
    pub(super) bot_name: Option<String>,
    pub(super) bot_handle: Option<String>,
    pub(super) bot_request_id: Option<String>,
    pub(super) has_non_empty_bot_main: bool,
    pub(super) import_replica: bool,
}

impl SessionMeta {
    pub(super) fn has_readable_stored_thread(&self) -> bool {
        !self.acp_session_id.is_empty() || self.import_replica
    }

    pub(super) fn effective_title(&self) -> Option<String> {
        if let Some(custom) = self.custom_title.as_deref() {
            return Some(custom.to_owned());
        }
        let raw = self.title.as_deref()?;
        if harness_of(&self.agent_id) == "codex"
            && self.origin != "subagent"
            && self.title_source.as_deref() != Some("given")
            && raw.trim() == "/root"
        {
            return None;
        }
        let cleaned = title_without_ahead(raw);
        (!cleaned.is_empty()).then_some(cleaned)
    }

    /// Canonical SHA-256 hex digest matching `signature(s)` in
    /// `native/desktop/preview/live-admin-archives.ts`.
    ///
    /// Hashing the 12-element JSON array keeps the grant signature fixed-width (64 lowercase
    /// hex chars) and avoids placing unredacted titles or bot identifiers in handoff payloads.
    pub(super) fn archive_signature(&self, is_scratch: bool) -> String {
        let canonical = serde_json::json!([
            self.id,
            self.origin,
            self.parent_id,
            self.agent_id,
            self.project_path,
            self.project_owner,
            is_scratch,
            self.archived_at,
            self.updated_at,
            self.effective_title(),
            self.bot_id,
            self.bot_request_id,
        ])
        .to_string();
        let digest = Sha256::digest(canonical.as_bytes());
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    }
}

#[derive(Debug, Clone)]
pub(super) struct ProjectMeta {
    pub(super) path: String,
    pub(super) name: String,
    pub(super) path_key: String,
    pub(super) folder_keys: Vec<String>,
    pub(super) archived: bool,
}

pub(super) struct ProfileCatalog {
    pub(super) sessions_present: bool,
    pub(super) sessions: HashMap<String, SessionMeta>,
    projects: Vec<ProjectMeta>,
    primary_project_by_key: HashMap<String, usize>,
    folder_project_by_key: HashMap<String, usize>,
    scratch_roots: Vec<String>,
    bot_roots: Vec<String>,
    exclude_archived_bot_work: bool,
    bot_show_work_in_projects: HashMap<String, bool>,
}

fn is_safe_bot_segment(bot_id: &str) -> bool {
    !bot_id.is_empty()
        && bot_id != "."
        && bot_id != ".."
        && !bot_id.contains('/')
        && !bot_id.contains('\\')
        && !bot_id.contains('\0')
        && !bot_id.chars().any(char::is_control)
}

fn load_bot_show_work_in_projects(profile: &Path, bot_id: &str) -> Result<bool, &'static str> {
    if !is_safe_bot_segment(bot_id) {
        return Err(ERR_RESTRICTED);
    }
    let Some(raw) = read_safe_json(profile, &["bots", bot_id, "bot.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(false);
    };
    let obj = raw.as_object().ok_or(ERR_FAILED)?;
    if obj.get("id").and_then(Value::as_str) != Some(bot_id) {
        return Err(ERR_FAILED);
    }
    if let Some(ver) = obj.get("version")
        && json_safe_nonneg_u64(ver).is_none_or(|v| v > BOT_CONFIG_MAX_VERSION)
    {
        return Err(ERR_FAILED);
    }
    match obj.get("showWorkInProjects") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        Some(_) => Err(ERR_FAILED),
    }
}

fn strip_windows_prefix(value: &str) -> String {
    let slashed = value.replace('/', "\\");
    if slashed.len() >= 8 && slashed.as_bytes()[..8].eq_ignore_ascii_case(br"\\?\UNC\") {
        format!("\\\\{}", &slashed[8..])
    } else if let Some(rest) = slashed.strip_prefix("\\\\?\\") {
        rest.to_owned()
    } else {
        slashed
    }
}

fn normalize_lexical_segments(body: &str, sep: char, rooted: bool) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for part in body.split(sep) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if let Some(&last) = stack.last()
                && last != ".."
            {
                stack.pop();
            } else if !rooted {
                stack.push("..");
            }
            continue;
        }
        stack.push(part);
    }
    stack.join(&sep.to_string())
}

pub(super) fn normalize_path_key(raw: &str, is_windows: bool) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if is_windows {
        let stripped = strip_windows_prefix(raw);
        let bytes = stripped.as_bytes();
        let normalized = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive = &stripped[..2];
            let rest = &stripped[2..];
            let rooted = rest.starts_with('\\');
            let tail = normalize_lexical_segments(rest, '\\', rooted);
            if rooted {
                if tail.is_empty() {
                    format!("{drive}\\")
                } else {
                    format!("{drive}\\{tail}")
                }
            } else if tail.is_empty() {
                drive.to_owned()
            } else {
                format!("{drive}{tail}")
            }
        } else if let Some(unc_body) = stripped.strip_prefix("\\\\") {
            let mut parts = unc_body.split('\\').filter(|s| !s.is_empty());
            match (parts.next(), parts.next()) {
                (Some(server), Some(share)) => {
                    let rest: Vec<&str> = parts.collect();
                    let tail = normalize_lexical_segments(&rest.join("\\"), '\\', true);
                    if tail.is_empty() {
                        format!("\\\\{server}\\{share}")
                    } else {
                        format!("\\\\{server}\\{share}\\{tail}")
                    }
                }
                _ => stripped,
            }
        } else {
            let rooted = stripped.starts_with('\\');
            let tail = normalize_lexical_segments(&stripped, '\\', rooted);
            if rooted { format!("\\{tail}") } else { tail }
        };
        let mut s = normalized;
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
        s.to_lowercase()
    } else {
        let rooted = raw.starts_with('/');
        let tail = normalize_lexical_segments(raw, '/', rooted);
        let mut s = if rooted { format!("/{tail}") } else { tail };
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    }
}

fn path_in_root(path_key: &str, root_key: &str, is_windows: bool) -> bool {
    if root_key.is_empty() {
        return false;
    }
    if path_key == root_key {
        return true;
    }
    let sep = if is_windows { '\\' } else { '/' };
    if root_key.ends_with(sep) {
        return path_key.starts_with(root_key);
    }
    path_key
        .strip_prefix(root_key)
        .is_some_and(|rest| rest.starts_with(sep))
}

fn root_variants(path: &Path, is_windows: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = path.to_str() {
        let key = normalize_path_key(s, is_windows);
        if !key.is_empty() {
            out.push(key);
        }
    }
    if let Ok(canon) = fs::canonicalize(path)
        && let Some(s) = canon.to_str()
    {
        let key = normalize_path_key(s, is_windows);
        if !key.is_empty() && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

impl ProfileCatalog {
    pub(super) fn load(profile: &Path) -> Result<Self, &'static str> {
        let mut exclude_archived_bot_work = true;
        let mut custom_scratch_root: Option<String> = None;

        if let Some(raw_settings) =
            read_safe_json(profile, &["settings.json"], MAX_SMALL_JSON_BYTES)?
        {
            let obj = raw_settings.as_object().ok_or(ERR_FAILED)?;
            if let Some(v) = obj.get("version")
                && json_safe_nonneg_u64(v).is_none_or(|ver| ver > 1)
            {
                return Err(ERR_FAILED);
            }
            if let Some(general) = obj.get("general").and_then(Value::as_object)
                && let Some(root) = general.get("scratchRoot").and_then(Value::as_str)
                && !root.trim().is_empty()
                && !root.chars().any(char::is_control)
            {
                custom_scratch_root = Some(root.to_owned());
            }
            if let Some(bots) = obj.get("bots").and_then(Value::as_object)
                && let Some(val) = bots
                    .get("searchIncludeArchivedWork")
                    .and_then(Value::as_bool)
            {
                exclude_archived_bot_work = !val;
            }
        }

        let mut scratch_roots = root_variants(&profile.join("scratch"), HOST_IS_WINDOWS);
        if let Some(custom) = custom_scratch_root {
            for v in root_variants(Path::new(&custom), HOST_IS_WINDOWS) {
                if !scratch_roots.contains(&v) {
                    scratch_roots.push(v);
                }
            }
        }
        let bot_roots = root_variants(&profile.join("bots"), HOST_IS_WINDOWS);

        let mut projects = Vec::new();
        let mut primary_project_by_key = HashMap::new();
        let mut folder_project_by_key = HashMap::new();
        if let Some(raw_projects) =
            read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)?
        {
            let obj = raw_projects.as_object().ok_or(ERR_FAILED)?;
            if obj.get("version").and_then(json_safe_nonneg_u64) != Some(1) {
                return Err(ERR_FAILED);
            }
            let list = obj
                .get("projects")
                .and_then(Value::as_array)
                .ok_or(ERR_FAILED)?;
            for item in list {
                let Some(rec) = item.as_object() else {
                    return Err(ERR_FAILED);
                };
                let Some(p) = rec.get("path").and_then(Value::as_str) else {
                    return Err(ERR_FAILED);
                };
                let name = rec
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let path_key = normalize_path_key(p, HOST_IS_WINDOWS);
                let mut folder_keys = vec![path_key.clone()];
                if let Some(folders) = rec.get("folders").and_then(Value::as_array) {
                    for f in folders {
                        if folder_keys.len() > MAX_PROJECT_FOLDERS {
                            break;
                        }
                        if let Some(fs_str) = f.as_str()
                            && !fs_str.is_empty()
                            && !fs_str.chars().any(char::is_control)
                        {
                            let fk = normalize_path_key(fs_str, HOST_IS_WINDOWS);
                            if !fk.is_empty() && !folder_keys.contains(&fk) {
                                folder_keys.push(fk);
                            }
                        }
                    }
                }
                let archived = rec.get("archivedAt").is_some_and(|v| !v.is_null());
                let idx = projects.len();
                primary_project_by_key
                    .entry(path_key.clone())
                    .or_insert(idx);
                for fk in folder_keys.iter().skip(1) {
                    folder_project_by_key.entry(fk.clone()).or_insert(idx);
                }
                projects.push(ProjectMeta {
                    path: p.to_owned(),
                    name,
                    path_key,
                    folder_keys,
                    archived,
                });
            }
        }

        let mut sessions_present = false;
        let mut sessions = HashMap::new();
        if let Some(raw_sessions) =
            read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)?
        {
            sessions_present = true;
            let obj = raw_sessions.as_object().ok_or(ERR_FAILED)?;
            if obj.get("version").and_then(json_safe_nonneg_u64) != Some(1) {
                return Err(ERR_FAILED);
            }
            let list = obj
                .get("sessions")
                .and_then(Value::as_array)
                .ok_or(ERR_FAILED)?;
            for item in list {
                let Some(rec) = item.as_object() else {
                    return Err(ERR_FAILED);
                };
                let id = rec
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or(ERR_FAILED)?
                    .to_owned();
                let agent_id = rec
                    .get("agentId")
                    .and_then(Value::as_str)
                    .ok_or(ERR_FAILED)?
                    .to_owned();
                let acp_session_id = rec
                    .get("acpSessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let (project_path, has_project_path) =
                    match rec.get("projectPath").and_then(Value::as_str) {
                        Some(p) => (p.to_owned(), true),
                        None => (String::new(), false),
                    };
                let project_owner = rec
                    .get("projectOwner")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let scratch = rec.get("scratch").and_then(Value::as_bool) == Some(true);
                let parent_id = rec
                    .get("parentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let raw_origin = rec
                    .get("origin")
                    .and_then(Value::as_str)
                    .ok_or(ERR_FAILED)?;
                let has_task = rec
                    .get("task")
                    .and_then(Value::as_object)
                    .is_some_and(|t| t.get("taskId").and_then(Value::as_str).is_some());
                let origin = if raw_origin == "user" && has_task {
                    "task".to_owned()
                } else {
                    raw_origin.to_owned()
                };
                let title = rec.get("title").and_then(Value::as_str).map(str::to_owned);
                let custom_title = rec
                    .get("customTitle")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let title_source = rec
                    .get("titleSource")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let description = rec
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let branch = rec
                    .get("worktree")
                    .and_then(Value::as_object)
                    .and_then(|wt| wt.get("branch"))
                    .and_then(Value::as_str)
                    .or_else(|| rec.get("branch").and_then(Value::as_str))
                    .map(str::to_owned);
                let updated_at = rec
                    .get("updatedAt")
                    .and_then(json_safe_nonneg_u64)
                    .unwrap_or(0);
                let archived_at = match rec.get("archivedAt") {
                    None | Some(Value::Null) => None,
                    Some(v) => Some(json_safe_nonneg_u64(v).ok_or(ERR_FAILED)?),
                };
                let has_side = rec.get("side").is_some_and(|v| !v.is_null());
                let bot = rec.get("bot").and_then(Value::as_object);
                let bot_id = bot
                    .and_then(|b| b.get("botId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_role = bot
                    .and_then(|b| b.get("role"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_visibility = bot
                    .and_then(|b| b.get("visibility"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_name = bot
                    .and_then(|b| b.get("botName"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_handle = bot
                    .and_then(|b| b.get("botHandle"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_request_id = bot
                    .and_then(|b| b.get("requestId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let has_non_empty_bot_main = origin == "bot_main"
                    && (rec.get("hasMessages").and_then(Value::as_bool) == Some(true)
                        || rec.get("lastTurn").is_some_and(|v| !v.is_null())
                        || rec.get("cache").is_some_and(|v| !v.is_null())
                        || rec
                            .get("queue")
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty())
                        || rec
                            .get("pendingInterSession")
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty())
                        || custom_title.is_some()
                        || title_source.as_deref() == Some("agent"));
                let import_replica = rec
                    .get("importInfo")
                    .and_then(Value::as_object)
                    .and_then(|info| info.get("tier"))
                    .and_then(Value::as_str)
                    == Some("replica");

                let meta = SessionMeta {
                    id: id.clone(),
                    agent_id,
                    acp_session_id,
                    project_path,
                    has_project_path,
                    project_owner,
                    scratch,
                    parent_id,
                    origin,
                    title,
                    custom_title,
                    title_source,
                    description,
                    branch,
                    updated_at,
                    archived_at,
                    has_side,
                    bot_id,
                    bot_role,
                    bot_visibility,
                    bot_name,
                    bot_handle,
                    bot_request_id,
                    has_non_empty_bot_main,
                    import_replica,
                };
                if sessions.insert(id, meta).is_some() {
                    return Err(ERR_FAILED);
                }
            }
        }

        let mut bot_show_work_in_projects = HashMap::new();
        for record in sessions.values() {
            if record.origin == "bot_work"
                && record.bot_visibility.is_none()
                && let Some(bot_id) = record.bot_id.as_deref()
                && !bot_show_work_in_projects.contains_key(bot_id)
            {
                let shown = load_bot_show_work_in_projects(profile, bot_id)?;
                bot_show_work_in_projects.insert(bot_id.to_owned(), shown);
            }
        }

        Ok(Self {
            sessions_present,
            sessions,
            projects,
            primary_project_by_key,
            folder_project_by_key,
            scratch_roots,
            bot_roots,
            exclude_archived_bot_work,
            bot_show_work_in_projects,
        })
    }

    /// Walks `parent_id` with cycle protection and returns the nearest archived record
    /// (self or ancestor), matching `archiveRoot(summary, related)` in `live-admin-archives.ts`.
    pub(super) fn archive_root<'a>(&'a self, record: &'a SessionMeta) -> Option<&'a SessionMeta> {
        let mut current = Some(record);
        let mut seen = HashSet::new();
        while let Some(rec) = current {
            if !seen.insert(rec.id.as_str()) {
                break;
            }
            if rec.archived_at.is_some() {
                return Some(rec);
            }
            current = rec
                .parent_id
                .as_deref()
                .and_then(|pid| self.sessions.get(pid));
        }
        None
    }

    /// Archived itself or under an archived parent, with cycle protection.
    pub(super) fn is_archived(&self, record: &SessionMeta) -> bool {
        self.archive_root(record).is_some()
    }

    fn find_primary_project(&self, folder_path: &str) -> Option<&ProjectMeta> {
        let key = normalize_path_key(folder_path, HOST_IS_WINDOWS);
        self.primary_project_by_key
            .get(&key)
            .and_then(|&idx| self.projects.get(idx))
    }

    /// Finds the canonical project for `folder_path`, preferring a project's primary `path`
    /// over another project's secondary `folders` entry, matching `SessionManager::findProjectByPath`.
    pub(super) fn find_project_by_path(&self, folder_path: &str) -> Option<&ProjectMeta> {
        let key = normalize_path_key(folder_path, HOST_IS_WINDOWS);
        self.primary_project_by_key
            .get(&key)
            .or_else(|| self.folder_project_by_key.get(&key))
            .and_then(|&idx| self.projects.get(idx))
    }

    /// Resolves a session's registered project matching `SessionManager::findRegisteredProjectOf`:
    /// honors `projectOwner` only while that owner still contains `projectPath` (as primary or
    /// secondary root); otherwise resolves by `projectPath` (primary before secondary), falling
    /// back to `projectOwner` only when no project owns `projectPath`.
    fn find_registered_project(&self, record: &SessionMeta) -> Option<&ProjectMeta> {
        let starter = record
            .project_owner
            .as_deref()
            .and_then(|owner| self.find_primary_project(owner));
        if let Some(owner) = starter {
            let folder_key = normalize_path_key(&record.project_path, HOST_IS_WINDOWS);
            if owner.path_key == folder_key || owner.folder_keys.iter().any(|fk| fk == &folder_key)
            {
                return Some(owner);
            }
        }
        self.find_project_by_path(&record.project_path).or(starter)
    }

    pub(super) fn is_scratch(&self, record: &SessionMeta) -> bool {
        let key = normalize_path_key(&record.project_path, HOST_IS_WINDOWS);
        if record.scratch
            || self
                .scratch_roots
                .iter()
                .any(|root| path_in_root(&key, root, HOST_IS_WINDOWS))
        {
            return true;
        }
        if record.origin != "user"
            || !self
                .bot_roots
                .iter()
                .any(|root| path_in_root(&key, root, HOST_IS_WINDOWS))
        {
            return false;
        }
        if let Some(pid) = record.parent_id.as_deref() {
            let Some(parent) = self.sessions.get(pid) else {
                return false;
            };
            if parent.origin != "user" || !self.is_scratch(parent) {
                return false;
            }
        }
        self.find_registered_project(record).is_none()
    }

    pub(super) fn owning_project(&self, record: &SessionMeta) -> Option<&ProjectMeta> {
        if self.is_scratch(record) {
            return None;
        }
        self.find_registered_project(record)
    }

    pub(super) fn is_project_archived(&self, record: &SessionMeta) -> bool {
        if self.is_scratch(record) {
            return false;
        }
        self.owning_project(record).is_some_and(|p| p.archived)
    }

    pub(super) fn is_bot_work_visible(&self, record: &SessionMeta) -> Result<bool, &'static str> {
        if record.origin != "bot_work" {
            return Ok(true);
        }
        match record.bot_visibility.as_deref() {
            Some("project") => Ok(true),
            Some("bot_private") => Ok(false),
            None => match record.bot_id.as_deref() {
                None => Ok(false),
                Some(bot_id) => self
                    .bot_show_work_in_projects
                    .get(bot_id)
                    .copied()
                    .ok_or(ERR_FAILED),
            },
            Some(_) => Err(ERR_FAILED),
        }
    }

    pub(super) fn validate_bot_work_visibility(&self) -> Result<(), &'static str> {
        for record in self.sessions.values() {
            let _ = self.is_bot_work_visible(record)?;
        }
        Ok(())
    }

    /// Returns all session IDs excluded from the derived `search-5.db` index, matching
    /// `ThreadPages::searchExcludedSessionIds`.
    pub(super) fn excluded_session_ids(&self) -> HashSet<String> {
        self.sessions
            .values()
            .filter(|rec| self.is_search_index_excluded(rec))
            .map(|rec| rec.id.clone())
            .collect()
    }

    pub(super) fn is_search_index_excluded(&self, record: &SessionMeta) -> bool {
        if record.has_side {
            return true;
        }
        if !self.exclude_archived_bot_work {
            return false;
        }
        if record.bot_role.as_deref() == Some("main") {
            return false;
        }
        if record.origin == "bot_work" {
            return self.is_archived(record);
        }
        if record.origin != "subagent" || !self.is_archived(record) {
            return false;
        }
        let mut current = Some(record);
        let mut seen = HashSet::new();
        while let Some(rec) = current {
            if rec.origin != "subagent" {
                return rec.origin == "bot_work" && rec.bot_role.as_deref() != Some("main");
            }
            if !seen.insert(rec.id.as_str()) {
                return false;
            }
            current = rec
                .parent_id
                .as_deref()
                .and_then(|pid| self.sessions.get(pid));
        }
        false
    }

    /// Evaluates whether a session is eligible for global search, matching
    /// `ThreadPages::searchable(sessionId, includeArchived)`. Returns `Err("request_failed")` if
    /// a `bot_work` session holds an invalid visibility marker or missing bot visibility state.
    pub(super) fn is_searchable(
        &self,
        session_id: &str,
        include_archived: bool,
    ) -> Result<bool, &'static str> {
        let Some(record) = self.sessions.get(session_id) else {
            return Ok(false);
        };
        if record.origin == "subagent" || is_fake_agent_id(&record.agent_id) {
            return Ok(false);
        }
        if !self.is_bot_work_visible(record)? {
            return Ok(false);
        }
        if self.is_search_index_excluded(record) {
            return Ok(false);
        }
        if !include_archived && (self.is_archived(record) || self.is_project_archived(record)) {
            return Ok(false);
        }
        Ok(true)
    }

    /// Canonical archive grant signature using catalog-resolved `scratch` state, matching
    /// `signature(summary)` in `native/desktop/preview/live-admin-archives.ts`.
    pub(super) fn archive_signature(&self, record: &SessionMeta) -> String {
        record.archive_signature(self.is_scratch(record))
    }

    /// Evaluates whether a record is eligible for Settings > Archived / archived title search,
    /// matching `ArchivedList::isArchivedListOrigin` and `ArchivedLibrary::projectItem`.
    pub(super) fn is_archived_list_eligible(
        &self,
        record: &SessionMeta,
    ) -> Result<bool, &'static str> {
        if record.has_side
            || !record.has_project_path
            || !matches!(record.origin.as_str(), "user" | "bot_main" | "bot_work")
            || !is_valid_agent_id(&record.agent_id)
            || is_fake_agent_id(&record.agent_id)
        {
            return Ok(false);
        }
        if record.origin == "bot_main" && !record.has_non_empty_bot_main {
            return Ok(false);
        }
        if !self.is_bot_work_visible(record)? {
            return Ok(false);
        }
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Read-only `threads.db` helpers
// ---------------------------------------------------------------------------

pub(super) struct ThreadsSchema {
    pub(super) has_json_zstd: bool,
    pub(super) has_outline_titles: bool,
    pub(super) has_workflow_tasks: bool,
}

pub(super) struct ThreadHeader {
    pub(super) agent_id: String,
    pub(super) acp_session_id: String,
    pub(super) session_json: String,
    pub(super) updated_at: i64,
}

pub(super) fn open_threads_db(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some(conn) = open_readonly_db(profile, &["state", "threads.db"])? else {
        return Ok(None);
    };
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| ERR_FAILED)?;
    if user_version < 0 || user_version > THREAD_DB_SCHEMA_VERSION {
        return Err(ERR_FAILED);
    }
    Ok(Some(conn))
}

pub(super) fn inspect_threads_schema(conn: &Connection) -> Result<ThreadsSchema, &'static str> {
    let mut has_threads = false;
    let mut has_entries = false;
    let mut has_outline_titles = false;
    let mut has_workflow_tasks = false;
    {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .map_err(|_| ERR_FAILED)?;
        let mut rows = stmt.query([]).map_err(|_| ERR_FAILED)?;
        while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
            let name: String = row.get(0).map_err(|_| ERR_FAILED)?;
            match name.as_str() {
                "threads" => has_threads = true,
                "entries" => has_entries = true,
                "outline_titles" => has_outline_titles = true,
                "workflow_tasks" => has_workflow_tasks = true,
                _ => {}
            }
        }
    }
    if !has_threads || !has_entries {
        return Err(ERR_FAILED);
    }
    let mut has_json_zstd = false;
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(entries)")
            .map_err(|_| ERR_FAILED)?;
        let mut rows = stmt.query([]).map_err(|_| ERR_FAILED)?;
        while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
            let col_name: String = row.get(1).map_err(|_| ERR_FAILED)?;
            if col_name == "json_zstd" {
                has_json_zstd = true;
            }
        }
    }
    Ok(ThreadsSchema {
        has_json_zstd,
        has_outline_titles,
        has_workflow_tasks,
    })
}

pub(super) struct ThreadState {
    pub(super) updated_at: i64,
}

pub(super) fn read_thread_states(
    conn: &Connection,
) -> Result<HashMap<String, ThreadState>, &'static str> {
    let mut stmt = conn
        .prepare("SELECT session_id, updated_at FROM threads")
        .map_err(|_| ERR_FAILED)?;
    let mut rows = stmt.query([]).map_err(|_| ERR_FAILED)?;
    let mut out = HashMap::new();
    while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
        let session_id: String = row.get(0).map_err(|_| ERR_FAILED)?;
        let updated_at: i64 = row.get(1).map_err(|_| ERR_FAILED)?;
        out.insert(session_id, ThreadState { updated_at });
    }
    Ok(out)
}

pub(super) fn read_thread_state(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<ThreadState>, &'static str> {
    conn.query_row(
        "SELECT updated_at FROM threads WHERE session_id = ?1",
        [session_id],
        |row| {
            Ok(ThreadState {
                updated_at: row.get(0)?,
            })
        },
    )
    .optional()
    .map_err(|_| ERR_FAILED)
}

pub(super) fn read_thread_header(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<ThreadHeader>, &'static str> {
    conn.query_row(
        "SELECT agent_id, acp_session_id, session_json, updated_at \
         FROM threads WHERE session_id = ?1",
        [session_id],
        |row| {
            Ok(ThreadHeader {
                agent_id: row.get(0)?,
                acp_session_id: row.get(1)?,
                session_json: row.get(2)?,
                updated_at: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(|_| ERR_FAILED)
}

pub(super) fn read_column(
    row: &rusqlite::Row<'_>,
    column: usize,
    has_zstd: bool,
) -> Result<String, &'static str> {
    super::super::entries::read_column(row, column, has_zstd).map_err(|_| ERR_FAILED)
}

// ---------------------------------------------------------------------------
// Read-only `search-5.db` queries
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct SearchCandidate {
    pub(super) session_id: String,
    pub(super) pos: i64,
    pub(super) matches: i64,
    pub(super) updated_at: i64,
}

#[derive(Debug, Clone)]
pub(super) struct SearchSnippet {
    pub(super) entry_id: String,
    pub(super) role: String,
    pub(super) snippet: String,
}

#[derive(Debug, Clone)]
pub(super) struct SessionFindHit {
    pub(super) entry_id: String,
    pub(super) role: String,
    pub(super) occurrences: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BuildProgress {
    pub(super) done: i64,
    pub(super) total: i64,
}

pub(super) enum SearchIndexProbe {
    Missing,
    Ready(SearchIndexDb),
    Damaged,
}

pub(super) struct SearchIndexDb {
    conn: Connection,
    has_fts: bool,
}

fn fts_phrase(word: &str) -> String {
    let mut out = String::with_capacity(word.len() + 2);
    out.push('"');
    for ch in word.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
    out
}

fn bind_sql_values(stmt: &mut Statement<'_>, params: &[SqlValue]) -> Result<(), &'static str> {
    stmt.clear_bindings();
    for (idx, value) in params.iter().enumerate() {
        stmt.raw_bind_parameter(idx + 1, value)
            .map_err(|_| ERR_FAILED)?;
    }
    Ok(())
}

fn probe_search_db_sidecars(profile: &Path) -> Result<bool, &'static str> {
    let mut has_any = false;
    for suffix in ["search-5.db-wal", "search-5.db-shm", "search-5.db-journal"] {
        if let Some((_, meta)) = probe_rel_entry(profile, &["state", suffix])? {
            if !meta.is_file() {
                return Err(ERR_RESTRICTED);
            }
            if meta.len() > 0 {
                has_any = true;
            }
        }
    }
    Ok(has_any)
}

impl SearchIndexDb {
    /// Probes `<profile>/state/search-5.db` read-only, distinguishing missing, healthy, and
    /// damaged/incompatible regular files from symlink/reparse or I/O safety errors (`Err`).
    pub(super) fn probe(profile: &Path) -> Result<SearchIndexProbe, &'static str> {
        let Some((path, meta)) = probe_rel_entry(profile, &["state", SEARCH_INDEX_FILE])? else {
            return if probe_search_db_sidecars(profile)? {
                Ok(SearchIndexProbe::Damaged)
            } else {
                Ok(SearchIndexProbe::Missing)
            };
        };
        if !meta.is_file() {
            return Err(ERR_RESTRICTED);
        }
        // Reject symlink / reparse point swaps before handing the path to SQLite.
        let guard = open_safe_regular_file(&path, &meta)?;
        drop(guard);

        for suffix in ["-wal", "-shm", "-journal"] {
            let mut side = path.as_os_str().to_owned();
            side.push(suffix);
            match fs::symlink_metadata(&side) {
                Ok(side_meta) => {
                    if is_symlink_or_reparse(&side_meta) || !side_meta.is_file() {
                        return Err(ERR_RESTRICTED);
                    }
                    if suffix == "-journal" && side_meta.len() > 0 {
                        return Ok(SearchIndexProbe::Damaged);
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err(ERR_FAILED),
            }
        }

        let Ok(conn) = super::super::read_database(&path) else {
            return Ok(SearchIndexProbe::Damaged);
        };
        if conn
            .busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .is_err()
        {
            return Err(ERR_FAILED);
        }
        let mut format_ok = false;
        let mut fts_meta = false;
        {
            let Ok(mut stmt) = conn.prepare("SELECT key, value FROM meta") else {
                return Ok(SearchIndexProbe::Damaged);
            };
            let Ok(mut rows) = stmt.query([]) else {
                return Ok(SearchIndexProbe::Damaged);
            };
            loop {
                match rows.next() {
                    Ok(Some(row)) => {
                        let Ok(key) = row.get::<_, String>(0) else {
                            return Ok(SearchIndexProbe::Damaged);
                        };
                        let Ok(val) = row.get::<_, String>(1) else {
                            return Ok(SearchIndexProbe::Damaged);
                        };
                        match key.as_str() {
                            "format" => format_ok = val == INDEX_FORMAT,
                            "fts" => fts_meta = val == "1",
                            _ => {}
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return Ok(SearchIndexProbe::Damaged),
                }
            }
        }
        if !format_ok {
            return Ok(SearchIndexProbe::Damaged);
        }
        if conn
            .prepare("SELECT session_id, updated_at FROM source LIMIT 0")
            .is_err()
        {
            return Ok(SearchIndexProbe::Damaged);
        }
        if conn
            .prepare(
                "SELECT session_id, pos, entry_id, role, global, text, folded FROM message LIMIT 0",
            )
            .is_err()
        {
            return Ok(SearchIndexProbe::Damaged);
        }
        let has_fts = if fts_meta {
            match conn.prepare("SELECT 1 FROM message_fts LIMIT 0") {
                Ok(_) => true,
                Err(err) => {
                    let msg = err.to_string().to_ascii_lowercase();
                    if msg.contains("no such module") || msg.contains("no such tokenizer") {
                        false
                    } else {
                        return Ok(SearchIndexProbe::Damaged);
                    }
                }
            }
        } else {
            false
        };
        Ok(SearchIndexProbe::Ready(Self { conn, has_fts }))
    }

    pub(super) fn open(profile: &Path) -> Result<Option<Self>, &'static str> {
        match Self::probe(profile)? {
            SearchIndexProbe::Missing => Ok(None),
            SearchIndexProbe::Ready(db) => Ok(Some(db)),
            SearchIndexProbe::Damaged => Err(ERR_FAILED),
        }
    }

    pub(super) fn build(&self) -> Result<Option<BuildProgress>, &'static str> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM meta WHERE key IN ('build_done', 'build_total')")
            .map_err(|_| ERR_FAILED)?;
        let mut rows = stmt.query([]).map_err(|_| ERR_FAILED)?;
        let mut done: Option<i64> = None;
        let mut total: Option<i64> = None;
        while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
            let key = row
                .get_ref(0)
                .map_err(|_| ERR_FAILED)?
                .as_str()
                .map_err(|_| ERR_FAILED)?;
            let val = row
                .get_ref(1)
                .map_err(|_| ERR_FAILED)?
                .as_str()
                .map_err(|_| ERR_FAILED)?;
            if let Ok(parsed) = val.parse::<i64>() {
                match key {
                    "build_done" => done = Some(parsed),
                    "build_total" => total = Some(parsed),
                    _ => {}
                }
            }
        }
        Ok(match (done, total) {
            (Some(done), Some(total)) => Some(BuildProgress { done, total }),
            _ => None,
        })
    }

    pub(super) fn marks(&self) -> Result<HashMap<String, i64>, &'static str> {
        let mut stmt = self
            .conn
            .prepare("SELECT session_id, updated_at FROM source")
            .map_err(|_| ERR_FAILED)?;
        let mut rows = stmt.query([]).map_err(|_| ERR_FAILED)?;
        let mut out = HashMap::new();
        while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
            let session_id: String = row.get(0).map_err(|_| ERR_FAILED)?;
            let updated_at: i64 = row.get(1).map_err(|_| ERR_FAILED)?;
            out.insert(session_id, updated_at);
        }
        Ok(out)
    }

    pub(super) fn mark(&self, session_id: &str) -> Result<Option<i64>, &'static str> {
        self.conn
            .query_row(
                "SELECT updated_at FROM source WHERE session_id = ?1",
                [session_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| ERR_FAILED)
    }

    pub(super) fn find(
        &self,
        words: &[String],
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<SearchCandidate>, &'static str> {
        if words.is_empty() {
            return Ok(Vec::new());
        }
        check_cancelled(cancel)?;
        let mut long: Vec<&str> = Vec::new();
        let mut short: Vec<&str> = Vec::new();
        for word in words {
            if self.has_fts && word.chars().count() >= TRIGRAM_MIN_CHARS {
                long.push(word.as_str());
            } else {
                short.push(word.as_str());
            }
        }
        let mut conditions = Vec::with_capacity(1 + usize::from(!long.is_empty()) + short.len());
        let mut params: Vec<SqlValue> =
            Vec::with_capacity(usize::from(!long.is_empty()) + short.len());
        conditions.push("global = 1");
        if !long.is_empty() {
            conditions.push("id IN (SELECT rowid FROM message_fts WHERE message_fts MATCH ?)");
            let query = long
                .iter()
                .map(|word| fts_phrase(word))
                .collect::<Vec<_>>()
                .join(" AND ");
            params.push(SqlValue::Text(query));
        }
        for word in &short {
            conditions.push("instr(folded, ?) > 0");
            params.push(SqlValue::Text((*word).to_owned()));
        }
        let sql = format!(
            "SELECT found.session_id, found.pos, found.matches, source.updated_at \
             FROM ( \
               SELECT session_id, max(pos) AS pos, count(*) AS matches FROM message \
               WHERE {} GROUP BY session_id \
             ) AS found JOIN source ON source.session_id = found.session_id \
             ORDER BY source.updated_at DESC",
            conditions.join(" AND ")
        );
        let mut stmt = self.conn.prepare(&sql).map_err(|_| ERR_FAILED)?;
        bind_sql_values(&mut stmt, &params)?;
        let mut rows = stmt.raw_query();
        let mut out = Vec::new();
        let mut seen_rows = 0usize;
        while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
            if seen_rows & 63 == 0 {
                check_cancelled(cancel)?;
            }
            seen_rows += 1;
            out.push(SearchCandidate {
                session_id: row.get(0).map_err(|_| ERR_FAILED)?,
                pos: row.get(1).map_err(|_| ERR_FAILED)?,
                matches: row.get(2).map_err(|_| ERR_FAILED)?,
                updated_at: row.get(3).map_err(|_| ERR_FAILED)?,
            });
        }
        Ok(out)
    }

    pub(super) fn snippets(
        &self,
        word: &str,
        picks: &[&SearchCandidate],
        cancel: Option<&AtomicBool>,
    ) -> Result<HashMap<String, SearchSnippet>, &'static str> {
        if picks.is_empty() {
            return Ok(HashMap::new());
        }
        check_cancelled(cancel)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT entry_id, role, text, folded FROM message WHERE session_id = ?1 AND pos = ?2",
            )
            .map_err(|_| ERR_FAILED)?;
        let mut out = HashMap::with_capacity(picks.len());
        for pick in picks {
            check_cancelled(cancel)?;
            let mut rows = stmt
                .query(rusqlite::params![pick.session_id.as_str(), pick.pos])
                .map_err(|_| ERR_FAILED)?;
            let Some(row) = rows.next().map_err(|_| ERR_FAILED)? else {
                continue;
            };
            let entry_id: String = row.get(0).map_err(|_| ERR_FAILED)?;
            let role_raw = row
                .get_ref(1)
                .map_err(|_| ERR_FAILED)?
                .as_str()
                .map_err(|_| ERR_FAILED)?;
            let role = if role_raw == "user" {
                "user".to_owned()
            } else {
                "agent".to_owned()
            };
            let text_raw = row
                .get_ref(2)
                .map_err(|_| ERR_FAILED)?
                .as_str()
                .map_err(|_| ERR_FAILED)?;
            let folded = row
                .get_ref(3)
                .map_err(|_| ERR_FAILED)?
                .as_str()
                .map_err(|_| ERR_FAILED)?;
            let text = if text_raw.is_empty() {
                folded
            } else {
                text_raw
            };
            let snippet = build_snippet(text, folded, word, true);
            out.insert(
                pick.session_id.clone(),
                SearchSnippet {
                    entry_id,
                    role,
                    snippet,
                },
            );
        }
        Ok(out)
    }

    pub(super) fn find_in(
        &self,
        session_id: &str,
        words: &[String],
        limit: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Vec<SessionFindHit>, bool), &'static str> {
        if words.is_empty() || limit == 0 {
            return Ok((Vec::new(), false));
        }
        check_cancelled(cancel)?;
        let mut hit_words: Vec<String> = words.iter().filter(|w| !w.is_empty()).cloned().collect();
        hit_words.sort_unstable();
        hit_words.dedup();

        let mut sql =
            String::from("SELECT entry_id, role, folded FROM message WHERE session_id = ?");
        for _ in words {
            sql.push_str(" AND instr(folded, ?) > 0");
        }
        sql.push_str(" ORDER BY pos DESC LIMIT ?");

        let mut params = Vec::with_capacity(words.len() + 2);
        params.push(SqlValue::Text(session_id.to_owned()));
        for word in words {
            params.push(SqlValue::Text(word.clone()));
        }
        params.push(SqlValue::Integer((limit as i64).saturating_add(1)));

        let mut stmt = self.conn.prepare(&sql).map_err(|_| ERR_FAILED)?;
        bind_sql_values(&mut stmt, &params)?;
        let mut rows = stmt.raw_query();
        let mut matches = Vec::with_capacity(limit.min(64));
        let mut capped = false;
        let mut seen_rows = 0usize;
        while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
            if seen_rows & 63 == 0 {
                check_cancelled(cancel)?;
            }
            seen_rows += 1;
            if matches.len() >= limit {
                capped = true;
                break;
            }
            let entry_id: String = row.get(0).map_err(|_| ERR_FAILED)?;
            let role_raw = row
                .get_ref(1)
                .map_err(|_| ERR_FAILED)?
                .as_str()
                .map_err(|_| ERR_FAILED)?;
            let role = if role_raw == "user" {
                "user".to_owned()
            } else {
                "agent".to_owned()
            };
            let folded = row
                .get_ref(2)
                .map_err(|_| ERR_FAILED)?
                .as_str()
                .map_err(|_| ERR_FAILED)?;
            let occurrences =
                count_match_byte_spans(folded, &hit_words, MAX_MATCH_SPANS).max(1) as u32;
            matches.push(SessionFindHit {
                entry_id,
                role,
                occurrences,
            });
        }
        matches.reverse();
        Ok((matches, capped))
    }
}
