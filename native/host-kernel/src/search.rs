//! Search index queries, Unicode folding, message extraction, match counting,
//! snippet generation, and batch writes running directly on SQLite connections.

pub(crate) mod extract;
pub(crate) mod unicode_fold;

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use napi_derive::napi;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, Error, Result, Statement, functions::FunctionFlags};
use serde_json::Value;

pub use extract::{NativeIndexedMessage, NativeMessageChanges};
pub use unicode_fold::SearchTextSpan;

const TRIGRAM_MIN_CHARS: usize = 3;
const DEFAULT_MAX_MATCH_SPANS: u32 = 2_000;

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchCandidate {
    pub session_id: String,
    pub pos: i64,
    pub matches: i64,
    pub updated_at: i64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSessionMatch {
    pub pos: i64,
    pub entry_id: String,
    pub role: String,
    pub occurrences: u32,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchFindInResult {
    pub matches: Vec<SearchSessionMatch>,
    pub capped: bool,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct SearchSnippetPick {
    pub session_id: String,
    pub pos: i64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSnippetRow {
    pub session_id: String,
    pub pos: i64,
    pub entry_id: String,
    pub role: String,
    pub snippet: String,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct SearchUpsertInput {
    pub pos: i64,
    pub entry_id: String,
    pub role: String,
    pub is_global: bool,
    pub text: String,
    /// Optional pre-folded text; when `None`, Rust applies full Unicode folding.
    pub folded: Option<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMarkRow {
    pub session_id: String,
    pub updated_at: i64,
}

#[napi(object)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchBuildProgress {
    pub done: i64,
    pub total: i64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPragmas {
    pub auto_vacuum: i64,
    pub cache_size: i64,
    pub temp_store: i64,
    pub page_count: i64,
    pub freelist_count: i64,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct SearchDeferredMark {
    pub session_id: String,
    pub base_mark: Option<i64>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchReconcilePlan {
    pub stale_session_ids: Vec<String>,
    pub removed_sessions: Vec<String>,
    pub deleted_rows: i64,
}

/// Distinguishes read-side `threads.db` errors from write-side `search.db` errors
/// during cross-connection batch indexing and reconciliation.
#[derive(Debug)]
pub enum DualDbError {
    Source(rusqlite::Error),
    Target(rusqlite::Error),
}

// Standalone N-API helpers for live message extraction, Unicode folding, snippets,
// and UTF-16 match spans.

#[napi]
pub fn extract_search_message_text(entry_json: String) -> String {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&entry_json) else {
        return String::new();
    };
    extract::message_text_from_value(&map)
}

#[napi]
pub fn is_search_global_tool_card(entry_json: String) -> bool {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&entry_json) else {
        return false;
    };
    extract::is_global_tool_card(&map)
}

#[napi]
pub fn is_search_deferred_entry(entry_json: String) -> bool {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&entry_json) else {
        return false;
    };
    extract::is_deferred_entry(&map)
}

#[napi]
pub fn extract_search_indexed_message(
    pos: i64,
    entry_json: String,
    include_streaming: Option<bool>,
) -> Option<NativeIndexedMessage> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&entry_json) else {
        return None;
    };
    extract::indexed_message_from_value(pos, &map, include_streaming.unwrap_or(false))
}

#[napi]
pub fn extract_search_message_changes(entries_json: String) -> NativeMessageChanges {
    extract::extract_message_changes_from_json(&entries_json)
}

#[napi]
pub fn fold_search_text(text: String, ascii_simple_lower: Option<bool>) -> String {
    unicode_fold::fold_bulk(&text, ascii_simple_lower.unwrap_or(true))
}

#[napi]
pub fn build_search_snippet(
    text: String,
    folded: String,
    word: String,
    ascii_simple_lower: Option<bool>,
) -> String {
    unicode_fold::build_snippet(&text, &folded, &word, ascii_simple_lower.unwrap_or(true))
}

#[napi]
pub fn count_search_match_spans(folded: String, words: Vec<String>, limit: Option<u32>) -> u32 {
    let mut unique: Vec<String> = words.into_iter().filter(|w| !w.is_empty()).collect();
    unique.sort_unstable();
    unique.dedup();
    count_hits(
        &folded,
        &unique,
        limit.unwrap_or(DEFAULT_MAX_MATCH_SPANS) as usize,
    ) as u32
}

#[napi]
pub fn match_search_spans_utf16(
    folded: String,
    words: Vec<String>,
    limit: Option<u32>,
) -> Vec<SearchTextSpan> {
    unicode_fold::match_spans_utf16(
        &folded,
        &words,
        limit.unwrap_or(DEFAULT_MAX_MATCH_SPANS) as usize,
    )
}

pub fn register(db: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_DIRECTONLY;
    db.create_scalar_function(c"kettu_match_count", 3, flags, |ctx| {
        let text = ctx.get_raw(0).as_str()?;
        // The words are constant for a statement, even across thousands of rows.
        let words = ctx.get_or_create_aux(1, |value| -> Result<Vec<String>> {
            let mut words: Vec<String> = serde_json::from_slice(value.as_bytes()?)
                .map_err(|_| Error::UserFunctionError("Invalid search terms".into()))?;
            words.retain(|word| !word.is_empty());
            words.sort_unstable();
            words.dedup();
            Ok(words)
        })?;
        // The JS caller binds Numbers as REAL. SQL literals may be INTEGER.
        let limit = ctx.get::<f64>(2)?;
        if !(0.0..=u32::MAX as f64).contains(&limit) || limit.fract() != 0.0 {
            return Err(Error::UserFunctionError("Invalid search limit".into()));
        }
        Ok(count_hits(text, &words, limit as usize) as i64)
    })
}

// Same spans as @shared/search-fold. Matches of one word never overlap.
// Merge overlapping matches of different words, but count adjacent hits.
pub(crate) fn count_hits(text: &str, words: &[String], limit: usize) -> usize {
    if limit == 0 || words.is_empty() {
        return 0;
    }
    if let [word] = words {
        return text.matches(word.as_str()).take(limit).count();
    }
    let mut matches: Vec<_> = words
        .iter()
        .map(|word| text.match_indices(word.as_str()))
        .collect();
    let mut next = BinaryHeap::new();
    for (i, stream) in matches.iter_mut().enumerate() {
        if let Some((pos, _)) = stream.next() {
            next.push(Reverse((pos, i)));
        }
    }
    let mut count = 0;
    let mut end = 0;
    while let Some(Reverse((pos, i))) = next.pop() {
        if pos >= end {
            count += 1;
            if count >= limit {
                return limit;
            }
        }
        end = end.max(pos + words[i].len());
        if let Some((pos, _)) = matches[i].next() {
            next.push(Reverse((pos, i)));
        }
    }
    count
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

fn bind_sql_values(stmt: &mut Statement<'_>, params: &[SqlValue]) -> Result<()> {
    stmt.clear_bindings();
    for (idx, value) in params.iter().enumerate() {
        stmt.raw_bind_parameter(idx + 1, value)?;
    }
    Ok(())
}

fn in_transaction<T>(conn: &Connection, run: impl FnOnce() -> Result<T>) -> Result<T> {
    conn.execute_batch("BEGIN")?;
    match run() {
        Ok(value) => {
            conn.execute_batch("COMMIT")?;
            Ok(value)
        }
        Err(err) => {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            Err(err)
        }
    }
}

/// Global session search matching every folded word within a single globally searchable message.
pub fn find(conn: &Connection, words: &[String], has_fts: bool) -> Result<Vec<SearchCandidate>> {
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let mut long: Vec<&str> = Vec::new();
    let mut short: Vec<&str> = Vec::new();
    for word in words {
        if has_fts && word.chars().count() >= TRIGRAM_MIN_CHARS {
            long.push(word.as_str());
        } else {
            short.push(word.as_str());
        }
    }
    let mut conditions = Vec::with_capacity(1 + usize::from(!long.is_empty()) + short.len());
    let mut params: Vec<SqlValue> = Vec::with_capacity(usize::from(!long.is_empty()) + short.len());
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
    let mut stmt = conn.prepare_cached(&sql)?;
    bind_sql_values(&mut stmt, &params)?;
    let mut rows = stmt.raw_query();
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(SearchCandidate {
            session_id: row.get(0)?,
            pos: row.get(1)?,
            matches: row.get(2)?,
            updated_at: row.get(3)?,
        });
    }
    Ok(out)
}

/// In-session search returning the newest `limit` matching messages in oldest-first order,
/// counting match occurrences directly in Rust without JSON-serializing terms per query.
pub fn find_in(
    conn: &Connection,
    session_id: &str,
    words: &[String],
    limit: i32,
    max_spans: u32,
    positions: Option<&str>,
) -> Result<SearchFindInResult> {
    if words.is_empty() {
        return Ok(SearchFindInResult {
            matches: Vec::new(),
            capped: false,
        });
    }
    let effective_limit = limit.max(0) as usize;
    let mut hit_words: Vec<String> = words
        .iter()
        .filter(|word| !word.is_empty())
        .cloned()
        .collect();
    hit_words.sort_unstable();
    hit_words.dedup();

    let mut sql =
        String::from("SELECT pos, entry_id, role, folded FROM message WHERE session_id = ?");
    for _ in words {
        sql.push_str(" AND instr(folded, ?) > 0");
    }
    if positions.is_some() {
        sql.push_str(" AND pos IN (SELECT value FROM json_each(?))");
    }
    sql.push_str(" ORDER BY pos DESC LIMIT ?");

    let mut params = Vec::with_capacity(words.len() + 2);
    params.push(SqlValue::Text(session_id.to_owned()));
    for word in words {
        params.push(SqlValue::Text(word.clone()));
    }
    if let Some(positions) = positions {
        params.push(SqlValue::Text(positions.to_owned()));
    }
    params.push(SqlValue::Integer(
        (effective_limit as i64).saturating_add(1),
    ));

    let mut stmt = conn.prepare_cached(&sql)?;
    bind_sql_values(&mut stmt, &params)?;
    let mut rows = stmt.raw_query();
    let mut matches = Vec::with_capacity(effective_limit.min(64));
    let mut capped = false;
    while let Some(row) = rows.next()? {
        if matches.len() >= effective_limit {
            capped = true;
            break;
        }
        let pos: i64 = row.get(0)?;
        let entry_id: String = row.get(1)?;
        let role_raw = row.get_ref(2)?.as_str()?;
        let role = if role_raw == "user" {
            "user".to_owned()
        } else {
            "agent".to_owned()
        };
        let folded = row.get_ref(3)?.as_str()?;
        let occurrences = count_hits(folded, &hit_words, max_spans as usize).max(1) as u32;
        matches.push(SearchSessionMatch {
            pos,
            entry_id,
            role,
            occurrences,
        });
    }
    matches.reverse();
    Ok(SearchFindInResult { matches, capped })
}

/// Fetches snippets for a batch of `(sessionId, pos)` picks in a single SQLite pass,
/// building all equal-length and unequal-length Unicode snippets in Rust.
pub fn snippets(
    conn: &Connection,
    word: &str,
    picks: &[SearchSnippetPick],
    ascii_simple_lower: bool,
) -> Result<Vec<SearchSnippetRow>> {
    if picks.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT entry_id, role, text, folded FROM message WHERE session_id = ? AND pos = ?",
    )?;
    let mut out = Vec::with_capacity(picks.len());
    for pick in picks {
        stmt.clear_bindings();
        stmt.raw_bind_parameter(1, pick.session_id.as_str())?;
        stmt.raw_bind_parameter(2, pick.pos)?;
        let mut rows = stmt.raw_query();
        let Some(row) = rows.next()? else {
            continue;
        };
        let entry_id: String = row.get(0)?;
        let role_raw = row.get_ref(1)?.as_str()?;
        let role = if role_raw == "user" {
            "user".to_owned()
        } else {
            "agent".to_owned()
        };
        let text_raw = row.get_ref(2)?.as_str()?;
        let folded = row.get_ref(3)?.as_str()?;
        let text = if text_raw.is_empty() {
            folded
        } else {
            text_raw
        };
        let snippet = unicode_fold::build_snippet(text, folded, word, ascii_simple_lower);
        out.push(SearchSnippetRow {
            session_id: pick.session_id.clone(),
            pos: pick.pos,
            entry_id,
            role,
            snippet,
        });
    }
    Ok(out)
}

const UPSERT_SQL: &str = "INSERT INTO message (session_id, pos, entry_id, role, global, text, folded) \
    VALUES (?, ?, ?, ?, ?, ?, ?) \
    ON CONFLICT (session_id, pos) DO UPDATE SET \
      entry_id = excluded.entry_id, role = excluded.role, global = excluded.global, \
      text = excluded.text, folded = excluded.folded \
    WHERE entry_id IS NOT excluded.entry_id \
      OR role IS NOT excluded.role \
      OR global IS NOT excluded.global \
      OR text IS NOT excluded.text \
      OR folded IS NOT excluded.folded";

fn upsert_messages(
    conn: &Connection,
    session_id: &str,
    upserts: &[SearchUpsertInput],
    ascii_simple_lower: bool,
) -> Result<()> {
    if upserts.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(UPSERT_SQL)?;
    for msg in upserts {
        let is_global: i64 = if msg.is_global { 1 } else { 0 };
        let stored_text = if msg.is_global { msg.text.as_str() } else { "" };
        let owned_folded;
        let folded: &str = match msg.folded.as_deref() {
            Some(pre_folded) => pre_folded,
            None => {
                owned_folded = unicode_fold::fold_bulk(&msg.text, ascii_simple_lower);
                owned_folded.as_str()
            }
        };
        stmt.clear_bindings();
        stmt.raw_bind_parameter(1, session_id)?;
        stmt.raw_bind_parameter(2, msg.pos)?;
        stmt.raw_bind_parameter(3, msg.entry_id.as_str())?;
        stmt.raw_bind_parameter(4, msg.role.as_str())?;
        stmt.raw_bind_parameter(5, is_global)?;
        stmt.raw_bind_parameter(6, stored_text)?;
        stmt.raw_bind_parameter(7, folded)?;
        let mut rows = stmt.raw_query();
        while rows.next()?.is_some() {}
    }
    Ok(())
}

fn upsert_indexed_messages(
    conn: &Connection,
    session_id: &str,
    messages: &[NativeIndexedMessage],
    ascii_simple_lower: bool,
) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(UPSERT_SQL)?;
    for msg in messages {
        let is_global: i64 = if msg.is_global { 1 } else { 0 };
        let stored_text = if msg.is_global { msg.text.as_str() } else { "" };
        let folded = unicode_fold::fold_bulk(&msg.text, ascii_simple_lower);
        stmt.clear_bindings();
        stmt.raw_bind_parameter(1, session_id)?;
        stmt.raw_bind_parameter(2, msg.pos)?;
        stmt.raw_bind_parameter(3, msg.entry_id.as_str())?;
        stmt.raw_bind_parameter(4, msg.role.as_str())?;
        stmt.raw_bind_parameter(5, is_global)?;
        stmt.raw_bind_parameter(6, stored_text)?;
        stmt.raw_bind_parameter(7, folded.as_str())?;
        let mut rows = stmt.raw_query();
        while rows.next()?.is_some() {}
    }
    Ok(())
}

/// Applies incremental message changes and optional source mark update in one transaction.
/// `mark_mode`: 0 = leave mark unchanged, 1 = upsert mark unconditionally (`from == null`),
/// 2 = conditional update `WHERE updated_at = mark_from`.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    conn: &Connection,
    session_id: &str,
    upserts: &[SearchUpsertInput],
    removed: &[i64],
    cut: Option<i64>,
    mark_mode: u32,
    mark_from: Option<i64>,
    mark_to: i64,
    ascii_simple_lower: bool,
) -> Result<()> {
    if upserts.is_empty() && removed.is_empty() && cut.is_none() && mark_mode == 0 {
        return Ok(());
    }
    in_transaction(conn, || {
        if let Some(cut_pos) = cut {
            let mut stmt =
                conn.prepare_cached("DELETE FROM message WHERE session_id = ? AND pos >= ?")?;
            stmt.execute(rusqlite::params![session_id, cut_pos])?;
        }
        upsert_messages(conn, session_id, upserts, ascii_simple_lower)?;
        if !removed.is_empty() {
            let mut drop_stmt =
                conn.prepare_cached("DELETE FROM message WHERE session_id = ? AND pos = ?")?;
            for &pos in removed {
                drop_stmt.execute(rusqlite::params![session_id, pos])?;
            }
        }
        match mark_mode {
            0 => {}
            1 => {
                let mut stmt = conn.prepare_cached(
                    "INSERT INTO source (session_id, updated_at) VALUES (?, ?) \
                     ON CONFLICT (session_id) DO UPDATE SET updated_at = excluded.updated_at",
                )?;
                stmt.execute(rusqlite::params![session_id, mark_to])?;
            }
            2 => {
                let mut stmt = conn.prepare_cached(
                    "UPDATE source SET updated_at = ? WHERE session_id = ? AND updated_at = ?",
                )?;
                stmt.execute(rusqlite::params![
                    mark_to,
                    session_id,
                    mark_from.unwrap_or_default()
                ])?;
            }
            _ => {
                return Err(Error::UserFunctionError("Invalid search mark mode".into()));
            }
        }
        Ok(())
    })
}

/// Replaces all indexed messages for a session in one transaction, returning deleted row count.
pub fn replace(
    conn: &Connection,
    session_id: &str,
    upserts: &[SearchUpsertInput],
    updated_at: i64,
    ascii_simple_lower: bool,
) -> Result<i64> {
    in_transaction(conn, || {
        let deleted = {
            let mut del = conn.prepare_cached("DELETE FROM message WHERE session_id = ?")?;
            del.execute(rusqlite::params![session_id])? as i64
        };
        upsert_messages(conn, session_id, upserts, ascii_simple_lower)?;
        let mut mark = conn.prepare_cached(
            "INSERT INTO source (session_id, updated_at) VALUES (?, ?) \
             ON CONFLICT (session_id) DO UPDATE SET updated_at = excluded.updated_at",
        )?;
        mark.execute(rusqlite::params![session_id, updated_at])?;
        Ok(deleted)
    })
}

/// Idempotently inserts/updates a batch of messages in one transaction.
pub fn add(
    conn: &Connection,
    session_id: &str,
    upserts: &[SearchUpsertInput],
    ascii_simple_lower: bool,
) -> Result<()> {
    if upserts.is_empty() {
        return Ok(());
    }
    in_transaction(conn, || {
        upsert_messages(conn, session_id, upserts, ascii_simple_lower)
    })
}

/// Deletes all indexed messages and source marks for `session_ids` in one transaction,
/// returning total deleted message rows.
pub fn remove(conn: &Connection, session_ids: &[String]) -> Result<i64> {
    if session_ids.is_empty() {
        return Ok(0);
    }
    in_transaction(conn, || {
        let mut del_messages = conn.prepare_cached("DELETE FROM message WHERE session_id = ?")?;
        let mut del_sources = conn.prepare_cached("DELETE FROM source WHERE session_id = ?")?;
        let mut deleted: i64 = 0;
        for session_id in session_ids {
            deleted += del_messages.execute(rusqlite::params![session_id])? as i64;
            del_sources.execute(rusqlite::params![session_id])?;
        }
        Ok(deleted)
    })
}

pub fn marks(conn: &Connection) -> Result<Vec<SearchMarkRow>> {
    let mut stmt = conn.prepare_cached("SELECT session_id, updated_at FROM source")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(SearchMarkRow {
            session_id: row.get(0)?,
            updated_at: row.get(1)?,
        });
    }
    Ok(out)
}

pub fn mark(conn: &Connection, session_id: &str) -> Result<Option<i64>> {
    let mut stmt = conn.prepare_cached("SELECT updated_at FROM source WHERE session_id = ?")?;
    let mut rows = stmt.query([session_id])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get(0)?)),
        None => Ok(None),
    }
}

pub fn set_mark(conn: &Connection, session_id: &str, updated_at: i64) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO source (session_id, updated_at) VALUES (?, ?) \
         ON CONFLICT (session_id) DO UPDATE SET updated_at = excluded.updated_at",
    )?;
    stmt.execute(rusqlite::params![session_id, updated_at])?;
    Ok(())
}

pub fn clear(conn: &Connection, session_id: &str) -> Result<()> {
    let mut stmt = conn.prepare_cached("DELETE FROM message WHERE session_id = ?")?;
    stmt.execute([session_id])?;
    Ok(())
}

pub fn build(conn: &Connection) -> Result<Option<SearchBuildProgress>> {
    let mut stmt = conn
        .prepare_cached("SELECT key, value FROM meta WHERE key IN ('build_done', 'build_total')")?;
    let mut rows = stmt.query([])?;
    let mut done: Option<i64> = None;
    let mut total: Option<i64> = None;
    while let Some(row) = rows.next()? {
        let key = row.get_ref(0)?.as_str()?;
        let val = row.get_ref(1)?.as_str()?;
        if let Ok(parsed) = val.parse::<i64>() {
            match key {
                "build_done" => done = Some(parsed),
                "build_total" => total = Some(parsed),
                _ => {}
            }
        }
    }
    match (done, total) {
        (Some(done), Some(total)) => Ok(Some(SearchBuildProgress { done, total })),
        _ => Ok(None),
    }
}

pub fn set_build(conn: &Connection, progress: Option<&SearchBuildProgress>) -> Result<()> {
    in_transaction(conn, || match progress {
        None => {
            let mut stmt =
                conn.prepare_cached("DELETE FROM meta WHERE key IN ('build_done', 'build_total')")?;
            stmt.execute([])?;
            Ok(())
        }
        Some(p) => {
            let mut stmt = conn.prepare_cached(
                "INSERT INTO meta (key, value) VALUES (?, ?) \
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            )?;
            stmt.execute(rusqlite::params!["build_done", p.done.to_string()])?;
            stmt.execute(rusqlite::params!["build_total", p.total.to_string()])?;
            Ok(())
        }
    })
}

fn pragma_i64(conn: &Connection, sql: &str) -> Result<i64> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([])?;
    match rows.next()? {
        Some(row) => row.get(0),
        None => Ok(0),
    }
}

pub fn pragmas(conn: &Connection) -> Result<SearchPragmas> {
    Ok(SearchPragmas {
        auto_vacuum: pragma_i64(conn, "PRAGMA auto_vacuum")?,
        cache_size: pragma_i64(conn, "PRAGMA cache_size")?,
        temp_store: pragma_i64(conn, "PRAGMA temp_store")?,
        page_count: pragma_i64(conn, "PRAGMA page_count")?,
        freelist_count: pragma_i64(conn, "PRAGMA freelist_count")?,
    })
}

/// Reads a bounded position window `[from, to)` directly from `threads_conn`, decodes KTGZ,
/// extracts searchable messages, folds Unicode, and batch-upserts into `search_conn` in one
/// transaction without crossing N-API per row.
pub fn index_thread_window(
    search_conn: &Connection,
    threads_conn: &Connection,
    session_id: &str,
    from: i64,
    to: i64,
    ascii_simple_lower: bool,
) -> std::result::Result<u32, DualDbError> {
    let extracted = crate::thread_query::thread_messages_in(threads_conn, session_id, from, to)
        .map_err(DualDbError::Source)?;
    if extracted.is_empty() {
        return Ok(0);
    }
    in_transaction(search_conn, || {
        upsert_indexed_messages(search_conn, session_id, &extracted, ascii_simple_lower)
    })
    .map_err(DualDbError::Target)?;
    Ok(extracted.len() as u32)
}

/// Compares `threads_conn` marks against `search_conn` marks, deletes gone/excluded sessions
/// from `search_conn` in one transaction, and returns stale session IDs ordered newest-first.
pub fn reconcile_plan(
    search_conn: &Connection,
    threads_conn: &Connection,
    excluded_session_ids: &[String],
    deferred_marks: &[SearchDeferredMark],
) -> std::result::Result<SearchReconcilePlan, DualDbError> {
    let thread_marks =
        crate::thread_query::thread_marks(threads_conn).map_err(DualDbError::Source)?;
    let known_marks = marks(search_conn).map_err(DualDbError::Target)?;

    let excluded: HashSet<&str> = excluded_session_ids.iter().map(String::as_str).collect();
    let thread_map: HashMap<&str, i64> = thread_marks
        .iter()
        .map(|row| (row.session_id.as_str(), row.updated_at))
        .collect();
    let known_map: HashMap<&str, i64> = known_marks
        .iter()
        .map(|row| (row.session_id.as_str(), row.updated_at))
        .collect();
    let deferred_map: HashMap<&str, Option<i64>> = deferred_marks
        .iter()
        .map(|row| (row.session_id.as_str(), row.base_mark))
        .collect();

    let removed_sessions: Vec<String> = known_marks
        .iter()
        .filter(|row| {
            !thread_map.contains_key(row.session_id.as_str())
                || excluded.contains(row.session_id.as_str())
        })
        .map(|row| row.session_id.clone())
        .collect();

    let deleted_rows = remove(search_conn, &removed_sessions).map_err(DualDbError::Target)?;

    let mut stale: Vec<(i64, String)> = Vec::new();
    for row in &thread_marks {
        let id = row.session_id.as_str();
        if excluded.contains(id) {
            continue;
        }
        let indexed = known_map.get(id).copied();
        if indexed == Some(row.updated_at) {
            continue;
        }
        if let Some(&base_mark) = deferred_map.get(id)
            && indexed == base_mark
        {
            continue;
        }
        stale.push((row.updated_at, row.session_id.clone()));
    }
    stale.sort_by_key(|(updated, _)| std::cmp::Reverse(*updated));

    Ok(SearchReconcilePlan {
        stale_session_ids: stale.into_iter().map(|(_, id)| id).collect(),
        removed_sessions,
        deleted_rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_index_db(with_fts: bool) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        register(&db).unwrap();
        db.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
             CREATE TABLE source (session_id TEXT PRIMARY KEY, updated_at INTEGER NOT NULL) STRICT, WITHOUT ROWID;
             CREATE TABLE message (
               id INTEGER PRIMARY KEY,
               session_id TEXT NOT NULL,
               pos INTEGER NOT NULL,
               entry_id TEXT NOT NULL,
               role TEXT NOT NULL,
               global INTEGER NOT NULL,
               text TEXT NOT NULL,
               folded TEXT NOT NULL
             ) STRICT;
             CREATE UNIQUE INDEX message_by_pos ON message (session_id, pos);",
        )
        .unwrap();
        if with_fts {
            db.execute_batch(
                "CREATE VIRTUAL TABLE message_fts USING fts5(
                   folded, content = 'message', content_rowid = 'id', tokenize = 'trigram');
                 CREATE TRIGGER message_ai AFTER INSERT ON message WHEN new.global = 1 BEGIN
                   INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded);
                 END;
                 CREATE TRIGGER message_ad AFTER DELETE ON message WHEN old.global = 1 BEGIN
                   INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded);
                 END;
                 CREATE TRIGGER message_au_del BEFORE UPDATE ON message WHEN old.global = 1 BEGIN
                   INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded);
                 END;
                 CREATE TRIGGER message_au_ins AFTER UPDATE ON message WHEN new.global = 1 BEGIN
                   INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded);
                 END;",
            )
            .unwrap();
        }
        db
    }

    fn upsert(pos: i64, text: &str, is_global: bool) -> SearchUpsertInput {
        SearchUpsertInput {
            pos,
            entry_id: format!("e{pos}"),
            role: "agent".to_owned(),
            is_global,
            text: text.to_owned(),
            folded: None,
        }
    }

    #[test]
    fn merges_hits_per_row_and_honors_the_display_limit() -> Result<()> {
        let db = Connection::open_in_memory()?;
        register(&db)?;
        let mut statement = db.prepare("SELECT kettu_match_count(?1, ?2, ?3)")?;
        for (text, words, limit, count) in [
            ("ababa", r#"["aba","ba",""]"#, 10, 2),
            ("aaaaa", r#"["aa","aa"]"#, 10, 2),
            ("one two three", r#"["one","three"]"#, 1, 1),
            ("中文🦊中文", r#"["中文","文🦊"]"#, 10, 2),
            ("absent", "[]", 10, 0),
        ] {
            let hits: i64 = statement.query_row((text, words, limit), |row| row.get(0))?;
            assert_eq!(hits, count);
        }
        let real_limit: i64 =
            statement.query_row(("中文中文", r#"["中文"]"#, 2.0), |row| row.get(0))?;
        assert_eq!(real_limit, 2);
        Ok(())
    }

    #[test]
    fn find_find_in_and_batch_mutations_match_fts_and_scan_modes() {
        for has_fts in [true, false] {
            let db = make_index_db(has_fts);
            assert_eq!(
                replace(
                    &db,
                    "s1",
                    &[
                        upsert(0, "Alpha Beta 中文测试 CAFÉ", true),
                        upsert(1, "Internal tool ENOENT_TOKEN", false),
                        upsert(2, "Second alpha entry with alpha again", true),
                    ],
                    100,
                    true
                )
                .unwrap(),
                0
            );
            replace(&db, "s2", &[upsert(5, "Newer alpha hit", true)], 200, true).unwrap();

            let found = find(&db, &["alpha".to_owned()], has_fts).unwrap();
            assert_eq!(
                found,
                vec![
                    SearchCandidate {
                        session_id: "s2".to_owned(),
                        pos: 5,
                        matches: 1,
                        updated_at: 200,
                    },
                    SearchCandidate {
                        session_id: "s1".to_owned(),
                        pos: 2,
                        matches: 2,
                        updated_at: 100,
                    },
                ]
            );
            // Accented Latin folded natively in Rust matches without pre-folded JS input.
            let accent_found = find(&db, &["cafe".to_owned()], has_fts).unwrap();
            assert_eq!(accent_found.len(), 1);
            assert_eq!(accent_found[0].session_id, "s1");

            // Global=0 rows stay out of global find but appear in find_in.
            assert!(
                find(&db, &["enoent_token".to_owned()], has_fts)
                    .unwrap()
                    .is_empty()
            );
            let in_s1 = find_in(&db, "s1", &["alpha".to_owned()], 1, 2000, None).unwrap();
            assert!(in_s1.capped);
            assert_eq!(
                in_s1.matches,
                vec![SearchSessionMatch {
                    pos: 2,
                    entry_id: "e2".to_owned(),
                    role: "agent".to_owned(),
                    occurrences: 2,
                }]
            );
            let tool_hit =
                find_in(&db, "s1", &["enoent_token".to_owned()], 10, 2000, None).unwrap();
            assert!(!tool_hit.capped);
            assert_eq!(tool_hit.matches.len(), 1);
            assert_eq!(tool_hit.matches[0].pos, 1);

            // Apply cut + mark transition.
            apply(
                &db,
                "s1",
                &[upsert(1, "Cut replacement alpha", true)],
                &[],
                Some(1),
                2,
                Some(100),
                150,
                true,
            )
            .unwrap();
            let after_cut = find(&db, &["alpha".to_owned()], has_fts).unwrap();
            assert_eq!(after_cut[1].pos, 1);
            assert_eq!(after_cut[1].updated_at, 150);

            assert_eq!(remove(&db, &["s2".to_owned()]).unwrap(), 1);
            assert_eq!(find(&db, &["alpha".to_owned()], has_fts).unwrap().len(), 1);
        }
    }

    #[test]
    fn snippets_build_all_unicode_and_surrogate_cases_in_rust() {
        let db = make_index_db(true);
        let emoji_prefix = format!("{}needle_here   \n\t  tail", "🦊".repeat(20));
        let hangul = format!(
            "{}한글 검색어 확인{}",
            "머리말 ".repeat(12),
            " 꼬리말".repeat(30)
        );
        replace(
            &db,
            "s1",
            &[
                upsert(0, &emoji_prefix, true),
                upsert(1, "Cafe\u{0301} menu", true),
                upsert(2, "GlobalZero FALLBACK", false),
                upsert(3, &hangul, true),
            ],
            10,
            true,
        )
        .unwrap();

        let rows = snippets(
            &db,
            "needle_here",
            &[
                SearchSnippetPick {
                    session_id: "s1".to_owned(),
                    pos: 0,
                },
                SearchSnippetPick {
                    session_id: "s1".to_owned(),
                    pos: 2,
                },
                SearchSnippetPick {
                    session_id: "s1".to_owned(),
                    pos: 99,
                },
            ],
            true,
        )
        .unwrap();

        assert_eq!(rows.len(), 2);
        assert!(rows[0].snippet.starts_with('\u{2026}'));
        assert!(rows[0].snippet.contains("needle_here tail"));
        assert!(!rows[0].snippet.contains('\n'));
        assert_eq!(rows[1].snippet, "globalzero fallback");

        let accent = snippets(
            &db,
            "cafe",
            &[SearchSnippetPick {
                session_id: "s1".to_owned(),
                pos: 1,
            }],
            true,
        )
        .unwrap();
        assert_eq!(accent[0].snippet, "Cafe\u{0301} menu");

        let hangul_word = unicode_fold::fold_bulk("검색어", true);
        let hangul_snip = snippets(
            &db,
            &hangul_word,
            &[SearchSnippetPick {
                session_id: "s1".to_owned(),
                pos: 3,
            }],
            true,
        )
        .unwrap();
        assert!(hangul_snip[0].snippet.contains("한글 검색어 확인"));
    }

    #[test]
    fn batch_indexes_from_threads_db_and_computes_reconcile_plan() {
        let search_db = make_index_db(true);
        let threads_db = Connection::open_in_memory().unwrap();
        threads_db
            .execute_batch(
                "CREATE TABLE threads (
                   session_id TEXT PRIMARY KEY,
                   agent_id TEXT NOT NULL,
                   acp_session_id TEXT NOT NULL,
                   session_json TEXT NOT NULL,
                   next_pos INTEGER NOT NULL,
                   updated_at INTEGER NOT NULL
                 ) STRICT;
                 CREATE TABLE entries (
                   session_id TEXT NOT NULL,
                   pos INTEGER NOT NULL,
                   turn INTEGER NOT NULL,
                   entry_id TEXT NOT NULL,
                   kind TEXT NOT NULL,
                   json TEXT NOT NULL,
                   PRIMARY KEY (session_id, pos)
                 ) STRICT, WITHOUT ROWID;",
            )
            .unwrap();
        threads_db
            .execute_batch(
                "ALTER TABLE entries ADD COLUMN json_zstd BLOB;
            CREATE INDEX entries_by_kind ON entries(session_id, kind, pos);",
            )
            .unwrap();
        crate::thread_storage::configure(&threads_db, None).unwrap();
        threads_db
            .execute(
                "INSERT INTO threads VALUES ('s1', 'claude-code', 'acp', '{}', 2, 100)",
                [],
            )
            .unwrap();
        threads_db
            .execute(
                "INSERT INTO threads VALUES ('s2', 'claude-code', 'acp', '{}', 1, 200)",
                [],
            )
            .unwrap();
        threads_db
            .execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 0, 0, 'u0', 'user', ?)",
                [r#"{"kind":"user","id":"u0","content":[{"type":"text","text":"CAFÉ batch prompt"}]}"#],
            )
            .unwrap();
        threads_db
            .execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 1, 0, 't1', 'tool', ?)",
                [r#"{"kind":"tool","id":"t1","title":"Shell","toolKind":"execute","status":"completed","content":[{"type":"markdown","markdown":"TOOL_ONLY_TOKEN"}],"locations":[]}"#],
            )
            .unwrap();

        replace(&search_db, "gone", &[upsert(0, "old", true)], 50, true).unwrap();
        let plan = reconcile_plan(&search_db, &threads_db, &["s2".to_owned()], &[]).unwrap();
        assert_eq!(plan.stale_session_ids, vec!["s1".to_owned()]);
        assert_eq!(plan.removed_sessions, vec!["gone".to_owned()]);
        assert_eq!(plan.deleted_rows, 1);

        let indexed = index_thread_window(&search_db, &threads_db, "s1", 0, 10, true).unwrap();
        assert_eq!(indexed, 2);
        set_mark(&search_db, "s1", 100).unwrap();

        assert_eq!(
            find(&search_db, &["cafe".to_owned()], true).unwrap().len(),
            1
        );
        assert!(
            find(&search_db, &["tool_only_token".to_owned()], true)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            find_in(
                &search_db,
                "s1",
                &["tool_only_token".to_owned()],
                10,
                2000,
                None
            )
            .unwrap()
            .matches
            .len(),
            1
        );
    }
}
