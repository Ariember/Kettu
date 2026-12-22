//! Search index queries, match counting, snippet extraction, and batch writes
//! running directly on the worker's existing SQLite connection.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use napi_derive::napi;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, Error, Result, Statement, functions::FunctionFlags};

use crate::js_text::{is_js_whitespace, utf16_len};

const TRIGRAM_MIN_CHARS: usize = 3;
const SNIPPET_LEAD_UNITS: usize = 24;
const SNIPPET_SPAN_UNITS: usize = 160;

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

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchSnippetRow {
    pub session_id: String,
    pub pos: i64,
    pub entry_id: String,
    pub role: String,
    /// Pre-built snippet when `utf16_len(text) == utf16_len(folded)`.
    pub snippet: Option<String>,
    /// Provided only when folding changed UTF-16 length so JS maps offsets with `fold(text)`.
    pub raw_text: Option<String>,
    pub raw_folded: Option<String>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct SearchUpsertInput {
    pub pos: i64,
    pub entry_id: String,
    pub role: String,
    pub is_global: bool,
    pub text: String,
    /// Pre-folded text from JS for non-fast-foldable inputs, or `None` when Rust should ASCII-fold `text`.
    pub folded: Option<String>,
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
    sql.push_str(" ORDER BY pos DESC LIMIT ?");

    let mut params = Vec::with_capacity(words.len() + 2);
    params.push(SqlValue::Text(session_id.to_owned()));
    for word in words {
        params.push(SqlValue::Text(word.clone()));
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

/// Builds a one-line snippet matching `src/agent-host/search/snippet.ts` when
/// `utf16_len(text) == utf16_len(folded)`.
pub(crate) fn build_equal_length_snippet(text: &str, folded: &str, word: &str) -> String {
    let text_u16_len = utf16_len(text);
    let at_u16 = match folded.find(word) {
        Some(byte_idx) => utf16_len(&folded[..byte_idx]),
        None => 0,
    };
    let mut start_u16 = at_u16.saturating_sub(SNIPPET_LEAD_UNITS);
    let mut end_u16 = at_u16.saturating_add(SNIPPET_SPAN_UNITS).min(text_u16_len);

    // Map UTF-16 cut offsets to UTF-8 byte indices, adjusting surrogate-pair cuts identically
    // to JS `isLowSurrogate(text.charCodeAt(start))` -> `start++` / `end--`.
    let mut start_byte = if start_u16 == 0 { 0 } else { text.len() };
    let mut end_byte = if end_u16 == 0 { 0 } else { text.len() };
    let mut found_start = start_u16 == 0;
    let mut found_end = end_u16 == 0 || end_u16 >= text_u16_len;

    if !found_start || !found_end {
        let mut u16_pos = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            let w = ch.len_utf16();
            if !found_start {
                if start_u16 == u16_pos {
                    start_byte = byte_idx;
                    found_start = true;
                } else if w == 2 && start_u16 == u16_pos + 1 {
                    start_u16 += 1;
                    start_byte = byte_idx + ch.len_utf8();
                    found_start = true;
                }
            }
            if !found_end {
                if end_u16 == u16_pos {
                    end_byte = byte_idx;
                    found_end = true;
                } else if w == 2 && end_u16 == u16_pos + 1 {
                    end_u16 -= 1;
                    end_byte = byte_idx;
                    found_end = true;
                }
            }
            if found_start && found_end {
                break;
            }
            u16_pos += w;
        }
    }

    let slice = if start_byte < end_byte {
        &text[start_byte..end_byte]
    } else {
        ""
    };
    let mut out = String::with_capacity(slice.len().min(256) + 6);
    if start_u16 > 0 {
        out.push('\u{2026}');
    }
    let mut in_space = false;
    let mut wrote_any = false;
    for ch in slice.chars() {
        if is_js_whitespace(ch) {
            if wrote_any {
                in_space = true;
            }
        } else {
            if in_space {
                out.push(' ');
                in_space = false;
            }
            out.push(ch);
            wrote_any = true;
        }
    }
    if end_u16 < text_u16_len {
        out.push('\u{2026}');
    }
    out
}

/// Fetches snippets for a batch of `(sessionId, pos)` picks in a single SQLite pass.
pub fn snippets(
    conn: &Connection,
    word: &str,
    picks: &[SearchSnippetPick],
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
        if utf16_len(text) == utf16_len(folded) {
            let snippet = build_equal_length_snippet(text, folded, word);
            out.push(SearchSnippetRow {
                session_id: pick.session_id.clone(),
                pos: pick.pos,
                entry_id,
                role,
                snippet: Some(snippet),
                raw_text: None,
                raw_folded: None,
            });
        } else {
            out.push(SearchSnippetRow {
                session_id: pick.session_id.clone(),
                pos: pick.pos,
                entry_id,
                role,
                snippet: None,
                raw_text: Some(text.to_owned()),
                raw_folded: Some(folded.to_owned()),
            });
        }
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
                owned_folded = msg.text.to_ascii_lowercase();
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
        upsert_messages(conn, session_id, upserts)?;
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
) -> Result<i64> {
    in_transaction(conn, || {
        let deleted = {
            let mut del = conn.prepare_cached("DELETE FROM message WHERE session_id = ?")?;
            del.execute(rusqlite::params![session_id])? as i64
        };
        upsert_messages(conn, session_id, upserts)?;
        let mut mark = conn.prepare_cached(
            "INSERT INTO source (session_id, updated_at) VALUES (?, ?) \
             ON CONFLICT (session_id) DO UPDATE SET updated_at = excluded.updated_at",
        )?;
        mark.execute(rusqlite::params![session_id, updated_at])?;
        Ok(deleted)
    })
}

/// Idempotently inserts/updates a batch of messages in one transaction.
pub fn add(conn: &Connection, session_id: &str, upserts: &[SearchUpsertInput]) -> Result<()> {
    if upserts.is_empty() {
        return Ok(());
    }
    in_transaction(conn, || upsert_messages(conn, session_id, upserts))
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
                        upsert(0, "Alpha Beta 中文测试", true),
                        upsert(1, "Internal tool ENOENT_TOKEN", false),
                        upsert(2, "Second alpha entry with alpha again", true),
                    ],
                    100
                )
                .unwrap(),
                0
            );
            replace(&db, "s2", &[upsert(5, "Newer alpha hit", true)], 200).unwrap();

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
            // Global=0 rows stay out of global find but appear in find_in.
            assert!(
                find(&db, &["enoent_token".to_owned()], has_fts)
                    .unwrap()
                    .is_empty()
            );
            let in_s1 = find_in(&db, "s1", &["alpha".to_owned()], 1, 2000).unwrap();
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
            let tool_hit = find_in(&db, "s1", &["enoent_token".to_owned()], 10, 2000).unwrap();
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
    fn snippets_handle_surrogate_pairs_whitespace_and_unequal_folded_lengths() {
        let db = make_index_db(true);
        let emoji_prefix = format!("{}needle_here   \n\t  tail", "🦊".repeat(20));
        replace(
            &db,
            "s1",
            &[
                upsert(0, &emoji_prefix, true),
                SearchUpsertInput {
                    pos: 1,
                    entry_id: "e1".to_owned(),
                    role: "user".to_owned(),
                    is_global: true,
                    text: "Cafe\u{0301} menu".to_owned(),
                    folded: Some("cafe menu".to_owned()),
                },
                upsert(2, "GlobalZero FALLBACK", false),
                SearchUpsertInput {
                    pos: 3,
                    entry_id: "e3".to_owned(),
                    role: "agent".to_owned(),
                    is_global: true,
                    text: "Cafe\u{0301} needle_here menu".to_owned(),
                    folded: Some("cafe needle_here menu".to_owned()),
                },
            ],
            10,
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
                    pos: 1,
                },
                SearchSnippetPick {
                    session_id: "s1".to_owned(),
                    pos: 2,
                },
                SearchSnippetPick {
                    session_id: "s1".to_owned(),
                    pos: 3,
                },
                SearchSnippetPick {
                    session_id: "s1".to_owned(),
                    pos: 99,
                },
            ],
        )
        .unwrap();

        assert_eq!(rows.len(), 4);
        let s0 = rows[0].snippet.as_deref().unwrap();
        assert!(s0.starts_with('\u{2026}'));
        assert!(s0.contains("needle_here tail"));
        assert!(!s0.contains('\n'));
        // Row 1 has unequal UTF-16 length (decomposed accent), so raw text/folded are returned.
        assert!(rows[1].snippet.is_none());
        assert_eq!(rows[1].raw_text.as_deref(), Some("Cafe\u{0301} menu"));
        assert_eq!(rows[1].raw_folded.as_deref(), Some("cafe menu"));
        // Row 2 has global=0 (empty text column), falls back to folded text.
        assert_eq!(rows[2].snippet.as_deref(), Some("globalzero fallback"));
        // Row 3 has unequal UTF-16 length and matches `word`, so JS folds for exact offsets.
        assert!(rows[3].snippet.is_none());
        assert_eq!(
            rows[3].raw_text.as_deref(),
            Some("Cafe\u{0301} needle_here menu")
        );
        assert_eq!(rows[3].raw_folded.as_deref(), Some("cafe needle_here menu"));
    }

    #[test]
    fn equal_length_snippet_never_splits_surrogate_pairs_at_start_or_end() {
        // Place a 2-unit emoji right across the start cut (at - 24) and end cut (at + 160).
        let before = format!("a{}needle", "🦊".repeat(15));
        let after = format!("{}z", "🦊".repeat(90));
        let text = format!("{before}{after}");
        let folded = text.to_ascii_lowercase();
        let snip = build_equal_length_snippet(&text, &folded, "needle");
        assert!(snip.starts_with('\u{2026}'));
        assert!(snip.ends_with('\u{2026}'));
        assert!(snip.contains("needle"));
    }
}
