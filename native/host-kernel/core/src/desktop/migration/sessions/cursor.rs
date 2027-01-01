//! Strictly read-only disk session reader for Cursor CLI / Agent local stores:
//! - `<configDir>/chats/<workspaceHash>/<sessionId>/store.db` (SQLite `meta` + `blobs`)
//! - `<configDir>/projects/<projectSlug>/agent-transcripts/*.jsonl`
//!
//! Mirrors `cursorDiskReader` in `src/agent-host/session-import/cline-cursor-readers.ts`.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use serde_json::{Map, Value};

use crate::desktop::account::store::is_symlink_or_reparse;

use super::antigravity::decode_workspace_uri;
use super::sqlite::{sqlite_tables, with_readonly_sqlite};
use super::{
    DiskSessionRecord, MAX_REPLICA_TEXT_CHARS, MAX_REPLICA_TURNS, MAX_SCAN_FILES_PER_TARGET,
    MAX_SNIPPET_CHARS, MAX_TITLE_CHARS, ParsedLine, ReplicaTurn, extract_block_text, non_empty_str,
    parse_timestamp_ms, sanitize_snippet, scan_jsonl_file, system_time_ms,
};

enum CursorSource {
    Db { file: PathBuf, fallback_id: String },
    Jsonl { file: PathBuf, fallback_id: String },
}

pub(super) struct CursorStoreTurns {
    pub turns: Vec<ReplicaTurn>,
    pub first_prompt: Option<String>,
}

fn decode_hex_utf8(hex: &str) -> Option<String> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_cursor_meta_value(raw: ValueRef<'_>) -> Option<Map<String, Value>> {
    let text = match raw {
        ValueRef::Text(bytes) => {
            let trimmed = std::str::from_utf8(bytes).ok()?.trim();
            if trimmed.starts_with('{') {
                trimmed.to_owned()
            } else {
                decode_hex_utf8(trimmed)?
            }
        }
        ValueRef::Blob(bytes) => {
            let trimmed = std::str::from_utf8(bytes).ok()?.trim();
            if trimmed.starts_with('{') {
                trimmed.to_owned()
            } else {
                decode_hex_utf8(trimmed)?
            }
        }
        _ => return None,
    };
    match serde_json::from_str::<Value>(&text).ok()? {
        Value::Object(obj) => Some(obj),
        _ => None,
    }
}

fn parse_cursor_blob_turn(raw: ValueRef<'_>) -> Option<ReplicaTurn> {
    let text = match raw {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => std::str::from_utf8(bytes).ok()?.trim(),
        _ => return None,
    };
    if !text.starts_with('{') {
        return None;
    }
    let Value::Object(obj) = serde_json::from_str::<Value>(text).ok()? else {
        return None;
    };
    let role = non_empty_str(obj.get("role"))?.to_ascii_lowercase();
    if role != "user" && role != "assistant" {
        return None;
    }
    let body = extract_block_text(obj.get("content").or_else(|| obj.get("text")))
        .trim()
        .to_owned();
    if body.is_empty() {
        return None;
    }
    let at = parse_timestamp_ms(obj.get("createdAt").or_else(|| obj.get("timestamp")));
    Some(ReplicaTurn {
        role,
        text: body,
        at,
        older_omitted: false,
    })
}

/// Reads a Cursor `store.db` in rowid order, keeping the newest bounded turns and
/// recovering the very first user prompt whenever older turns were omitted.
pub(super) fn read_cursor_store_turns(store_db: &Path, is_windows: bool) -> CursorStoreTurns {
    let outcome = with_readonly_sqlite(store_db, is_windows, |conn| {
        if !sqlite_tables(conn).contains("blobs") {
            return Ok(CursorStoreTurns {
                turns: Vec::new(),
                first_prompt: None,
            });
        }

        let mut kept = Vec::new();
        let mut total_chars = 0usize;
        let mut omitted = false;
        {
            let mut stmt = conn.prepare("SELECT data FROM blobs ORDER BY rowid DESC")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let Some(turn) = row.get_ref(0).ok().and_then(parse_cursor_blob_turn) else {
                    continue;
                };
                let char_len = turn.text.chars().count();
                if kept.len() >= MAX_REPLICA_TURNS
                    || (total_chars + char_len > MAX_REPLICA_TEXT_CHARS && !kept.is_empty())
                {
                    omitted = true;
                    break;
                }
                total_chars += char_len;
                kept.push(turn);
            }
        }
        kept.reverse();
        if omitted && let Some(first) = kept.first_mut() {
            first.older_omitted = true;
        }

        let mut first_prompt = None;
        if omitted
            && let Ok(mut stmt) = conn.prepare("SELECT data FROM blobs ORDER BY rowid ASC")
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Some(turn) = row.get_ref(0).ok().and_then(parse_cursor_blob_turn)
                    && turn.role == "user"
                {
                    first_prompt = Some(turn.text);
                    break;
                }
            }
        }

        Ok(CursorStoreTurns {
            turns: kept,
            first_prompt,
        })
    });
    outcome.value.unwrap_or(CursorStoreTurns {
        turns: Vec::new(),
        first_prompt: None,
    })
}

fn read_cursor_store_db(
    store_db: &Path,
    fallback_session_id: &str,
    is_windows: bool,
) -> Option<DiskSessionRecord> {
    let file_meta = fs::metadata(store_db).ok()?;
    if !file_meta.is_file() {
        return None;
    }
    let mtime_ms = system_time_ms(file_meta.modified());
    let birthtime_ms = system_time_ms(file_meta.created())
        .filter(|&t| t > 0)
        .or(mtime_ms);

    let outcome = with_readonly_sqlite(store_db, is_windows, |conn| {
        let tables = sqlite_tables(conn);
        let mut merged_meta: Option<Map<String, Value>> = None;
        if tables.contains("meta")
            && let Ok(mut stmt) = conn.prepare("SELECT key, value FROM meta LIMIT 32")
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Some(decoded) = row.get_ref(1).ok().and_then(decode_cursor_meta_value) {
                    let target = merged_meta.get_or_insert_with(Map::new);
                    for (k, v) in decoded {
                        target.insert(k, v);
                    }
                }
            }
        }

        let mut blob_count: Option<usize> = None;
        let mut first_prompt: Option<String> = None;
        if tables.contains("blobs") {
            if let Ok(cnt) =
                conn.query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get::<_, i64>(0))
                && cnt >= 0
            {
                blob_count = usize::try_from(cnt).ok();
            }
            if let Ok(mut stmt) = conn.prepare("SELECT data FROM blobs LIMIT 16")
                && let Ok(mut rows) = stmt.query([])
            {
                while let Ok(Some(row)) = rows.next() {
                    if let Some(turn) = row.get_ref(0).ok().and_then(parse_cursor_blob_turn)
                        && turn.role == "user"
                    {
                        first_prompt = sanitize_snippet(Some(&turn.text), MAX_SNIPPET_CHARS);
                        break;
                    }
                }
            }
        }
        Ok((merged_meta, blob_count, first_prompt))
    });

    if outcome.missing {
        return None;
    }
    let (meta, blob_count, first_prompt) = match outcome.value {
        Some(v) => v,
        None if outcome.locked => (None, None, None),
        None => return None,
    };

    let meta_ref = meta.as_ref();
    let session_id = meta_ref
        .and_then(|m| {
            non_empty_str(m.get("agentId"))
                .or_else(|| non_empty_str(m.get("sessionId")))
                .or_else(|| non_empty_str(m.get("id")))
        })
        .map(str::to_owned)
        .unwrap_or_else(|| fallback_session_id.to_owned());
    let raw_cwd = meta_ref.and_then(|m| {
        non_empty_str(m.get("cwd"))
            .or_else(|| non_empty_str(m.get("workspacePath")))
            .or_else(|| non_empty_str(m.get("workspace")))
            .or_else(|| non_empty_str(m.get("projectPath")))
    });
    let title_src = meta_ref
        .and_then(|m| non_empty_str(m.get("name")).or_else(|| non_empty_str(m.get("title"))))
        .or(first_prompt.as_deref());
    let title = sanitize_snippet(title_src, MAX_TITLE_CHARS);
    let model = meta_ref
        .and_then(|m| {
            non_empty_str(m.get("lastUsedModel"))
                .or_else(|| non_empty_str(m.get("model")))
                .or_else(|| non_empty_str(m.get("modelId")))
        })
        .map(str::to_owned);
    let created_at_ms = meta_ref
        .and_then(|m| parse_timestamp_ms(m.get("createdAt")))
        .or(birthtime_ms);
    let updated_at_ms = meta_ref
        .and_then(|m| parse_timestamp_ms(m.get("updatedAt")))
        .or(mtime_ms);
    let cwd = raw_cwd.and_then(|c| decode_workspace_uri(c, is_windows));

    Some(DiskSessionRecord {
        native_session_id: session_id,
        remote_session_id: None,
        title,
        first_prompt,
        created_at_ms,
        updated_at_ms,
        model,
        message_count: blob_count,
        cwd,
        preferred_tier: "native",
        history_in_original_tool: false,
        cache: None,
        held: false,
        source_file: Some(store_db.to_path_buf()),
    })
}

pub(super) fn parse_cursor_jsonl_line(line: &str) -> Option<ParsedLine> {
    let val: Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    let session_id = non_empty_str(obj.get("sessionId"))
        .or_else(|| non_empty_str(obj.get("chatId")))
        .map(str::to_owned);
    let cwd = non_empty_str(obj.get("cwd"))
        .or_else(|| non_empty_str(obj.get("workspace")))
        .map(str::to_owned);
    let title = non_empty_str(obj.get("title"))
        .or_else(|| non_empty_str(obj.get("name")))
        .map(str::to_owned);
    let model = non_empty_str(obj.get("model")).map(str::to_owned);
    let at = parse_timestamp_ms(
        obj.get("timestamp")
            .or_else(|| obj.get("updatedAt"))
            .or_else(|| obj.get("createdAt")),
    );
    let role_raw = non_empty_str(obj.get("role")).map(str::to_ascii_lowercase);
    let role = match role_raw.as_deref() {
        Some("user") => Some("user"),
        Some("assistant") => Some("assistant"),
        _ => None,
    };
    let text = if role.is_some() {
        let content_val = obj
            .get("message")
            .and_then(Value::as_object)
            .and_then(|m| m.get("content"))
            .or_else(|| obj.get("content"))
            .or_else(|| obj.get("text"));
        let extracted = extract_block_text(content_val).trim().to_owned();
        (!extracted.is_empty()).then_some(extracted)
    } else {
        None
    };

    Some(ParsedLine {
        session_id,
        cwd,
        title,
        model,
        role: text.as_ref().and(role),
        text,
        at,
    })
}

fn real_file_inside(root: &Path, candidate: &Path) -> bool {
    let Ok(lmeta) = fs::symlink_metadata(candidate) else {
        return false;
    };
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_file() {
        return false;
    }
    let Ok(canon_root) = fs::canonicalize(root) else {
        return false;
    };
    let Ok(canon_file) = fs::canonicalize(candidate) else {
        return false;
    };
    canon_file.starts_with(&canon_root)
}

fn discover_cursor_sources(config_dir: &str) -> Vec<CursorSource> {
    let base = Path::new(config_dir);
    let mut out = Vec::new();

    // 1. `<configDir>/chats/<workspaceHash>/<sessionId>/store.db`
    let chats_dir = base.join("chats");
    if let Ok(workspaces) = fs::read_dir(&chats_dir) {
        for ws in workspaces.flatten() {
            if out.len() >= MAX_SCAN_FILES_PER_TARGET {
                break;
            }
            let ws_path = ws.path();
            if !fs::metadata(&ws_path).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            let Ok(sessions) = fs::read_dir(&ws_path) else {
                continue;
            };
            for sess in sessions.flatten() {
                if out.len() >= MAX_SCAN_FILES_PER_TARGET {
                    break;
                }
                let sess_path = sess.path();
                if !fs::metadata(&sess_path).is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                let db_file = sess_path.join("store.db");
                if real_file_inside(&chats_dir, &db_file) {
                    out.push(CursorSource::Db {
                        file: db_file,
                        fallback_id: sess.file_name().to_string_lossy().into_owned(),
                    });
                }
            }
        }
    }

    // 2. `<configDir>/projects/<projectSlug>/agent-transcripts/*.jsonl`
    let projects_dir = base.join("projects");
    if let Ok(projects) = fs::read_dir(&projects_dir) {
        for proj in projects.flatten() {
            if out.len() >= MAX_SCAN_FILES_PER_TARGET {
                break;
            }
            let proj_path = proj.path();
            if !fs::metadata(&proj_path).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            let transcripts_dir = proj_path.join("agent-transcripts");
            let Ok(files) = fs::read_dir(&transcripts_dir) else {
                continue;
            };
            for entry in files.flatten() {
                if out.len() >= MAX_SCAN_FILES_PER_TARGET {
                    break;
                }
                let file_path = entry.path();
                if !real_file_inside(&projects_dir, &file_path) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(stem) = name.strip_suffix(".jsonl") {
                    out.push(CursorSource::Jsonl {
                        file: file_path,
                        fallback_id: stem.to_owned(),
                    });
                }
            }
        }
    }

    out
}

pub(super) fn list_cursor_sessions(config_dir: &str, is_windows: bool) -> Vec<DiskSessionRecord> {
    let sources = discover_cursor_sources(config_dir);
    let mut out = Vec::new();
    for src in sources {
        let rec = match src {
            CursorSource::Db { file, fallback_id } => {
                read_cursor_store_db(&file, &fallback_id, is_windows)
            }
            CursorSource::Jsonl { file, fallback_id } => scan_jsonl_file(
                &file,
                &fallback_id,
                None,
                is_windows,
                parse_cursor_jsonl_line,
            ),
        };
        if let Some(record) = rec {
            out.push(record);
        }
    }
    out
}
