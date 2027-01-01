//! Safe profile, `sessions.json`, `projects.json`, and `threads.db` readers
//! (plus bounded `outline_titles` persistence) for desktop thread insights.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::desktop::account::store::{AccountLoadState, read_account_state};
use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::entries::read_column;
use crate::desktop::history::{json_finite_nonneg_f64, json_safe_nonneg_i64, trim_js};
use crate::desktop::read_database;

use super::text::{
    OUTLINE_TEXT_UNITS, first_line, github_links, github_reference_key, message_anchor,
    parse_session_id, slice_utf16, strip_legacy_bot_context, title_without_ahead,
};

pub(crate) const PAGE_ENTRIES: usize = 60;
pub(crate) const PAGE_LIMIT: usize = 500;
const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 250;
const OUTPUT_REFERENCES_LIMIT: usize = 50;
const OUTPUT_REPLY_MAX_UNITS: usize = 600;
const MAX_ANCHOR_SCAN_ROWS: usize = 50_000;

pub(crate) fn is_fake_agent(agent_id: &str) -> bool {
    agent_id == "fake"
        || agent_id.starts_with("fake~")
        || agent_id == "fake-agent"
        || agent_id.starts_with("fake-agent~")
        || (is_agent_id(agent_id) && harness_of(agent_id) == "fake-agent")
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

pub(crate) fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("request_failed");
    }
    for comp in profile.components() {
        if matches!(comp, Component::ParentDir) {
            return Err("request_failed");
        }
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

pub(crate) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err("request_failed");
    }
    let mut cur = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err("request_failed");
        }
        cur.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("request_failed");
                }
                if is_last {
                    return Ok(Some((cur, meta)));
                }
                if !meta.is_dir() {
                    return Err("request_failed");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) || !lstat_meta.is_file() {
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
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err("request_failed");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err("request_failed");
        }
    }
    Ok(file)
}

pub(crate) fn read_safe_json(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err("request_failed");
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("request_failed");
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|_| "request_failed")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionProviderRef {
    pub(crate) provider_id: String,
    pub(crate) model: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SessionRecord {
    pub(crate) agent_id: String,
    pub(crate) acp_session_id: String,
    pub(crate) project_path: String,
    pub(crate) project_owner: Option<String>,
    pub(crate) worktree_cwd: Option<String>,
    pub(crate) config_dir: Option<String>,
    pub(crate) parent_id: Option<String>,
    pub(crate) origin: String,
    pub(crate) scratch: bool,
    pub(crate) archived_at: Option<u64>,
    pub(crate) import_replica: bool,
    pub(crate) dismissed_references: Vec<String>,
    pub(crate) model_override: Option<String>,
    pub(crate) provider: Option<SessionProviderRef>,
}

impl SessionRecord {
    pub(crate) fn has_readable_stored_thread(&self) -> bool {
        !self.acp_session_id.is_empty() || self.import_replica
    }

    pub(crate) fn work_dir(&self) -> &str {
        self.worktree_cwd
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.project_path)
    }

    pub(crate) fn dismissed_reference_keys(&self) -> HashSet<String> {
        let mut keys = HashSet::new();
        for url in &self.dismissed_references {
            if let Some(key) = github_reference_key(url) {
                keys.insert(key);
            }
        }
        keys
    }
}

pub(crate) struct SessionCatalog {
    pub(crate) sessions: HashMap<String, SessionRecord>,
    archived_projects: HashSet<String>,
}

fn normalize_path_key(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let body = if trimmed.is_empty() { raw } else { trimmed };
    if cfg!(windows) {
        body.replace('\\', "/").to_ascii_lowercase()
    } else {
        body.to_owned()
    }
}

impl SessionCatalog {
    pub(crate) fn load(profile: &Path) -> Result<Self, &'static str> {
        let mut sessions = HashMap::new();
        if let Some(raw) = read_safe_json(
            profile,
            &["state", "sessions.json"],
            MAX_SESSIONS_JSON_BYTES,
        )? {
            let root = raw.as_object().ok_or("request_failed")?;
            if let Some(ver) = root.get("version")
                && ver.as_u64() != Some(1)
            {
                return Err("request_failed");
            }
            if let Some(raw_sessions) = root.get("sessions") {
                let arr = raw_sessions.as_array().ok_or("request_failed")?;
                for item in arr {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    let Some(id) = obj
                        .get("id")
                        .and_then(Value::as_str)
                        .and_then(parse_session_id)
                    else {
                        continue;
                    };
                    let agent_id = obj
                        .get("agentId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let acp_session_id = obj
                        .get("acpSessionId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let project_path = obj
                        .get("projectPath")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let project_owner = obj
                        .get("projectOwner")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let worktree_cwd = obj
                        .get("worktree")
                        .and_then(Value::as_object)
                        .and_then(|wt| {
                            wt.get("cwd")
                                .and_then(Value::as_str)
                                .or_else(|| wt.get("path").and_then(Value::as_str))
                        })
                        .map(str::to_owned);
                    let config_dir = obj
                        .get("configDir")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let parent_id = obj
                        .get("parentId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let origin = obj
                        .get("origin")
                        .and_then(Value::as_str)
                        .unwrap_or("user")
                        .to_owned();
                    let scratch = obj.get("scratch").and_then(Value::as_bool).unwrap_or(false);
                    let archived_at = obj
                        .get("archivedAt")
                        .and_then(json_safe_nonneg_i64)
                        .map(|v| v as u64);
                    let import_replica = obj
                        .get("importReplica")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let dismissed_references = obj
                        .get("dismissedReferences")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let model_override = obj
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    let provider = obj
                        .get("provider")
                        .and_then(Value::as_object)
                        .and_then(|p| {
                            let provider_id = p
                                .get("providerId")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| {
                                    !s.is_empty()
                                        && s.len() <= 64
                                        && !s.chars().any(char::is_control)
                                })?;
                            let model = p
                                .get("model")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| {
                                    !s.is_empty()
                                        && s.len() <= 256
                                        && !s.chars().any(char::is_control)
                                })
                                .map(str::to_owned);
                            Some(SessionProviderRef {
                                provider_id: provider_id.to_owned(),
                                model,
                            })
                        });

                    sessions.insert(
                        id.to_owned(),
                        SessionRecord {
                            agent_id,
                            acp_session_id,
                            project_path,
                            project_owner,
                            worktree_cwd,
                            config_dir,
                            parent_id,
                            origin,
                            scratch,
                            archived_at,
                            import_replica,
                            dismissed_references,
                            model_override,
                            provider,
                        },
                    );
                }
            }
        }

        let mut archived_projects = HashSet::new();
        if let Some(raw) = read_safe_json(
            profile,
            &["state", "projects.json"],
            MAX_PROJECTS_JSON_BYTES,
        )? {
            let root = raw.as_object().ok_or("request_failed")?;
            if let Some(ver) = root.get("version")
                && ver.as_u64() != Some(1)
            {
                return Err("request_failed");
            }
            if let Some(raw_projects) = root.get("projects") {
                let arr = raw_projects.as_array().ok_or("request_failed")?;
                for item in arr {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    if obj.get("archivedAt").is_some_and(|v| !v.is_null())
                        && let Some(pp) = obj.get("path").and_then(Value::as_str)
                    {
                        archived_projects.insert(normalize_path_key(pp));
                    }
                }
            }
        }

        Ok(Self {
            sessions,
            archived_projects,
        })
    }

    pub(crate) fn is_effectively_archived(&self, record: &SessionRecord) -> bool {
        if record.archived_at.is_some() {
            return true;
        }
        if !record.scratch {
            let owner = record
                .project_owner
                .as_deref()
                .unwrap_or(&record.project_path);
            if !owner.is_empty() && self.archived_projects.contains(&normalize_path_key(owner)) {
                return true;
            }
        }
        let mut cursor = record.parent_id.as_deref();
        let mut hops = 0usize;
        while let Some(pid) = cursor {
            if hops >= 32 {
                break;
            }
            hops += 1;
            let Some(parent) = self.sessions.get(pid) else {
                break;
            };
            if parent.archived_at.is_some() {
                return true;
            }
            cursor = parent.parent_id.as_deref();
        }
        false
    }

    /// Walks `parentId` chain while `origin == "subagent"` to obtain the owning root
    /// session's `acpSessionId`, matching `ThreadPages::requestsTarget`.
    pub(crate) fn root_parent_acp_id<'a>(&'a self, record: &'a SessionRecord) -> Option<&'a str> {
        if record.origin != "subagent" {
            return None;
        }
        let mut cur = Some(record);
        let mut hops = 0usize;
        while let Some(node) = cur {
            if node.origin != "subagent" {
                return (!node.acp_session_id.is_empty()).then_some(node.acp_session_id.as_str());
            }
            if hops >= 32 {
                return None;
            }
            hops += 1;
            cur = node
                .parent_id
                .as_deref()
                .and_then(|id| self.sessions.get(id));
        }
        None
    }
}

pub(crate) fn signed_in_account_id(profile: &Path, cloud_enabled: bool) -> Option<String> {
    if !cloud_enabled {
        return None;
    }
    match read_account_state(profile) {
        AccountLoadState::SignedIn(acct) if !acct.profile.id.is_empty() => Some(acct.profile.id),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ThreadsSchema {
    pub(crate) has_json_zstd: bool,
    pub(crate) has_outline_titles: bool,
    pub(crate) has_artifacts_table: bool,
}

pub(crate) struct ThreadHeader {
    pub(crate) agent_id: String,
    pub(crate) acp_session_id: String,
    pub(crate) session_json: String,
    pub(crate) updated_at: i64,
}

pub(crate) fn open_threads_readonly(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, &["state", "threads.db"])? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    let guard = open_safe_regular_file(&path, &meta)?;
    drop(guard);
    let conn = read_database(&path).map_err(|_| "request_failed")?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| "request_failed")?;
    Ok(Some(conn))
}

pub(crate) fn open_threads_readwrite(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, &["state", "threads.db"])? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&path, flags).map_err(|_| "request_failed")?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| "request_failed")?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| "request_failed")?;
    Ok(Some(conn))
}

pub(crate) fn inspect_schema(conn: &Connection) -> Result<ThreadsSchema, &'static str> {
    let mut has_json_zstd = false;
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(entries)")
            .map_err(|_| "request_failed")?;
        let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
        while let Some(row) = rows.next().map_err(|_| "request_failed")? {
            if let Ok(name) = row.get::<_, String>(1)
                && name == "json_zstd"
            {
                has_json_zstd = true;
            }
        }
    }
    let table_exists = |name: &str| -> Result<bool, &'static str> {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            [name],
            |_| Ok(()),
        )
        .optional()
        .map(|o| o.is_some())
        .map_err(|_| "request_failed")
    };
    Ok(ThreadsSchema {
        has_json_zstd,
        has_outline_titles: table_exists("outline_titles")?,
        has_artifacts_table: table_exists("artifacts")?,
    })
}

pub(crate) fn read_thread_header(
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
    .map_err(|_| "request_failed")
}

pub(crate) fn head_matches_record(header: &ThreadHeader, record: Option<&SessionRecord>) -> bool {
    let Some(rec) = record else {
        return true;
    };
    header.agent_id == rec.agent_id && header.acp_session_id == rec.acp_session_id
}

/// Splits legacy `#156` inline tool artifact links into separate tool + artifact entries,
/// matching `splitLinks` in `src/agent-host/threads/model.ts`.
pub(crate) fn split_legacy_tool_artifact_link(entry: Value) -> Vec<Value> {
    let Some(obj) = entry.as_object() else {
        return vec![entry];
    };
    if obj.get("kind").and_then(Value::as_str) != Some("tool") || !obj.contains_key("artifact") {
        return vec![entry];
    }
    let mut tool = obj.clone();
    let link = tool.remove("artifact");
    let mut out = Vec::with_capacity(2);
    out.push(Value::Object(tool));

    if let Some(lo) = link.as_ref().and_then(Value::as_object)
        && let (Some(art_id), Some(title), Some(action), Some(entry_id)) = (
            lo.get("id").and_then(Value::as_str),
            lo.get("title").and_then(Value::as_str),
            lo.get("action").and_then(Value::as_str),
            obj.get("id").and_then(Value::as_str),
        )
        && matches!(action, "create" | "update" | "restore" | "delete")
    {
        let version = if action == "delete" {
            Value::Null
        } else {
            lo.get("version")
                .filter(|v| v.is_number())
                .cloned()
                .unwrap_or(Value::Null)
        };
        out.push(json!({
            "kind": "artifact",
            "id": format!("a:{entry_id}"),
            "artifactId": art_id,
            "title": title,
            "action": action,
            "version": version,
            "writes": 1,
            "after": entry_id,
        }));
    }
    out
}

/// Strips legacy `<kettu-bot-context>` preamble from a `user` entry's text content parts,
/// and settles streaming flags when the session is idle (not live).
pub(crate) fn normalize_stored_entry(mut entry: Value, is_live: bool) -> Value {
    if let Some(obj) = entry.as_object_mut() {
        let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
        let settle = !is_live && matches!(kind, "agent" | "thought");
        if kind == "user"
            && let Some(content) = obj.get_mut("content").and_then(Value::as_array_mut)
        {
            for part in content.iter_mut() {
                if let Some(po) = part.as_object_mut()
                    && po.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = po.get("text").and_then(Value::as_str)
                {
                    let stripped = strip_legacy_bot_context(text);
                    if stripped.len() != text.len() {
                        po.insert("text".to_owned(), Value::String(stripped.to_owned()));
                    }
                }
            }
        } else if settle && obj.get("streaming") == Some(&Value::Bool(true)) {
            obj.insert("streaming".to_owned(), Value::Bool(false));
        }
    }
    entry
}

fn decode_entry_value(
    row: &rusqlite::Row<'_>,
    json_col: usize,
    has_zstd: bool,
) -> Result<Value, &'static str> {
    let raw = read_column(row, json_col, has_zstd).map_err(|_| "request_failed")?;
    serde_json::from_str::<Value>(&raw).map_err(|_| "request_failed")
}

fn query_turn_from(
    conn: &Connection,
    session_id: &str,
    pos: i64,
) -> Result<Option<i64>, &'static str> {
    conn.query_row(
        "SELECT turn FROM entries WHERE session_id = ?1 AND pos >= ?2 ORDER BY pos LIMIT 1",
        params![session_id, pos],
        |row| row.get(0),
    )
    .optional()
    .map_err(|_| "request_failed")
}

fn query_page_floor(
    conn: &Connection,
    session_id: &str,
    bound: i64,
    offset: i64,
) -> Result<Option<i64>, &'static str> {
    conn.query_row(
        "SELECT pos FROM entries WHERE session_id = ?1 AND pos < ?2 \
         ORDER BY pos DESC LIMIT 1 OFFSET ?3",
        params![session_id, bound, offset],
        |row| row.get(0),
    )
    .optional()
    .map_err(|_| "request_failed")
}

fn has_older_before(
    conn: &Connection,
    session_id: &str,
    from: i64,
) -> Result<Option<u64>, &'static str> {
    if from <= 0 {
        return Ok(None);
    }
    let exists: Option<i64> = conn
        .query_row(
            "SELECT pos FROM entries WHERE session_id = ?1 AND pos < ?2 ORDER BY pos DESC LIMIT 1",
            params![session_id, from],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    Ok(exists.map(|_| from as u64))
}

fn read_entries_range(
    conn: &Connection,
    schema: ThreadsSchema,
    session_id: &str,
    from: i64,
    before: i64,
    is_live: bool,
) -> Result<Vec<Value>, &'static str> {
    let sql = if schema.has_json_zstd {
        "SELECT json, json_zstd FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 AND pos < ?3 ORDER BY pos ASC"
    } else {
        "SELECT json FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 AND pos < ?3 ORDER BY pos ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
    let mut rows = stmt
        .query(params![session_id, from, before])
        .map_err(|_| "request_failed")?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let parsed = decode_entry_value(row, 0, schema.has_json_zstd)?;
        for expanded in split_legacy_tool_artifact_link(parsed) {
            entries.push(normalize_stored_entry(expanded, is_live));
        }
    }
    Ok(entries)
}

pub(crate) struct LoadedWindow {
    pub(crate) entries: Vec<Value>,
    pub(crate) older: Option<u64>,
    pub(crate) newer: Option<u64>,
}

/// Reads the latest page (matching `sessions.snapshot` / `thread_read_page(before = None)`).
pub(crate) fn read_latest_page(
    conn: &Connection,
    schema: ThreadsSchema,
    session_id: &str,
    record: Option<&SessionRecord>,
    is_live: bool,
) -> Result<LoadedWindow, &'static str> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(LoadedWindow {
            entries: Vec::new(),
            older: None,
            newer: None,
        });
    };
    if !head_matches_record(&header, record) {
        return Ok(LoadedWindow {
            entries: Vec::new(),
            older: None,
            newer: None,
        });
    }
    let bounds: (Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT MIN(turn), MAX(pos) FROM ( \
               SELECT turn, pos FROM entries WHERE session_id = ?1 ORDER BY pos DESC LIMIT ?2 \
             )",
            params![session_id, PAGE_ENTRIES as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| "request_failed")?;
    let (Some(mut from), Some(last)) = bounds else {
        return Ok(LoadedWindow {
            entries: Vec::new(),
            older: None,
            newer: None,
        });
    };
    let floor_offset = (PAGE_LIMIT as i64).saturating_sub(1);
    if last.saturating_sub(from) > floor_offset
        && let Some(floor) = query_page_floor(conn, session_id, i64::MAX, floor_offset)?
        && floor > from
    {
        from = floor;
    }
    let entries = read_entries_range(conn, schema, session_id, from, i64::MAX, is_live)?;
    let older = has_older_before(conn, session_id, from)?;
    Ok(LoadedWindow {
        entries,
        older,
        newer: None,
    })
}

/// Reads a bounded window around `from_opt` / `entry_id_opt` strictly below `before`,
/// matching `thread_read_page_window` in `native/host-kernel/src/thread_query.rs`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn read_page_window(
    conn: &Connection,
    schema: ThreadsSchema,
    session_id: &str,
    record: Option<&SessionRecord>,
    before: u64,
    from_opt: Option<u64>,
    entry_id_opt: Option<&str>,
    align_turn: bool,
    is_live: bool,
) -> Result<LoadedWindow, &'static str> {
    let before_i64 = i64::try_from(before).unwrap_or(i64::MAX);
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(LoadedWindow {
            entries: Vec::new(),
            older: None,
            newer: None,
        });
    };
    if !head_matches_record(&header, record) {
        return Ok(LoadedWindow {
            entries: Vec::new(),
            older: None,
            newer: None,
        });
    }

    let empty_at = |cursor: i64| -> Result<LoadedWindow, &'static str> {
        Ok(LoadedWindow {
            entries: Vec::new(),
            older: has_older_before(conn, session_id, cursor)?,
            newer: None,
        })
    };

    let target_pos = if let Some(pos) = from_opt {
        i64::try_from(pos).unwrap_or(i64::MAX)
    } else if let Some(entry_id) = entry_id_opt {
        let found: Option<i64> = conn
            .query_row(
                "SELECT pos FROM entries WHERE session_id = ?1 AND entry_id = ?2",
                params![session_id, entry_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| "request_failed")?;
        let Some(pos) = found else {
            return empty_at(before_i64);
        };
        pos
    } else {
        return empty_at(before_i64);
    };

    if target_pos >= before_i64 {
        return empty_at(before_i64);
    }

    let mut start = target_pos;
    if align_turn {
        if let Some(turn) = query_turn_from(conn, session_id, target_pos)? {
            start = turn.min(target_pos);
        }
        let max_before_target = (PAGE_LIMIT as i64 - PAGE_ENTRIES as i64).max(1);
        if let Some(floor) = query_page_floor(conn, session_id, target_pos, max_before_target - 1)?
            && floor > start
        {
            start = floor;
        }
    }

    let meta: Vec<(i64, i64)> = {
        let mut stmt = conn
            .prepare(
                "SELECT pos, turn FROM entries \
                 WHERE session_id = ?1 AND pos >= ?2 AND pos < ?3 \
                 ORDER BY pos ASC LIMIT ?4",
            )
            .map_err(|_| "request_failed")?;
        let mut rows = stmt
            .query(params![
                session_id,
                start,
                before_i64,
                (PAGE_LIMIT + 1) as i64
            ])
            .map_err(|_| "request_failed")?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(|_| "request_failed")? {
            out.push((
                row.get::<_, i64>(0).map_err(|_| "request_failed")?,
                row.get::<_, i64>(1).map_err(|_| "request_failed")?,
            ));
        }
        out
    };
    if meta.is_empty() {
        return empty_at(start);
    }

    let has_more_after_cap = meta.len() > PAGE_LIMIT;
    let capped = if has_more_after_cap {
        &meta[..PAGE_LIMIT]
    } else {
        &meta[..]
    };
    let mut target_idx = 0usize;
    if target_pos > start
        && let Some(found) = capped.iter().position(|&(pos, _)| pos >= target_pos)
    {
        target_idx = found;
    }

    let mut end_idx = capped
        .len()
        .min(PAGE_ENTRIES.max(target_idx + PAGE_ENTRIES));
    let last_turn = capped[end_idx - 1].1;
    while end_idx < capped.len() && capped[end_idx].1 == last_turn {
        end_idx += 1;
    }
    if !has_more_after_cap && capped.len() - end_idx <= PAGE_ENTRIES {
        end_idx = capped.len();
    }

    let (end_bound, newer) = if end_idx < capped.len() {
        let next_pos = capped[end_idx].0;
        (next_pos, u64::try_from(next_pos).ok())
    } else if has_more_after_cap {
        let next_pos = meta[PAGE_LIMIT].0;
        (next_pos, u64::try_from(next_pos).ok())
    } else {
        (before_i64, None)
    };

    let actual_from = capped[0].0;
    let entries = read_entries_range(conn, schema, session_id, actual_from, end_bound, is_live)?;
    let older = has_older_before(conn, session_id, actual_from)?;
    Ok(LoadedWindow {
        entries,
        older,
        newer,
    })
}

/// Reads one stored entry by `entry_id`, expanding legacy `#156` links and normalizing.
pub(crate) fn read_entry(
    conn: &Connection,
    schema: ThreadsSchema,
    session_id: &str,
    record: Option<&SessionRecord>,
    entry_id: &str,
    is_live: bool,
) -> Result<Option<Value>, &'static str> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    if !head_matches_record(&header, record) {
        return Ok(None);
    }
    let sql = if schema.has_json_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 AND entry_id = ?2"
    } else {
        "SELECT json FROM entries WHERE session_id = ?1 AND entry_id = ?2"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
    let mut rows = stmt
        .query(params![session_id, entry_id])
        .map_err(|_| "request_failed")?;
    let Some(row) = rows.next().map_err(|_| "request_failed")? else {
        return Ok(None);
    };
    let parsed = decode_entry_value(row, 0, schema.has_json_zstd)?;
    for expanded in split_legacy_tool_artifact_link(parsed) {
        if expanded.get("id").and_then(Value::as_str) == Some(entry_id) {
            return Ok(Some(normalize_stored_entry(expanded, is_live)));
        }
    }
    Ok(None)
}

/// Scans `entries.entry_id` for `session_id` to resolve an opaque SHA-256 `anchor`
/// when it is not yet cached in memory. Returns `(matched_entry_id, recent_entry_ids)`.
pub(crate) fn find_entry_id_by_anchor(
    conn: &Connection,
    session_id: &str,
    target_anchor: &str,
    remember_limit: usize,
) -> Result<(Option<String>, Vec<String>), &'static str> {
    let mut stmt = conn
        .prepare("SELECT entry_id FROM entries WHERE session_id = ?1 ORDER BY pos DESC")
        .map_err(|_| "request_failed")?;
    let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;
    let mut matched = None;
    let mut recent = Vec::with_capacity(remember_limit.min(256));
    let mut scanned = 0usize;
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        if scanned >= MAX_ANCHOR_SCAN_ROWS {
            break;
        }
        scanned += 1;
        let eid: String = row.get(0).map_err(|_| "request_failed")?;
        if recent.len() < remember_limit {
            recent.push(eid.clone());
        }
        if matched.is_none() && message_anchor(session_id, &eid) == target_anchor {
            matched = Some(eid);
            if recent.len() >= remember_limit {
                break;
            }
        }
    }
    Ok((matched, recent))
}

#[derive(Debug, Clone)]
pub(crate) struct RawOutlineRow {
    pub(crate) pos: u64,
    pub(crate) entry_id: String,
    pub(crate) text: String,
    pub(crate) body: String,
    pub(crate) title: Option<String>,
    pub(crate) at: Option<u64>,
}

fn extract_outline_text(entry: &Map<String, Value>) -> String {
    let Some(content) = entry.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    let mut text_parts: Vec<&str> = Vec::new();
    let mut ref_names: Vec<&str> = Vec::new();
    for part in content {
        let Some(obj) = part.as_object() else {
            continue;
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = obj.get("text").and_then(Value::as_str) {
                    text_parts.push(t);
                }
            }
            Some("ref") => {
                if let Some(r) = obj.get("ref").and_then(Value::as_object) {
                    let name = r
                        .get("attachment")
                        .and_then(Value::as_object)
                        .and_then(|att| att.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| r.get("name").and_then(Value::as_str));
                    if let Some(n) = name {
                        ref_names.push(n);
                    }
                }
            }
            _ => {}
        }
    }
    if !text_parts.is_empty() {
        let joined = text_parts.join("\n");
        let stripped = strip_legacy_bot_context(&joined);
        let cut = slice_utf16(stripped, OUTLINE_TEXT_UNITS);
        if !cut.is_empty() {
            return cut.to_owned();
        }
    }
    ref_names.join(", ")
}

fn session_model_from_json(session_json: &str) -> Option<String> {
    serde_json::from_str::<Value>(session_json)
        .ok()
        .and_then(|v| {
            v.get("config")?.as_array()?.iter().find_map(|opt| {
                (opt.get("category").and_then(Value::as_str) == Some("model"))
                    .then(|| opt.get("value").and_then(Value::as_str).map(str::to_owned))
                    .flatten()
            })
        })
}

pub(crate) fn read_session_model(
    conn: &Connection,
    session_id: &str,
    record: Option<&SessionRecord>,
) -> Result<Option<String>, &'static str> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    if !head_matches_record(&header, record) {
        return Ok(None);
    }
    Ok(session_model_from_json(&header.session_json))
}

pub(crate) fn read_outline(
    conn: &Connection,
    schema: ThreadsSchema,
    session_id: &str,
    record: Option<&SessionRecord>,
) -> Result<(Vec<RawOutlineRow>, Option<String>), &'static str> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok((Vec::new(), None));
    };
    if !head_matches_record(&header, record) {
        return Ok((Vec::new(), None));
    }
    let session_model = session_model_from_json(&header.session_json);

    let sql = match (schema.has_json_zstd, schema.has_outline_titles) {
        (true, true) => {
            "SELECT e.pos, e.entry_id, e.json, e.json_zstd, t.title \
             FROM entries e \
             LEFT JOIN outline_titles t ON t.session_id = e.session_id AND t.pos = e.pos \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
        (true, false) => {
            "SELECT e.pos, e.entry_id, e.json, e.json_zstd, NULL \
             FROM entries e \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
        (false, true) => {
            "SELECT e.pos, e.entry_id, e.json, NULL, t.title \
             FROM entries e \
             LEFT JOIN outline_titles t ON t.session_id = e.session_id AND t.pos = e.pos \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
        (false, false) => {
            "SELECT e.pos, e.entry_id, e.json, NULL, NULL \
             FROM entries e \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
    };

    let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
    let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let pos_i64: i64 = row.get(0).map_err(|_| "request_failed")?;
        let Ok(pos) = u64::try_from(pos_i64) else {
            continue;
        };
        let entry_id: String = row.get(1).map_err(|_| "request_failed")?;
        let raw_title = match row.get_ref(4).map_err(|_| "request_failed")? {
            ValueRef::Text(b) => Some(
                std::str::from_utf8(b)
                    .map_err(|_| "request_failed")?
                    .to_owned(),
            ),
            ValueRef::Null => None,
            _ => None,
        };
        let parsed = decode_entry_value(row, 2, schema.has_json_zstd)?;
        let Some(obj) = parsed.as_object() else {
            continue;
        };
        if obj.get("from").is_some_and(|v| !v.is_null())
            || obj.get("approval").is_some_and(|v| !v.is_null())
            || obj.get("kettu").is_some_and(|v| !v.is_null())
        {
            continue;
        }
        let body = extract_outline_text(obj);
        let text = first_line(&body);
        let title = raw_title
            .as_deref()
            .map(title_without_ahead)
            .map(|t| trim_js(&t).to_owned())
            .filter(|t| !t.is_empty());
        let at = obj
            .get("at")
            .and_then(json_safe_nonneg_i64)
            .map(|v| v as u64);
        out.push(RawOutlineRow {
            pos,
            entry_id,
            text,
            body,
            title,
            at,
        });
    }
    Ok((out, session_model))
}

pub(crate) fn set_outline_titles(
    profile: &Path,
    session_id: &str,
    titles: &[(u64, String)],
) -> Result<(), &'static str> {
    if titles.is_empty() {
        return Ok(());
    }
    let Some(mut conn) = open_threads_readwrite(profile)? else {
        return Ok(());
    };
    let schema = inspect_schema(&conn)?;
    if !schema.has_outline_titles {
        return Ok(());
    }
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM threads WHERE session_id = ?1",
            [session_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    if exists.is_none() {
        return Ok(());
    }
    let tx = conn.transaction().map_err(|_| "request_failed")?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT OR REPLACE INTO outline_titles (session_id, pos, title) \
                 VALUES (?1, ?2, ?3)",
            )
            .map_err(|_| "request_failed")?;
        for (pos, title) in titles {
            if let Ok(pos_i64) = i64::try_from(*pos) {
                stmt.execute(params![session_id, pos_i64, title])
                    .map_err(|_| "request_failed")?;
            }
        }
    }
    tx.commit().map_err(|_| "request_failed")
}

#[derive(Debug, Clone)]
pub(crate) struct RawSessionOutputs {
    pub(crate) updated_at: i64,
    pub(crate) artifacts: Vec<(String, String)>,
    pub(crate) references: Vec<String>,
    pub(crate) reply: Option<String>,
    pub(crate) turn_ms: Option<u64>,
    pub(crate) plan: Option<Vec<Value>>,
    pub(crate) turn_started_at: Option<u64>,
}

fn artifact_visible(owner_account_id: Option<&str>, account_id: Option<&str>) -> bool {
    match owner_account_id {
        None => true,
        Some(owner) => account_id.is_some_and(|acct| acct == owner),
    }
}

pub(crate) fn read_outputs(
    conn: &Connection,
    schema: ThreadsSchema,
    session_id: &str,
    record: Option<&SessionRecord>,
    account_id: Option<&str>,
    is_live: bool,
) -> Result<RawSessionOutputs, &'static str> {
    let empty = RawSessionOutputs {
        updated_at: 0,
        artifacts: Vec::new(),
        references: Vec::new(),
        reply: None,
        turn_ms: None,
        plan: None,
        turn_started_at: None,
    };
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(empty);
    };
    if !head_matches_record(&header, record) {
        return Ok(empty);
    }

    let turn_started_at = if is_live {
        serde_json::from_str::<Value>(&header.session_json)
            .ok()
            .and_then(|v| v.get("turnStartedAt").and_then(json_safe_nonneg_i64))
            .map(|v| v as u64)
    } else {
        None
    };

    // 1) Artifacts (newest action per artifactId wins; owner visibility enforced)
    let mut artifacts = Vec::new();
    let mut seen_artifacts = HashSet::new();
    {
        let sql = if schema.has_json_zstd {
            "SELECT json, json_zstd FROM entries \
             WHERE session_id = ?1 AND kind = 'artifact' ORDER BY pos DESC"
        } else {
            "SELECT json FROM entries \
             WHERE session_id = ?1 AND kind = 'artifact' ORDER BY pos DESC"
        };
        let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
        let mut owner_stmt = if schema.has_artifacts_table {
            Some(
                conn.prepare("SELECT owner_account_id FROM artifacts WHERE id = ?1")
                    .map_err(|_| "request_failed")?,
            )
        } else {
            None
        };
        let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;
        while let Some(row) = rows.next().map_err(|_| "request_failed")? {
            let Ok(parsed) = decode_entry_value(row, 0, schema.has_json_zstd) else {
                continue;
            };
            let Some(art_id) = parsed
                .get("artifactId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !seen_artifacts.insert(art_id.to_owned()) {
                continue;
            }
            if let Some(ref mut ostmt) = owner_stmt {
                let owner: Option<Option<String>> = ostmt
                    .query_row([art_id], |r| r.get(0))
                    .optional()
                    .map_err(|_| "request_failed")?;
                if let Some(owner_acct) = owner
                    && !artifact_visible(owner_acct.as_deref(), account_id)
                {
                    continue;
                }
            }
            let action = parsed.get("action").and_then(Value::as_str);
            if action != Some("delete") {
                let title = parsed
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                artifacts.push((art_id.to_owned(), title));
            }
        }
    }

    // 2) GitHub references + 3) Latest non-blank agent reply
    let dismissed = record
        .map(SessionRecord::dismissed_reference_keys)
        .unwrap_or_default();
    let mut references = Vec::new();
    let mut seen_refs = HashSet::new();
    let mut reply: Option<String> = None;
    {
        let sql = if schema.has_json_zstd {
            "SELECT json, json_zstd FROM entries \
             WHERE session_id = ?1 AND kind = 'agent' ORDER BY pos DESC"
        } else {
            "SELECT json FROM entries \
             WHERE session_id = ?1 AND kind = 'agent' ORDER BY pos DESC"
        };
        let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
        let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;
        while let Some(row) = rows.next().map_err(|_| "request_failed")? {
            let Ok(parsed) = decode_entry_value(row, 0, schema.has_json_zstd) else {
                continue;
            };
            let Some(markdown) = parsed.get("markdown").and_then(Value::as_str) else {
                continue;
            };
            if reply.is_none() && !trim_js(markdown).is_empty() {
                reply = Some(slice_utf16(markdown, OUTPUT_REPLY_MAX_UNITS).to_owned());
            }
            if references.len() < OUTPUT_REFERENCES_LIMIT {
                for link in github_links(markdown).into_iter().rev() {
                    if !dismissed.is_empty()
                        && let Some(key) = github_reference_key(&link)
                        && dismissed.contains(&key)
                    {
                        continue;
                    }
                    if seen_refs.insert(link.clone()) {
                        references.push(link);
                        if references.len() >= OUTPUT_REFERENCES_LIMIT {
                            break;
                        }
                    }
                }
            }
            if reply.is_some() && references.len() >= OUTPUT_REFERENCES_LIMIT {
                break;
            }
        }
    }

    // 4) Last turn durationMs
    let turn_ms = {
        let sql = if schema.has_json_zstd {
            "SELECT json, json_zstd FROM entries \
             WHERE session_id = ?1 AND kind = 'turn_end' ORDER BY pos DESC LIMIT 1"
        } else {
            "SELECT json FROM entries \
             WHERE session_id = ?1 AND kind = 'turn_end' ORDER BY pos DESC LIMIT 1"
        };
        let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
        let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;
        if let Some(row) = rows.next().map_err(|_| "request_failed")? {
            decode_entry_value(row, 0, schema.has_json_zstd)
                .ok()
                .and_then(|v| v.get("durationMs").and_then(json_safe_nonneg_i64))
                .map(|v| v as u64)
        } else {
            None
        }
    };

    // 5) Latest plan
    let plan = {
        let sql = if schema.has_json_zstd {
            "SELECT json, json_zstd FROM entries \
             WHERE session_id = ?1 AND kind = 'plan' ORDER BY pos DESC LIMIT 1"
        } else {
            "SELECT json FROM entries \
             WHERE session_id = ?1 AND kind = 'plan' ORDER BY pos DESC LIMIT 1"
        };
        let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
        let mut rows = stmt.query([session_id]).map_err(|_| "request_failed")?;
        if let Some(row) = rows.next().map_err(|_| "request_failed")? {
            decode_entry_value(row, 0, schema.has_json_zstd)
                .ok()
                .and_then(|v| v.get("items").and_then(Value::as_array).cloned())
        } else {
            None
        }
    };

    Ok(RawSessionOutputs {
        updated_at: header.updated_at,
        artifacts,
        references,
        reply,
        turn_ms,
        plan,
        turn_started_at,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct RawSessionUsageRow {
    pub(crate) agent_id: String,
    pub(crate) usage: Option<Value>,
    pub(crate) estimated_cost_usd: Option<f64>,
    pub(crate) estimated_partial: bool,
}

fn has_definitely_reported_positive_cost(usage: Option<&Value>) -> bool {
    let Some(cost) = usage.and_then(|u| u.get("cost")).and_then(Value::as_object) else {
        return false;
    };
    if cost.get("source").and_then(Value::as_str) == Some("estimated") {
        return false;
    }
    let Some(amount) = cost.get("amount").and_then(Value::as_f64) else {
        return false;
    };
    if !amount.is_finite() || amount <= 0.0 {
        return false;
    }
    cost.get("currency")
        .and_then(Value::as_str)
        .is_some_and(|c| !trim_js(c).is_empty())
}

pub(crate) fn read_usages(
    conn: &Connection,
    schema: ThreadsSchema,
    session_ids: &[String],
) -> Result<HashMap<String, RawSessionUsageRow>, &'static str> {
    let mut out = HashMap::with_capacity(session_ids.len());
    let turn_sql = if schema.has_json_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 AND kind = 'turn_end'"
    } else {
        "SELECT json FROM entries WHERE session_id = ?1 AND kind = 'turn_end'"
    };
    let mut head_stmt = conn
        .prepare("SELECT agent_id, session_json FROM threads WHERE session_id = ?1")
        .map_err(|_| "request_failed")?;
    let mut turn_stmt = conn.prepare(turn_sql).map_err(|_| "request_failed")?;

    for sid in session_ids {
        if out.contains_key(sid) {
            continue;
        }
        let header: Option<(String, String)> = head_stmt
            .query_row([sid.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(|_| "request_failed")?;
        let Some((agent_id, session_json)) = header else {
            continue;
        };
        let parsed_session = serde_json::from_str::<Value>(&session_json).ok();
        let usage = parsed_session
            .as_ref()
            .and_then(|v| v.get("usage"))
            .filter(|v| v.is_object())
            .cloned();

        let (estimated_cost_usd, estimated_partial) =
            if has_definitely_reported_positive_cost(usage.as_ref()) {
                (None, false)
            } else {
                let mut total_usd = 0.0_f64;
                let mut priced_turns = 0usize;
                let mut has_unpriced = false;
                let mut rows = turn_stmt
                    .query([sid.as_str()])
                    .map_err(|_| "request_failed")?;
                while let Some(row) = rows.next().map_err(|_| "request_failed")? {
                    let Ok(entry) = decode_entry_value(row, 0, schema.has_json_zstd) else {
                        continue;
                    };
                    let Some(turn_usage) = entry.get("usage").and_then(Value::as_object) else {
                        continue;
                    };
                    match turn_usage.get("costUsd") {
                        Some(Value::Null) => {
                            has_unpriced = true;
                        }
                        Some(v) => {
                            if let Some(cost_usd) = json_finite_nonneg_f64(v) {
                                total_usd += cost_usd;
                                priced_turns += 1;
                                if turn_usage.get("partialCost") == Some(&Value::Bool(true)) {
                                    has_unpriced = true;
                                }
                            }
                        }
                        None => {}
                    }
                }
                if priced_turns == 0 {
                    (None, false)
                } else {
                    (Some(total_usd), has_unpriced)
                }
            };

        out.insert(
            sid.clone(),
            RawSessionUsageRow {
                agent_id,
                usage,
                estimated_cost_usd,
                estimated_partial,
            },
        );
    }
    Ok(out)
}

/// Persisted-stats fallback for `modelRequestsOverview` when no harness-specific
/// disk transcript exists. Returns `Ok(None)` when no real turns or usage exist.
pub(crate) fn read_thread_stats_overview(
    conn: &Connection,
    schema: ThreadsSchema,
    session_id: &str,
    record: Option<&SessionRecord>,
) -> Result<Option<Value>, &'static str> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    if !head_matches_record(&header, record) {
        return Ok(None);
    }

    let turn_count_i64: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE session_id = ?1 AND kind = 'turn_end'",
            [session_id],
            |row| row.get(0),
        )
        .map_err(|_| "request_failed")?;
    let turn_count = u64::try_from(turn_count_i64).unwrap_or(0);

    let usage_rows = read_usages(conn, schema, &[session_id.to_owned()])?;
    let usage = super::project::project_session_usage_row(usage_rows.get(session_id));

    let cost_usd = usage
        .as_ref()
        .and_then(|u| u.cost.as_ref())
        .filter(|c| c.currency == "USD")
        .map(|c| c.amount);
    let tokens = usage.as_ref().and_then(|u| u.tokens.as_ref()).map(|t| {
        json!({
            "input": t.input,
            "cacheRead": t.cache_read,
            "cacheWrite": t.cache_write,
            "cacheWrite1h": Value::Null,
            "output": t.output,
            "reasoning": t.thought,
        })
    });

    if turn_count == 0 && tokens.is_none() && cost_usd.is_none() {
        return Ok(None);
    }

    let agent_id = record
        .map(|r| r.agent_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(header.agent_id.as_str());
    let source = match harness_of(agent_id) {
        "claude-code" => "claude",
        "codex" => "codex",
        "opencode" => "opencode",
        "cline" => "cline",
        "antigravity" => "antigravity",
        "pi" | "omp" => "pi",
        _ => "acp",
    };

    Ok(Some(json!({
        "source": source,
        "requests": (turn_count > 0).then_some(turn_count),
        "costUsd": cost_usd,
        "tokens": tokens,
        "system": Value::Null,
        "turnCount": (turn_count > 0).then_some(turn_count),
    })))
}
