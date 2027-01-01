//! Strictly read-only disk session reader and `conversation_summaries.db` workspace-map
//! resolver for Antigravity (CLI / Desktop / IDE / JetBrains).
//!
//! Mirrors `antigravityDiskReader` in `src/agent-host/session-import/core-cli-readers.ts`,
//! `readWorkspaceMap` in `src/agent-host/usage/readers/antigravity.ts`, and
//! `cleanAgyUserPrompt` in `src/agent-host/model-requests/antigravity.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::desktop::account::store::{is_symlink_or_reparse, read_checked_file};

use super::super::contract::normalize_local_path;
use super::sqlite::{sqlite_tables, value_ref_raw_text, value_ref_text, with_readonly_sqlite};
use super::{
    DiskSessionRecord, MAX_SCAN_FILES_PER_TARGET, MAX_TITLE_CHARS, ParsedLine, extract_block_text,
    non_empty_str, parse_timestamp_ms, sanitize_snippet, scan_jsonl_file,
};

pub(super) const AGY_APP_DATA_DIRS: &[&str] = &[
    "antigravity-cli",
    "antigravity",
    "antigravity-ide",
    "antigravity-idea",
];

const MAX_WORKSPACE_URIS_BYTES: usize = 64 * 1024;
const MAX_WORKSPACE_INHERIT_DEPTH: usize = 16;
const MAX_ANNOTATION_BYTES: u64 = 64 * 1024;

fn is_safe_agy_segment(name: &str, max_len: usize) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= max_len
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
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

pub(super) fn agy_gemini_dir(config_dir: &str, is_windows: bool) -> PathBuf {
    let norm = normalize_local_path(config_dir, is_windows);
    let path = PathBuf::from(&norm);
    let is_gemini_leaf = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        if is_windows {
            n.eq_ignore_ascii_case(".gemini")
        } else {
            n == ".gemini"
        }
    });
    if is_gemini_leaf {
        path
    } else {
        path.join(".gemini")
    }
}

fn is_safe_uuid_segment(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return false;
    }
    contains_uuid(name)
}

fn contains_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 36 {
        return false;
    }
    for start in 0..=(b.len() - 36) {
        let slice = &b[start..start + 36];
        if slice[8] == b'-'
            && slice[13] == b'-'
            && slice[18] == b'-'
            && slice[23] == b'-'
            && slice
                .iter()
                .enumerate()
                .all(|(i, &ch)| matches!(i, 8 | 13 | 18 | 23) || ch.is_ascii_hexdigit())
        {
            return true;
        }
    }
    false
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(raw: &str) -> Option<String> {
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

pub(super) fn decode_workspace_uri(raw: &str, is_windows: bool) -> Option<String> {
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
        let mut pathname = percent_decode_utf8(path_only)?;
        let decoded = if is_windows {
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                format!("\\\\{host}{}", pathname.replace('/', "\\"))
            } else {
                let pb = pathname.as_bytes();
                if pb.len() >= 3 && pb[0] == b'/' && pb[1].is_ascii_alphabetic() && pb[2] == b':' {
                    pathname.remove(0);
                }
                pathname.replace('/', "\\")
            }
        } else {
            pathname
        };
        let norm = normalize_local_path(&decoded, is_windows);
        if norm.is_empty() || norm.to_ascii_lowercase().starts_with("file://") {
            return None;
        }
        return Some(norm);
    }
    let norm = normalize_local_path(trimmed, is_windows);
    (!norm.is_empty()).then_some(norm)
}

pub(super) fn parse_workspace_uris(raw: &str, is_windows: bool) -> Option<String> {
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

/// Reads `conversation_summaries.db` across all Antigravity product stores under
/// `<gemini_dir>/<app_data_dir>` strictly read-only, resolving subagent workspace
/// inheritance along parent chains without creating SQLite sidecars.
pub(super) fn read_agy_workspace_map(
    config_dir: &str,
    is_windows: bool,
) -> HashMap<String, String> {
    let gemini_dir = agy_gemini_dir(config_dir, is_windows);
    let mut map: HashMap<String, String> = HashMap::new();

    for app_dir in AGY_APP_DATA_DIRS {
        let db_file = gemini_dir.join(app_dir).join("conversation_summaries.db");
        let outcome = with_readonly_sqlite(&db_file, is_windows, |conn| {
            let tables = sqlite_tables(conn);
            if !tables.contains("conversation_summaries") {
                return Ok(HashMap::new());
            }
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
                            .and_then(value_ref_text)
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if id.is_empty() {
                            continue;
                        }
                        if !next.contains_key(&id)
                            && let Some(raw_uris) = row.get_ref(1).ok().and_then(value_ref_raw_text)
                            && let Some(project) = parse_workspace_uris(&raw_uris, is_windows)
                        {
                            next.insert(id.clone(), project);
                        }
                        if let Some(pid) = row
                            .get_ref(2)
                            .ok()
                            .and_then(value_ref_text)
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
                            .and_then(value_ref_text)
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if id.is_empty() || next.contains_key(&id) {
                            continue;
                        }
                        if let Some(raw_uris) = row.get_ref(1).ok().and_then(value_ref_raw_text)
                            && let Some(project) = parse_workspace_uris(&raw_uris, is_windows)
                        {
                            next.insert(id, project);
                        }
                    }
                }
            }

            if tables.contains("conversation_parents")
                && let Ok(mut stmt) =
                    conn.prepare("SELECT conversation_id, parent_id FROM conversation_parents")
                && let Ok(mut rows) = stmt.query([])
            {
                while let Ok(Some(row)) = rows.next() {
                    let id = row
                        .get_ref(0)
                        .ok()
                        .and_then(value_ref_text)
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    let pid = row
                        .get_ref(1)
                        .ok()
                        .and_then(value_ref_text)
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
                    if !visited.insert(parent.clone()) {
                        break;
                    }
                    if let Some(inherited) = next.get(&parent).cloned() {
                        next.insert(id.clone(), inherited);
                        break;
                    }
                    cur = parents.get(&parent).cloned();
                }
            }

            Ok(next)
        });

        if let Some(entries) = outcome.value {
            for (id, project) in entries {
                map.entry(id).or_insert(project);
            }
        }
    }

    map
}

fn strip_tag_block(input: &str, open_tag: &str, close_tag: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find(open_tag) {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + open_tag.len()..];
        if let Some(close) = after_open.find(close_tag) {
            out.push(' ');
            rest = &after_open[close + close_tag.len()..];
        } else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

fn strip_kettu_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find("<kettu-") {
        out.push_str(&rest[..open]);
        let after_lt = &rest[open + 1..];
        let Some(gt) = after_lt.find('>') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let tag = &after_lt[..gt];
        let valid_tag = !tag.is_empty()
            && tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !valid_tag {
            out.push_str(&rest[open..open + 1 + gt + 1]);
            rest = &after_lt[gt + 1..];
            continue;
        }
        let close_tag = format!("</{tag}>");
        let body_and_rest = &after_lt[gt + 1..];
        if let Some(close) = body_and_rest.find(&close_tag) {
            out.push(' ');
            rest = &body_and_rest[close + close_tag.len()..];
        } else {
            out.push_str(&rest[open..open + 1 + gt + 1]);
            rest = body_and_rest;
        }
    }
    out.push_str(rest);
    out
}

/// Extracts the user's own prompt from an Antigravity `USER_INPUT` step, unwrapping
/// `<USER_REQUEST>` and stripping `<ADDITIONAL_METADATA>` and Kettu preamble tags.
pub(super) fn clean_agy_user_prompt(raw: &str) -> String {
    let unwrapped = if let Some(open) = raw.find("<USER_REQUEST>") {
        let start = open + "<USER_REQUEST>".len();
        match raw.rfind("</USER_REQUEST>") {
            Some(end) if end >= start => &raw[start..end],
            _ => &raw[start..],
        }
    } else {
        raw
    };
    let no_meta = strip_tag_block(unwrapped, "<ADDITIONAL_METADATA>", "</ADDITIONAL_METADATA>");
    let no_req = no_meta
        .replace("<USER_REQUEST>", " ")
        .replace("</USER_REQUEST>", " ");
    strip_kettu_tags(&no_req).trim().to_owned()
}

pub(super) fn parse_agy_line(line: &str) -> Option<ParsedLine> {
    let val: Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    let at = parse_timestamp_ms(
        obj.get("timestamp")
            .or_else(|| obj.get("created_at"))
            .or_else(|| obj.get("ts")),
    );
    let cwd = non_empty_str(obj.get("cwd"))
        .or_else(|| non_empty_str(obj.get("workspace")))
        .or_else(|| non_empty_str(obj.get("working_directory")))
        .map(str::to_owned);
    let title = non_empty_str(obj.get("title"))
        .or_else(|| non_empty_str(obj.get("summary")))
        .map(str::to_owned);
    let model = non_empty_str(obj.get("model"))
        .or_else(|| non_empty_str(obj.get("model_id")))
        .map(str::to_owned);
    let role_raw = non_empty_str(obj.get("role"))
        .or_else(|| non_empty_str(obj.get("type")))
        .map(str::to_ascii_lowercase);

    match role_raw.as_deref() {
        Some("user" | "human" | "user_input") => {
            let raw_text = extract_block_text(
                obj.get("content")
                    .or_else(|| obj.get("text"))
                    .or_else(|| obj.get("prompt")),
            );
            let cleaned = clean_agy_user_prompt(&raw_text);
            Some(ParsedLine {
                session_id: None,
                cwd,
                title,
                model,
                role: (!cleaned.is_empty()).then_some("user"),
                text: (!cleaned.is_empty()).then_some(cleaned),
                at,
            })
        }
        Some("assistant" | "model" | "response" | "planner_response") => {
            let text = extract_block_text(
                obj.get("content")
                    .or_else(|| obj.get("text"))
                    .or_else(|| obj.get("response")),
            )
            .trim()
            .to_owned();
            Some(ParsedLine {
                session_id: None,
                cwd,
                title,
                model,
                role: (!text.is_empty()).then_some("assistant"),
                text: (!text.is_empty()).then_some(text),
                at,
            })
        }
        _ => Some(ParsedLine {
            session_id: None,
            cwd,
            title,
            model,
            role: None,
            text: None,
            at,
        }),
    }
}

pub(super) fn find_agy_transcript(
    config_dir: &str,
    native_session_id: &str,
    is_windows: bool,
) -> Option<PathBuf> {
    if !is_safe_uuid_segment(native_session_id) {
        return None;
    }
    let gemini_dir = agy_gemini_dir(config_dir, is_windows);
    for app_dir in AGY_APP_DATA_DIRS {
        let brain_root = gemini_dir.join(app_dir).join("brain");
        let candidate = brain_root
            .join(native_session_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        if real_file_inside(&brain_root, &candidate) {
            return Some(candidate);
        }
    }
    None
}

fn parse_pbtxt_title(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("title:") else {
            continue;
        };
        let rest = rest.trim();
        if rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"') {
            let inner = &rest[1..rest.len() - 1];
            let mut unescaped = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    match chars.next() {
                        Some('n') => unescaped.push(' '),
                        Some('t') => unescaped.push(' '),
                        Some('"') => unescaped.push('"'),
                        Some('\\') => unescaped.push('\\'),
                        Some(other) => unescaped.push(other),
                        None => break,
                    }
                } else {
                    unescaped.push(ch);
                }
            }
            if let Some(clean) = sanitize_snippet(Some(&unescaped), MAX_TITLE_CHARS) {
                return Some(clean);
            }
        }
    }
    None
}

fn read_agy_annotation_title(gemini_dir: &Path, app_dir: &str, session_id: &str) -> Option<String> {
    if !is_safe_agy_segment(session_id, 128) || !is_safe_agy_segment(app_dir, 64) {
        return None;
    }
    let annotations_root = gemini_dir.join(app_dir).join("annotations");
    let file = annotations_root.join(format!("{session_id}.pbtxt"));
    if !real_file_inside(&annotations_root, &file) {
        return None;
    }
    let bytes = read_checked_file(&file, MAX_ANNOTATION_BYTES).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?;
    parse_pbtxt_title(text)
}

fn has_agy_store_session(gemini_dir: &Path, app_dir: &str, session_id: &str) -> bool {
    let store_root = gemini_dir.join(app_dir);
    let conv_root = store_root.join("conversations");
    for ext in [".db", ".pb"] {
        let candidate = conv_root.join(format!("{session_id}{ext}"));
        if real_file_inside(&conv_root, &candidate) {
            return true;
        }
    }
    let brain_root = store_root.join("brain");
    let transcript = brain_root
        .join(session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    real_file_inside(&brain_root, &transcript)
}

/// Resolves which Antigravity product store (`antigravity-cli`, `antigravity`,
/// `antigravity-ide`, `antigravity-idea`) owns `native_session_id` without creating sidecars.
pub(in super::super) fn resolve_agy_app_data_dir(
    config_dir: &str,
    native_session_id: &str,
    is_windows: bool,
) -> Option<String> {
    if !is_safe_agy_segment(native_session_id, 128) {
        return None;
    }
    let gemini_dir = agy_gemini_dir(config_dir, is_windows);
    let cli_db = gemini_dir
        .join("antigravity-cli")
        .join("conversation_summaries.db");
    let db_dir = with_readonly_sqlite(&cli_db, is_windows, |conn| {
        if !sqlite_tables(conn).contains("conversation_summaries") {
            return Ok(None);
        }
        let Ok(mut stmt) = conn.prepare(
            "SELECT app_data_dir FROM conversation_summaries WHERE conversation_id = ?1 LIMIT 1",
        ) else {
            return Ok(None);
        };
        let mut rows = stmt.query([native_session_id])?;
        if let Some(row) = rows.next()?
            && let Some(dir) = row.get_ref(0).ok().and_then(value_ref_text)
            && is_safe_agy_segment(&dir, 64)
        {
            return Ok(Some(dir));
        }
        Ok(None)
    })
    .value
    .flatten();

    if let Some(ref from_db) = db_dir {
        if has_agy_store_session(&gemini_dir, from_db, native_session_id) {
            return Some(from_db.clone());
        }
        for &candidate in AGY_APP_DATA_DIRS {
            if candidate != from_db
                && has_agy_store_session(&gemini_dir, candidate, native_session_id)
            {
                return Some(candidate.to_owned());
            }
        }
        return Some(from_db.clone());
    }

    for &candidate in AGY_APP_DATA_DIRS {
        if has_agy_store_session(&gemini_dir, candidate, native_session_id) {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn list_agy_transcripts(
    config_dir: &str,
    is_windows: bool,
) -> Vec<(String, &'static str, PathBuf)> {
    let gemini_dir = agy_gemini_dir(config_dir, is_windows);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for &app_dir in AGY_APP_DATA_DIRS {
        if out.len() >= MAX_SCAN_FILES_PER_TARGET {
            break;
        }
        let brain_root = gemini_dir.join(app_dir).join("brain");
        let Ok(entries) = fs::read_dir(&brain_root) else {
            continue;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_SCAN_FILES_PER_TARGET {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_safe_uuid_segment(&name) {
                continue;
            }
            let dir_path = entry.path();
            if !fs::metadata(&dir_path).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            let transcript = dir_path
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            if real_file_inside(&brain_root, &transcript) && seen.insert(name.to_ascii_lowercase())
            {
                out.push((name, app_dir, transcript));
            }
        }
    }
    out
}

pub(super) fn list_agy_sessions(config_dir: &str, is_windows: bool) -> Vec<DiskSessionRecord> {
    let items = list_agy_transcripts(config_dir, is_windows);
    if items.is_empty() {
        return Vec::new();
    }
    let gemini_dir = agy_gemini_dir(config_dir, is_windows);
    let workspaces = read_agy_workspace_map(config_dir, is_windows);
    let mut out = Vec::new();
    for (session_id, app_dir, file) in items {
        let Some(mut rec) = scan_jsonl_file(&file, &session_id, None, is_windows, parse_agy_line)
        else {
            continue;
        };
        if rec.cwd.is_none()
            && let Some(mapped) = workspaces.get(&session_id.to_ascii_lowercase())
        {
            rec.cwd = Some(mapped.clone());
        }
        if rec.title.is_none() {
            rec.title = read_agy_annotation_title(&gemini_dir, app_dir, &session_id);
        }
        out.push(rec);
    }
    out
}
