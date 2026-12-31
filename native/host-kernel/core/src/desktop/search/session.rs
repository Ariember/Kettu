//! Session-scoped read-only search (`sessionFind`) and stored outline (`sessionOutline`),
//! matching `native/desktop/preview/live-search-session.ts`, `src/agent-host/sessions/thread-pages.ts`,
//! and `src/agent-host/threads/db.ts`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

use regex::Regex;
use rusqlite::types::ValueRef;
use serde_json::{Map, Value, json};

use crate::desktop::profile::ProfileLock;

use super::fallback::find_in_thread;
use super::fold::{is_js_whitespace, query_words, slice_utf16, trim_js};
use super::index::{
    reconcile_single_session_with_open_threads, recover_single_session_with_open_threads,
};
use super::redact::{
    clip_line, message_anchor, parse_entry_id, process_home_dir, sanitize_line_with_home,
};
use super::state::{
    ERR_CANCELLED, ERR_NEEDS_HOST, ProfileCatalog, SearchIndexDb, SearchIndexProbe, SessionMeta,
    check_cancelled, inspect_threads_schema, is_fake_agent_id, is_listed, json_safe_nonneg_u64,
    open_threads_db, read_column, read_thread_header, validate_profile_root,
};

pub(super) const MAX_SESSION_FIND_MATCHES: usize = 500;
pub(super) const MAX_OUTLINE_ENTRIES: usize = 1_000;
const OUTLINE_TEXT_UNITS: usize = 500;
const OUTLINE_FIRST_LINE_CHARS: usize = 120;
const MAX_OUTLINE_TEXT_UNITS: usize = 200;
const MAX_OUTLINE_TITLE_UNITS: usize = 160;
const MAX_OUTLINE_BODY_UNITS: usize = 600;

fn resolve_bound_session<'a>(
    catalog: &'a ProfileCatalog,
    session: Option<&str>,
    sessions: &[(String, String)],
) -> Result<&'a SessionMeta, &'static str> {
    let Some(session_id) = session.and_then(parse_entry_id) else {
        return Err("session_not_started");
    };
    if !is_listed(sessions, session_id) {
        return Err("session_closed");
    }
    let Some(record) = catalog.sessions.get(session_id) else {
        return Err(ERR_NEEDS_HOST);
    };
    if record.has_side || catalog.is_archived(record) || catalog.is_project_archived(record) {
        return Err("session_closed");
    }
    if is_fake_agent_id(&record.agent_id) || record.origin == "subagent" {
        return Err("operation_restricted");
    }
    Ok(record)
}

pub(super) fn handle_session_find(
    profile: &Path,
    owned: Option<&ProfileLock>,
    query: &str,
    session: Option<&str>,
    sessions: &[(String, String)],
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    check_cancelled(cancel)?;
    let Some(session_id) = session.and_then(parse_entry_id) else {
        return Err("session_not_started");
    };
    if !is_listed(sessions, session_id) {
        return Err("session_closed");
    }
    if !validate_profile_root(profile)? {
        return Err(ERR_NEEDS_HOST);
    }

    let catalog = ProfileCatalog::load(profile)?;
    let record = resolve_bound_session(&catalog, Some(session_id), sessions)?;
    let words = query_words(query);
    if words.is_empty() {
        return Err("invalid_request");
    }

    let Some(threads_conn) = open_threads_db(profile)? else {
        return Ok(json!({
            "action": "sessionFind",
            "matches": [],
            "capped": false,
            "indexing": false,
        }));
    };
    let schema = inspect_threads_schema(&threads_conn)?;
    let Some(header) = read_thread_header(&threads_conn, &record.id)? else {
        return Ok(json!({
            "action": "sessionFind",
            "matches": [],
            "capped": false,
            "indexing": false,
        }));
    };
    if header.agent_id != record.agent_id || header.acp_session_id != record.acp_session_id {
        return Err(ERR_NEEDS_HOST);
    }

    check_cancelled(cancel)?;
    let (raw_matches, mut capped) = if catalog.is_search_index_excluded(record) {
        // Excluded sessions are never inserted into `search-5.db`; scan directly from `threads.db`.
        find_in_thread(
            &threads_conn,
            &schema,
            &record.id,
            &words,
            MAX_SESSION_FIND_MATCHES,
            cancel,
        )?
    } else if let Some(lock) = owned {
        match SearchIndexDb::probe(profile)? {
            SearchIndexProbe::Ready(index) => match index.mark(&record.id) {
                Ok(Some(mark)) if mark == header.updated_at => {
                    match index.find_in(&record.id, &words, MAX_SESSION_FIND_MATCHES, cancel) {
                        Ok(found) => found,
                        Err(err) if err == ERR_CANCELLED => return Err(ERR_CANCELLED),
                        Err(_) => {
                            drop(index);
                            let _ = recover_single_session_with_open_threads(
                                lock,
                                &catalog,
                                &threads_conn,
                                &schema,
                                &record.id,
                                cancel,
                            )?;
                            let rebuilt = SearchIndexDb::open(profile)
                                .map_err(|e| {
                                    if e == ERR_NEEDS_HOST {
                                        "request_failed"
                                    } else {
                                        e
                                    }
                                })?
                                .ok_or("request_failed")?;
                            rebuilt
                                .find_in(&record.id, &words, MAX_SESSION_FIND_MATCHES, cancel)
                                .map_err(|e| {
                                    if e == ERR_NEEDS_HOST {
                                        "request_failed"
                                    } else {
                                        e
                                    }
                                })?
                        }
                    }
                }
                Ok(_) => {
                    drop(index);
                    // Prioritize the requested session so `sessionFind` does not block on
                    // unrelated unindexed sessions.
                    let _ = reconcile_single_session_with_open_threads(
                        lock,
                        &catalog,
                        &threads_conn,
                        &schema,
                        &record.id,
                        cancel,
                    )?;
                    let reopened = SearchIndexDb::open(profile)
                        .map_err(|e| {
                            if e == ERR_NEEDS_HOST {
                                "request_failed"
                            } else {
                                e
                            }
                        })?
                        .ok_or("request_failed")?;
                    reopened
                        .find_in(&record.id, &words, MAX_SESSION_FIND_MATCHES, cancel)
                        .map_err(|e| {
                            if e == ERR_NEEDS_HOST {
                                "request_failed"
                            } else {
                                e
                            }
                        })?
                }
                Err(_) => {
                    drop(index);
                    let _ = recover_single_session_with_open_threads(
                        lock,
                        &catalog,
                        &threads_conn,
                        &schema,
                        &record.id,
                        cancel,
                    )?;
                    let rebuilt = SearchIndexDb::open(profile)
                        .map_err(|e| {
                            if e == ERR_NEEDS_HOST {
                                "request_failed"
                            } else {
                                e
                            }
                        })?
                        .ok_or("request_failed")?;
                    rebuilt
                        .find_in(&record.id, &words, MAX_SESSION_FIND_MATCHES, cancel)
                        .map_err(|e| {
                            if e == ERR_NEEDS_HOST {
                                "request_failed"
                            } else {
                                e
                            }
                        })?
                }
            },
            SearchIndexProbe::Missing | SearchIndexProbe::Damaged => {
                // Prioritize the requested session so `sessionFind` does not block on unrelated
                // unindexed sessions.
                let _ = reconcile_single_session_with_open_threads(
                    lock,
                    &catalog,
                    &threads_conn,
                    &schema,
                    &record.id,
                    cancel,
                )?;
                let index = SearchIndexDb::open(profile)
                    .map_err(|e| {
                        if e == ERR_NEEDS_HOST {
                            "request_failed"
                        } else {
                            e
                        }
                    })?
                    .ok_or("request_failed")?;
                index
                    .find_in(&record.id, &words, MAX_SESSION_FIND_MATCHES, cancel)
                    .map_err(|e| {
                        if e == ERR_NEEDS_HOST {
                            "request_failed"
                        } else {
                            e
                        }
                    })?
            }
        }
    } else {
        // Read-only path: use `search-5.db` when it exists, is valid, and matches this session's
        // `threads.db` mark; corrupt/invalid `search-5.db` files fail closed with `needs_host`.
        let index_opt = SearchIndexDb::open(profile)?;
        match index_opt.as_ref() {
            Some(index) if index.mark(&record.id)? == Some(header.updated_at) => {
                index.find_in(&record.id, &words, MAX_SESSION_FIND_MATCHES, cancel)?
            }
            _ => find_in_thread(
                &threads_conn,
                &schema,
                &record.id,
                &words,
                MAX_SESSION_FIND_MATCHES,
                cancel,
            )?,
        }
    };
    let mut matches = Vec::with_capacity(raw_matches.len().min(MAX_SESSION_FIND_MATCHES));
    let mut seen = HashSet::with_capacity(raw_matches.len());

    for item in raw_matches {
        let Some(entry_id) = parse_entry_id(&item.entry_id) else {
            return Err("request_failed");
        };
        if item.role != "user" && item.role != "agent" {
            return Err("request_failed");
        }
        if item.occurrences == 0 {
            return Err("request_failed");
        }
        let anchor = message_anchor(&record.id, entry_id);
        if !seen.insert(anchor.clone()) {
            continue;
        }
        if matches.len() == MAX_SESSION_FIND_MATCHES {
            capped = true;
            break;
        }
        matches.push(json!({
            "anchor": anchor,
            "role": item.role,
            "occurrences": item.occurrences,
        }));
    }

    Ok(json!({
        "action": "sessionFind",
        "matches": matches,
        "capped": capped,
        "indexing": false,
    }))
}

pub(super) fn handle_session_outline(
    profile: &Path,
    session: Option<&str>,
    sessions: &[(String, String)],
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    check_cancelled(cancel)?;
    let Some(session_id) = session.and_then(parse_entry_id) else {
        return Err("session_not_started");
    };
    if !is_listed(sessions, session_id) {
        return Err("session_closed");
    }
    if !validate_profile_root(profile)? {
        return Err(ERR_NEEDS_HOST);
    }

    let catalog = ProfileCatalog::load(profile)?;
    let record = resolve_bound_session(&catalog, Some(session_id), sessions)?;

    if !record.has_readable_stored_thread() {
        return Ok(empty_outline_response());
    }

    let Some(threads_conn) = open_threads_db(profile)? else {
        return Ok(empty_outline_response());
    };
    let schema = inspect_threads_schema(&threads_conn)?;
    let Some(header) = read_thread_header(&threads_conn, &record.id)? else {
        return Ok(empty_outline_response());
    };
    if header.agent_id != record.agent_id || header.acp_session_id != record.acp_session_id {
        return Ok(empty_outline_response());
    }
    let Ok(Value::Object(session_obj)) = serde_json::from_str::<Value>(&header.session_json) else {
        return Ok(empty_outline_response());
    };
    if session_obj.get("id").and_then(Value::as_str) != Some(record.id.as_str()) {
        return Ok(empty_outline_response());
    }

    let sql = match (schema.has_json_zstd, schema.has_outline_titles) {
        (true, true) => {
            "SELECT e.entry_id, e.json, e.json_zstd, t.title \
             FROM entries e \
             LEFT JOIN outline_titles t ON t.session_id = e.session_id AND t.pos = e.pos \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
        (true, false) => {
            "SELECT e.entry_id, e.json, e.json_zstd, NULL \
             FROM entries e \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
        (false, true) => {
            "SELECT e.entry_id, e.json, NULL, t.title \
             FROM entries e \
             LEFT JOIN outline_titles t ON t.session_id = e.session_id AND t.pos = e.pos \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
        (false, false) => {
            "SELECT e.entry_id, e.json, NULL, NULL \
             FROM entries e \
             WHERE e.session_id = ?1 AND e.kind = 'user' \
             ORDER BY e.pos ASC"
        }
    };

    let mut stmt = threads_conn.prepare(sql).map_err(|_| ERR_NEEDS_HOST)?;
    let mut rows = stmt
        .query([record.id.as_str()])
        .map_err(|_| ERR_NEEDS_HOST)?;

    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut truncated = false;
    let home = process_home_dir();
    let home_ref = home.as_deref();
    let mut seen_rows = 0usize;

    while let Some(row) = rows.next().map_err(|_| ERR_NEEDS_HOST)? {
        if seen_rows & 63 == 0 {
            check_cancelled(cancel)?;
        }
        seen_rows += 1;
        let raw_entry_id: String = row.get(0).map_err(|_| ERR_NEEDS_HOST)?;
        let raw_title = match row.get_ref(3).map_err(|_| ERR_NEEDS_HOST)? {
            ValueRef::Text(bytes) => Some(
                std::str::from_utf8(bytes)
                    .map_err(|_| ERR_NEEDS_HOST)?
                    .to_owned(),
            ),
            ValueRef::Null => None,
            _ => return Err(ERR_NEEDS_HOST),
        };

        let decoded = read_column(row, 1, true)?;
        let Value::Object(obj) =
            serde_json::from_str::<Value>(&decoded).map_err(|_| ERR_NEEDS_HOST)?
        else {
            return Err(ERR_NEEDS_HOST);
        };
        if obj.get("from").is_some_and(|v| !v.is_null())
            || obj.get("approval").is_some_and(|v| !v.is_null())
            || obj.get("kettu").is_some_and(|v| !v.is_null())
        {
            continue;
        }

        let Some(entry_id) = parse_entry_id(&raw_entry_id) else {
            return Err("request_failed");
        };
        let anchor = message_anchor(&record.id, entry_id);
        if !seen.insert(anchor.clone()) {
            continue;
        }
        if entries.len() == MAX_OUTLINE_ENTRIES {
            truncated = true;
            break;
        }

        let body_raw = extract_outline_text(&obj);
        let first_raw = first_line(&body_raw);
        let clean_title = raw_title
            .as_deref()
            .map(title_without_ahead)
            .map(|t| trim_js(&t).to_owned())
            .filter(|t| !t.is_empty());

        let line = sanitize_line_with_home(&first_raw, home_ref);
        let text = clip_line(&line, MAX_OUTLINE_TEXT_UNITS);
        let title = clean_title.and_then(|t| {
            let clipped = clip_line(
                &sanitize_line_with_home(&t, home_ref),
                MAX_OUTLINE_TITLE_UNITS,
            );
            (!clipped.is_empty()).then_some(clipped)
        });
        let body = if body_raw == first_raw {
            clip_line(&line, MAX_OUTLINE_BODY_UNITS)
        } else {
            clip_line(
                &sanitize_line_with_home(&body_raw, home_ref),
                MAX_OUTLINE_BODY_UNITS,
            )
        };
        let at = obj.get("at").and_then(json_safe_nonneg_u64);

        let mut item = Map::with_capacity(5);
        item.insert("anchor".to_owned(), Value::String(anchor));
        item.insert("text".to_owned(), Value::String(text.clone()));
        item.insert(
            "title".to_owned(),
            title.map(Value::String).unwrap_or(Value::Null),
        );
        if !body.is_empty() && body != text {
            item.insert("body".to_owned(), Value::String(body));
        }
        if let Some(ms) = at {
            item.insert("at".to_owned(), json!(ms));
        }
        entries.push(Value::Object(item));
    }

    Ok(json!({
        "action": "sessionOutline",
        "entries": entries,
        "truncated": truncated,
    }))
}

fn empty_outline_response() -> Value {
    json!({
        "action": "sessionOutline",
        "entries": [],
        "truncated": false,
    })
}

/// Extracts outline text from a user entry matching `SQL_USER_MESSAGES` + `readOutline`:
/// joins `type: "text"` parts with `\n`, strips leading `<kettu-bot-context>` blocks, cuts to
/// 500 UTF-16 units, and falls back to attachment/link ref names when no text exists.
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

/// First non-empty line trimmed and capped to 120 Unicode scalar values, matching `firstLine`
/// in `src/shared/outline.ts`.
pub(super) fn first_line(text: &str) -> String {
    let Some(line) = text.split('\n').find(|part| !trim_js(part).is_empty()) else {
        return String::new();
    };
    trim_js(line)
        .chars()
        .take(OUTLINE_FIRST_LINE_CHARS)
        .collect()
}

/// Strips leading `<kettu-bot-context>...</kettu-bot-context>` blocks, matching
/// `stripLegacyBotContext` in `src/shared/thread.ts`.
pub(super) fn strip_legacy_bot_context(text: &str) -> &str {
    if !text.contains("<kettu-bot-context>") {
        return text;
    }
    let mut rest = text;
    loop {
        let trimmed_start = rest.trim_start_matches(is_js_whitespace);
        let Some(after_open) = trimmed_start.strip_prefix("<kettu-bot-context>") else {
            break;
        };
        let Some(close_idx) = after_open.find("</kettu-bot-context>") else {
            break;
        };
        let mut after = &after_open[close_idx + "</kettu-bot-context>".len()..];
        let mut cursor = after;
        let mut matched_newline = false;
        loop {
            let spaces = cursor
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            let after_spaces = &cursor[spaces..];
            if let Some(next) = after_spaces.strip_prefix("\r\n") {
                cursor = next;
                matched_newline = true;
            } else if let Some(next) = after_spaces.strip_prefix('\n') {
                cursor = next;
                matched_newline = true;
            } else {
                break;
            }
        }
        if matched_newline {
            after = cursor;
        } else {
            let spaces = after
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            after = &after[spaces..];
        }
        if after.len() == rest.len() {
            break;
        }
        rest = after;
    }
    if rest.len() != text.len() && trim_js(rest).is_empty() {
        return "";
    }
    rest
}

struct TitlePreamblePatterns {
    ahead_block: Regex,
    ahead_tag: Regex,
    header_tag: Regex,
    header_bot_routine: Regex,
    header_external_trigger: Regex,
    header_webhook_request: Regex,
    header_webhook: Regex,
    header_bot_work: Regex,
    header_bot_work_rules: Regex,
}

fn title_preamble_patterns() -> &'static TitlePreamblePatterns {
    static PATTERNS: OnceLock<TitlePreamblePatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| TitlePreamblePatterns {
        ahead_block: Regex::new(
            r"(?s)^\s*<(?:kettu-guide>.*?</kettu-guide>|diagram-note>.*?</diagram-note>|kettu-memory>.*?</kettu-memory>|kettu-bot-memory(?:\s+[^<>]*)?>.*?</kettu-bot-memory>|kettu-role(?:\s+[^<>]*)?>.*?</kettu-role>|kettu-workspace>.*?</kettu-workspace>|kettu-bot-context>.*?</kettu-bot-context>|kettu-bot-mention>.*?</kettu-bot-mention>|kettu-plan>.*?</kettu-plan>|kettu-mcp>.*?</kettu-mcp>|kettu-tools>.*?</kettu-tools>)(?:[ \t]*\r?\n)*",
        )
        .unwrap(),
        ahead_tag: Regex::new(
            r"^\s*(?:<diagram-note>|<kettu-(?:guide|memory|workspace|bot-context|bot-mention|plan|tools)>|<kettu-(?:bot-memory|role)(?:[\s>]|$))",
        )
        .unwrap(),
        header_tag: Regex::new(
            r"^\s*<kettu-(?:(?:bot-routine|external-trigger|webhook-request|webhook)(?:\s|$)|bot-work(?:-rules)?(?:>|$))",
        )
        .unwrap(),
        header_bot_routine: Regex::new(r"(?s)^\s*<kettu-bot-routine\s.*?</kettu-bot-routine>\s*")
            .unwrap(),
        header_external_trigger: Regex::new(
            r"(?s)^\s*<kettu-external-trigger\s.*?</kettu-external-trigger>\s*",
        )
        .unwrap(),
        header_webhook_request: Regex::new(
            r"(?s)^\s*<kettu-webhook-request\s.*?</kettu-webhook-request>\s*",
        )
        .unwrap(),
        header_webhook: Regex::new(r"(?s)^\s*<kettu-webhook\s.*?</kettu-webhook>\s*").unwrap(),
        header_bot_work: Regex::new(r"(?s)^\s*<kettu-bot-work>.*?</kettu-bot-work>\s*").unwrap(),
        header_bot_work_rules: Regex::new(
            r"(?s)^\s*<kettu-bot-work-rules>.*?</kettu-bot-work-rules>\s*",
        )
        .unwrap(),
    })
}

fn without_ahead(text: &str) -> &str {
    if !text.contains("<kettu-") && !text.contains("<diagram-note>") {
        return text;
    }
    let re = &title_preamble_patterns().ahead_block;
    let mut rest = text;
    while let Some(m) = re.find(rest) {
        if m.end() == 0 {
            break;
        }
        rest = &rest[m.end()..];
    }
    if rest.len() != text.len() && trim_js(rest).is_empty() {
        return "";
    }
    rest
}

fn strip_prompt_headers(text: &str) -> &str {
    let p = title_preamble_patterns();
    let mut rest = text;
    while p.header_tag.is_match(rest) {
        let next = [
            &p.header_bot_routine,
            &p.header_external_trigger,
            &p.header_webhook_request,
            &p.header_webhook,
            &p.header_bot_work,
            &p.header_bot_work_rules,
        ]
        .iter()
        .find_map(|re| {
            re.find(rest)
                .filter(|m| m.end() > 0)
                .map(|m| &rest[m.end()..])
        });
        match next {
            Some(tail) if tail.len() != rest.len() => rest = tail,
            _ => break,
        }
    }
    rest
}

/// Strips leading Kettu preamble/header blocks from stored outline titles, matching
/// `titleWithoutAhead` in `src/agent-host/session-updates.ts`.
pub(super) fn title_without_ahead(title: &str) -> String {
    let p = title_preamble_patterns();
    let mut text = title;
    while p.ahead_tag.is_match(text) || p.header_tag.is_match(text) {
        let rest = strip_prompt_headers(without_ahead(text));
        if rest.len() == text.len() {
            return String::new();
        }
        text = rest;
    }
    if text.len() == title.len() {
        title.to_owned()
    } else {
        trim_js(text).to_owned()
    }
}
