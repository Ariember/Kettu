//! Read-only verification that a requested preview URL appears as a complete
//! safe URL inside a currently painted `user` or `assistant` message of the
//! bound desktop session.
//!
//! Mirrors `ReplicaManager::hasPaintedMessageMatch` in
//! `native/desktop/preview/replica.ts`:
//! - Only inspects `user` and `agent` entries at `pos >= min_pos` (excluding
//!   unpaged older history, `tool`, `thought`, `notice`, `compaction`, and
//!   hidden approval / bot-handoff entries).
//! - Rejects `fake-agent` sessions and invalid/missing session records.
//! - Opens `<profile>/state/threads.db` read-only via `desktop::read_database`
//!   without ever creating WAL/SHM files or mutating disk.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::url_guard::text_contains_complete_url;
use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::entries::read_column;
use crate::desktop::history::strip_legacy_bot_context;
use crate::desktop::read_database;

const SESSION_NOT_STARTED: &str = "session_not_started";
const MAX_SESSIONS_JSON_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SCANNED_ROWS: usize = 50_000;

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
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

fn check_valid_agent(agent_id: &str) -> Result<(), &'static str> {
    if is_agent_id(agent_id) && harness_of(agent_id) != "fake-agent" {
        Ok(())
    } else {
        Err(SESSION_NOT_STARTED)
    }
}

fn verify_session_agent_in_index(profile: &Path, session_id: &str) -> Result<(), &'static str> {
    let path = profile.join("state").join("sessions.json");
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(SESSION_NOT_STARTED),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_SESSIONS_JSON_BYTES {
        return Err(SESSION_NOT_STARTED);
    }
    let bytes = fs::read(&path).map_err(|_| SESSION_NOT_STARTED)?;
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| SESSION_NOT_STARTED)?;
    let Some(sessions) = parsed.get("sessions").and_then(Value::as_array) else {
        return Err(SESSION_NOT_STARTED);
    };
    for row in sessions {
        let Some(obj) = row.as_object() else {
            continue;
        };
        if obj.get("id").and_then(Value::as_str) != Some(session_id) {
            continue;
        }
        if obj.get("archivedAt").is_some_and(|v| !v.is_null()) {
            return Err(SESSION_NOT_STARTED);
        }
        let agent_id = obj
            .get("agentId")
            .and_then(Value::as_str)
            .ok_or(SESSION_NOT_STARTED)?;
        return check_valid_agent(agent_id);
    }
    Ok(())
}

fn entries_has_zstd(conn: &Connection) -> Result<bool, &'static str> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(entries)")
        .map_err(|_| SESSION_NOT_STARTED)?;
    let mut rows = stmt.query([]).map_err(|_| SESSION_NOT_STARTED)?;
    while let Some(row) = rows.next().map_err(|_| SESSION_NOT_STARTED)? {
        let name: String = row.get(1).map_err(|_| SESSION_NOT_STARTED)?;
        if name == "json_zstd" {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Extracts projected user message text matching `history.rs::user_text`.
fn extract_user_entry_text(obj: &serde_json::Map<String, Value>) -> Option<String> {
    if obj.get("approval") == Some(&Value::Bool(true)) {
        return None;
    }
    if obj
        .get("from")
        .and_then(Value::as_object)
        .and_then(|f| f.get("handoff"))
        .is_some_and(Value::is_object)
    {
        return None;
    }
    let content = obj.get("content").and_then(Value::as_array)?;
    let mut parts: Vec<String> = Vec::new();
    let texts: Vec<&str> = content
        .iter()
        .filter_map(|item| {
            let io = item.as_object()?;
            if io.get("type").and_then(Value::as_str) != Some("text") {
                return None;
            }
            io.get("text").and_then(Value::as_str)
        })
        .collect();

    for item in content {
        let Some(io) = item.as_object() else {
            continue;
        };
        match io.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(raw) = io.get("text").and_then(Value::as_str) {
                    let clean = strip_legacy_bot_context(raw);
                    if !clean.is_empty() {
                        parts.push(clean.to_owned());
                    }
                }
            }
            Some("ref") => {
                let Some(ref_obj) = io.get("ref").and_then(Value::as_object) else {
                    continue;
                };
                match ref_obj.get("kind").and_then(Value::as_str) {
                    Some("link") => {
                        if let Some(name) = ref_obj.get("name").and_then(Value::as_str) {
                            parts.push(name.to_owned());
                        }
                    }
                    Some("plugin") => {
                        if let Some(word) = ref_obj.get("word").and_then(Value::as_str) {
                            let mention = format!("@{word}");
                            let present = texts
                                .iter()
                                .any(|t| strip_legacy_bot_context(t).contains(&mention));
                            if !present {
                                parts.push(mention);
                            }
                        }
                    }
                    Some("attachment") => {
                        if let Some(att) = ref_obj.get("attachment").and_then(Value::as_object)
                            && att.get("type").and_then(Value::as_str) != Some("image")
                            && let Some(name) = att.get("name").and_then(Value::as_str)
                        {
                            parts.push(name.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let joined = parts.join("\n");
    (!joined.is_empty()).then_some(joined)
}

/// Strips hidden `<!--kettu-next: ...-->` markers outside fenced code blocks so
/// hidden next-message suggestions never authorize a link preview.
fn strip_hidden_suggestion_markers(markdown: &str) -> String {
    if !markdown.contains("<!--") {
        return markdown.to_owned();
    }
    let mut out = String::with_capacity(markdown.len());
    let mut in_fence: Option<(char, usize)> = None;
    for segment in markdown.split_inclusive('\n') {
        let trimmed = segment.trim_start_matches([' ', '\t', '>']);
        if let Some((fence_ch, fence_len)) = in_fence {
            let run = trimmed.chars().take_while(|&c| c == fence_ch).count();
            if run >= fence_len && trimmed[run..].trim().is_empty() {
                in_fence = None;
            }
            out.push_str(segment);
            continue;
        }
        let bt = trimmed.chars().take_while(|&c| c == '`').count();
        let tl = trimmed.chars().take_while(|&c| c == '~').count();
        if bt >= 3 {
            in_fence = Some(('`', bt));
            out.push_str(segment);
            continue;
        }
        if tl >= 3 {
            in_fence = Some(('~', tl));
            out.push_str(segment);
            continue;
        }
        out.push_str(&strip_kettu_next_on_line(segment));
    }
    out
}

fn strip_kettu_next_on_line(line: &str) -> String {
    let mut rest = line;
    let mut out = String::with_capacity(line.len());
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 4..];
        let trimmed = after_open.trim_start();
        let is_marker = trimmed
            .as_bytes()
            .get(..10)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"kettu-next"));
        if is_marker && let Some(end) = after_open.find("-->") {
            rest = &after_open[end + 3..];
            continue;
        }
        out.push_str("<!--");
        rest = after_open;
    }
    out.push_str(rest);
    out
}

/// Returns:
/// - `Ok(true)` if `canonical_url` appears as a complete safe URL in at least
///   one painted (`pos >= min_pos`) `user` or `assistant` message of `session_id`.
/// - `Ok(false)` if the session is valid but none of its painted `user` or
///   `assistant` messages contain `canonical_url`.
/// - `Err("session_not_started")` if the session is missing/archived/fake-agent
///   or the thread database is unsafe/unreadable.
pub fn check_session_painted_url(
    profile: &Path,
    session_id: &str,
    min_pos: u64,
    canonical_url: &str,
    public_suffix_ok: impl Fn(&str) -> bool,
) -> Result<bool, &'static str> {
    if session_id.is_empty()
        || session_id.len() > 256
        || session_id.chars().any(char::is_control)
        || min_pos > i64::MAX as u64
    {
        return Err(SESSION_NOT_STARTED);
    }

    let state_dir = profile.join("state");
    let state_meta = match fs::symlink_metadata(&state_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(SESSION_NOT_STARTED),
    };
    if is_symlink_or_reparse(&state_meta) || !state_meta.is_dir() {
        return Err(SESSION_NOT_STARTED);
    }

    verify_session_agent_in_index(profile, session_id)?;

    let threads_path = state_dir.join("threads.db");
    let db_meta = match fs::symlink_metadata(&threads_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(SESSION_NOT_STARTED),
    };
    if is_symlink_or_reparse(&db_meta) || !db_meta.is_file() {
        return Err(SESSION_NOT_STARTED);
    }

    let conn = read_database(&threads_path).map_err(|_| SESSION_NOT_STARTED)?;
    let agent_id: Option<String> = conn
        .query_row(
            "SELECT agent_id FROM threads WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| SESSION_NOT_STARTED)?;
    let Some(agent_id) = agent_id else {
        return Ok(false);
    };
    check_valid_agent(&agent_id)?;

    let has_zstd = entries_has_zstd(&conn)?;
    let sql = if has_zstd {
        "SELECT kind, json, json_zstd FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 AND kind IN ('user', 'agent') \
         ORDER BY pos DESC"
    } else {
        "SELECT kind, json FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 AND kind IN ('user', 'agent') \
         ORDER BY pos DESC"
    };

    let mut stmt = conn.prepare(sql).map_err(|_| SESSION_NOT_STARTED)?;
    let mut rows = stmt
        .query(params![session_id, min_pos as i64])
        .map_err(|_| SESSION_NOT_STARTED)?;

    let mut scanned = 0usize;
    while let Some(row) = rows.next().map_err(|_| SESSION_NOT_STARTED)? {
        scanned += 1;
        if scanned > MAX_SCANNED_ROWS {
            break;
        }
        let kind: String = row.get(0).map_err(|_| SESSION_NOT_STARTED)?;
        let raw_json = read_column(row, 1, has_zstd).map_err(|_| SESSION_NOT_STARTED)?;
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw_json) else {
            continue;
        };
        let text = match kind.as_str() {
            "user" => extract_user_entry_text(&obj),
            "agent" => obj
                .get("markdown")
                .and_then(Value::as_str)
                .map(strip_hidden_suggestion_markers)
                .filter(|s| !s.is_empty()),
            _ => None,
        };
        if let Some(text) = text
            && text_contains_complete_url(&text, canonical_url, &public_suffix_ok)
        {
            return Ok(true);
        }
    }

    Ok(false)
}
