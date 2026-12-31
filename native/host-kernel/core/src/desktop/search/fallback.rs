//! Safe, bounded read-only `threads.db` fallback scanning when `search-5.db` is missing,
//! rebuilding, or behind `threads.db` on specific sessions.
//!
//! Never writes to any database file, always decodes stored rows through `entries::read_column`,
//! and fails closed with `Err("needs_host")` whenever scan budgets are exceeded or rows cannot
//! be decoded safely so incomplete results are never presented as complete.

use std::sync::atomic::AtomicBool;

use memchr::{memchr, memchr2, memmem};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};
use serde_json::Value;

use crate::{count_match_byte_spans, is_fast_foldable};

use super::super::entries::ENTRY_GZIP_PREFIX;
use super::extract::{indexed_message_from_value, is_valid_searchable_entry};
use super::fold::{build_snippet, fold_bulk};
use super::state::{
    ERR_NEEDS_HOST, MAX_MATCH_SPANS, SearchCandidate, SearchSnippet, SessionFindHit, ThreadsSchema,
    check_cancelled, read_column,
};

pub(super) const MAX_GLOBAL_FALLBACK_SESSIONS: usize = 256;
pub(super) const MAX_GLOBAL_FALLBACK_ROWS: usize = 16_000;
pub(super) const MAX_GLOBAL_FALLBACK_DECODED_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_GLOBAL_FALLBACK_COMPRESSED_ROWS: usize = 2_000;
pub(super) const MAX_GLOBAL_FALLBACK_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

pub(super) const MAX_SESSION_FALLBACK_ROWS: usize = 20_000;
pub(super) const MAX_SESSION_FALLBACK_DECODED_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_SESSION_FALLBACK_COMPRESSED_ROWS: usize = 2_000;
pub(super) const MAX_SESSION_FALLBACK_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

pub(super) struct ScanBudget {
    sessions_scanned: usize,
    max_sessions: usize,
    rows_scanned: usize,
    max_rows: usize,
    decoded_bytes: usize,
    max_decoded_bytes: usize,
    compressed_rows: usize,
    max_compressed_rows: usize,
    decompressed_bytes: usize,
    max_decompressed_bytes: usize,
}

impl ScanBudget {
    pub(super) fn for_global() -> Self {
        Self {
            sessions_scanned: 0,
            max_sessions: MAX_GLOBAL_FALLBACK_SESSIONS,
            rows_scanned: 0,
            max_rows: MAX_GLOBAL_FALLBACK_ROWS,
            decoded_bytes: 0,
            max_decoded_bytes: MAX_GLOBAL_FALLBACK_DECODED_BYTES,
            compressed_rows: 0,
            max_compressed_rows: MAX_GLOBAL_FALLBACK_COMPRESSED_ROWS,
            decompressed_bytes: 0,
            max_decompressed_bytes: MAX_GLOBAL_FALLBACK_DECOMPRESSED_BYTES,
        }
    }

    pub(super) fn for_session() -> Self {
        Self {
            sessions_scanned: 0,
            max_sessions: 1,
            rows_scanned: 0,
            max_rows: MAX_SESSION_FALLBACK_ROWS,
            decoded_bytes: 0,
            max_decoded_bytes: MAX_SESSION_FALLBACK_DECODED_BYTES,
            compressed_rows: 0,
            max_compressed_rows: MAX_SESSION_FALLBACK_COMPRESSED_ROWS,
            decompressed_bytes: 0,
            max_decompressed_bytes: MAX_SESSION_FALLBACK_DECOMPRESSED_BYTES,
        }
    }

    pub(super) fn charge_session(&mut self) -> Result<(), &'static str> {
        self.sessions_scanned = self.sessions_scanned.checked_add(1).ok_or(ERR_NEEDS_HOST)?;
        if self.sessions_scanned > self.max_sessions {
            return Err(ERR_NEEDS_HOST);
        }
        Ok(())
    }

    fn charge_row(&mut self) -> Result<(), &'static str> {
        self.rows_scanned = self.rows_scanned.checked_add(1).ok_or(ERR_NEEDS_HOST)?;
        if self.rows_scanned > self.max_rows {
            return Err(ERR_NEEDS_HOST);
        }
        Ok(())
    }

    fn charge_compressed_row(&mut self) -> Result<(), &'static str> {
        self.compressed_rows = self.compressed_rows.checked_add(1).ok_or(ERR_NEEDS_HOST)?;
        if self.compressed_rows > self.max_compressed_rows {
            return Err(ERR_NEEDS_HOST);
        }
        Ok(())
    }

    fn check_decoded_addition(&self, len: usize) -> Result<(), &'static str> {
        let next = self.decoded_bytes.checked_add(len).ok_or(ERR_NEEDS_HOST)?;
        if next > self.max_decoded_bytes {
            return Err(ERR_NEEDS_HOST);
        }
        Ok(())
    }

    fn charge_decoded(&mut self, len: usize, compressed: bool) -> Result<(), &'static str> {
        self.decoded_bytes = self.decoded_bytes.checked_add(len).ok_or(ERR_NEEDS_HOST)?;
        if self.decoded_bytes > self.max_decoded_bytes {
            return Err(ERR_NEEDS_HOST);
        }
        if compressed {
            self.decompressed_bytes = self
                .decompressed_bytes
                .checked_add(len)
                .ok_or(ERR_NEEDS_HOST)?;
            if self.decompressed_bytes > self.max_decompressed_bytes {
                return Err(ERR_NEEDS_HOST);
            }
        }
        Ok(())
    }
}

pub(super) struct GlobalThreadMatch {
    pub(super) candidate: SearchCandidate,
    pub(super) snippet: SearchSnippet,
}

// ---------------------------------------------------------------------------
// Sound zero-alloc raw-JSON prefilter (matching native/host-kernel/src/thread_query.rs)
// ---------------------------------------------------------------------------

fn is_json_literal_safe(text: &str) -> bool {
    // Reject control chars, quotes, backslashes, and `/` (which JSON may escape as `\/`).
    text.bytes()
        .all(|b| b >= 0x20 && b != b'"' && b != b'\\' && b != b'/')
}

/// Whether every character in `text` is guaranteed NFD-invariant, non-combining (`!\p{M}`),
/// and has no non-ASCII case folding.
fn is_fold_inert_for_prefilter(text: &str) -> bool {
    if text.is_ascii() {
        return true;
    }
    text.chars().all(|ch| {
        ch.is_ascii()
            || matches!(
                ch,
                '\u{4e00}'..='\u{9fff}'
                    | '\u{3000}'..='\u{301f}'
                    | '\u{2010}'..='\u{2027}'
                    | '\u{2500}'..='\u{257f}'
                    | '\u{ff01}'..='\u{ff0f}'
                    | '\u{ff1a}'..='\u{ff20}'
                    | '\u{ff3b}'..='\u{ff40}'
                    | '\u{ff5b}'..='\u{ff65}'
                    | '\u{1f300}'..='\u{1f6ff}'
                    | '\u{1f900}'..='\u{1faff}'
            )
    })
}

fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    if !needle.iter().any(u8::is_ascii_alphabetic) {
        return memmem::find(haystack, needle).is_some();
    }
    let first = needle[0];
    let last_start = haystack.len() - needle.len();
    let mut pos = 0usize;
    if first.is_ascii_alphabetic() {
        let lo = first.to_ascii_lowercase();
        let hi = first.to_ascii_uppercase();
        while pos <= last_start {
            let Some(rel) = memchr2(lo, hi, &haystack[pos..=last_start]) else {
                return false;
            };
            let at = pos + rel;
            if haystack[at..at + needle.len()].eq_ignore_ascii_case(needle) {
                return true;
            }
            pos = at + 1;
        }
    } else {
        while pos <= last_start {
            let Some(rel) = memchr(first, &haystack[pos..=last_start]) else {
                return false;
            };
            let at = pos + rel;
            if haystack[at..at + needle.len()].eq_ignore_ascii_case(needle) {
                return true;
            }
            pos = at + 1;
        }
    }
    false
}

fn build_prefilter_words(words: &[String]) -> Vec<&[u8]> {
    words
        .iter()
        .filter(|w| !w.is_empty() && is_json_literal_safe(w) && is_fast_foldable(w))
        .map(String::as_bytes)
        .collect()
}

fn prefilter_rejects(decoded: &str, prefilter: &[&[u8]]) -> bool {
    !prefilter.is_empty()
        && memmem::find(decoded.as_bytes(), b"\\u").is_none()
        && is_fold_inert_for_prefilter(decoded)
        && prefilter
            .iter()
            .any(|word| !contains_ascii_ci(decoded.as_bytes(), word))
}

fn read_bounded_entry_column(
    row: &Row<'_>,
    col: usize,
    has_zstd: bool,
    budget: &mut ScanBudget,
) -> Result<String, &'static str> {
    budget.charge_row()?;
    let gzip_prefix = ENTRY_GZIP_PREFIX.as_bytes();
    let is_compressed = if has_zstd {
        match row.get_ref(col + 1).map_err(|_| ERR_NEEDS_HOST)? {
            ValueRef::Blob(_) => true,
            ValueRef::Null => match row.get_ref(col).map_err(|_| ERR_NEEDS_HOST)? {
                ValueRef::Text(bytes) => bytes.starts_with(gzip_prefix),
                _ => return Err(ERR_NEEDS_HOST),
            },
            _ => return Err(ERR_NEEDS_HOST),
        }
    } else {
        match row.get_ref(col).map_err(|_| ERR_NEEDS_HOST)? {
            ValueRef::Text(bytes) => bytes.starts_with(gzip_prefix),
            _ => return Err(ERR_NEEDS_HOST),
        }
    };
    if is_compressed {
        budget.charge_compressed_row()?;
    } else if let ValueRef::Text(bytes) = row.get_ref(col).map_err(|_| ERR_NEEDS_HOST)? {
        budget.check_decoded_addition(bytes.len())?;
    }
    let decoded = read_column(row, col, has_zstd)?;
    budget.charge_decoded(decoded.len(), is_compressed)?;
    Ok(decoded)
}

/// Scans a single differing or unindexed session in `threads.db` for global search matches
/// (`is_global == true`), returning the latest matching message snippet and total match count.
pub(super) fn scan_thread_global(
    conn: &Connection,
    schema: &ThreadsSchema,
    session_id: &str,
    updated_at: i64,
    words: &[String],
    budget: &mut ScanBudget,
    cancel: Option<&AtomicBool>,
) -> Result<Option<GlobalThreadMatch>, &'static str> {
    if words.is_empty() {
        return Ok(None);
    }
    check_cancelled(cancel)?;
    budget.charge_session()?;
    let prefilter = build_prefilter_words(words);

    // `thought` entries are never globally searchable; skip them in SQL to avoid decoding them.
    let sql = if schema.has_json_zstd {
        "SELECT pos, json, json_zstd FROM entries \
         WHERE session_id = ?1 \
           AND kind IN ('user', 'agent', 'tool', 'genui', 'decision') \
         ORDER BY pos DESC"
    } else {
        "SELECT pos, json FROM entries \
         WHERE session_id = ?1 \
           AND kind IN ('user', 'agent', 'tool', 'genui', 'decision') \
         ORDER BY pos DESC"
    };
    let mut stmt = conn.prepare_cached(sql).map_err(|_| ERR_NEEDS_HOST)?;
    let mut rows = stmt.query([session_id]).map_err(|_| ERR_NEEDS_HOST)?;

    let mut latest: Option<(i64, SearchSnippet)> = None;
    let mut matches: i64 = 0;
    let mut seen_rows = 0usize;

    while let Some(row) = rows.next().map_err(|_| ERR_NEEDS_HOST)? {
        if seen_rows & 31 == 0 {
            check_cancelled(cancel)?;
        }
        seen_rows += 1;
        let pos: i64 = row.get(0).map_err(|_| ERR_NEEDS_HOST)?;
        let decoded = read_bounded_entry_column(row, 1, schema.has_json_zstd, budget)?;
        if prefilter_rejects(&decoded, &prefilter) {
            continue;
        }
        let Value::Object(map) =
            serde_json::from_str::<Value>(&decoded).map_err(|_| ERR_NEEDS_HOST)?
        else {
            return Err(ERR_NEEDS_HOST);
        };
        if !is_valid_searchable_entry(&map) {
            continue;
        }
        let Some(indexed) = indexed_message_from_value(pos, &map, true) else {
            continue;
        };
        if !indexed.is_global {
            continue;
        }
        let folded = fold_bulk(&indexed.text, true);
        if !words.iter().all(|w| folded.contains(w.as_str())) {
            continue;
        }
        matches = matches.checked_add(1).ok_or(ERR_NEEDS_HOST)?;
        if latest.is_none() {
            let snippet = build_snippet(&indexed.text, &folded, &words[0], true);
            latest = Some((
                indexed.pos,
                SearchSnippet {
                    entry_id: indexed.entry_id,
                    role: indexed.role.to_owned(),
                    snippet,
                },
            ));
        }
    }

    let Some((pos, snippet)) = latest else {
        return Ok(None);
    };
    Ok(Some(GlobalThreadMatch {
        candidate: SearchCandidate {
            session_id: session_id.to_owned(),
            pos,
            matches,
            updated_at,
        },
        snippet,
    }))
}

/// Scans a single session in `threads.db` for in-session `sessionFind` matches (including both
/// global messages and in-session tools/thoughts), keeping the newest `limit` matches returned
/// in oldest-first order.
pub(super) fn find_in_thread(
    conn: &Connection,
    schema: &ThreadsSchema,
    session_id: &str,
    words: &[String],
    limit: usize,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<SessionFindHit>, bool), &'static str> {
    if words.is_empty() || limit == 0 {
        return Ok((Vec::new(), false));
    }
    check_cancelled(cancel)?;
    let mut budget = ScanBudget::for_session();
    budget.charge_session()?;

    let prefilter = build_prefilter_words(words);
    let mut hit_words: Vec<String> = words.iter().filter(|w| !w.is_empty()).cloned().collect();
    hit_words.sort_unstable();
    hit_words.dedup();

    let sql = if schema.has_json_zstd {
        "SELECT pos, json, json_zstd FROM entries \
         WHERE session_id = ?1 \
           AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
         ORDER BY pos DESC"
    } else {
        "SELECT pos, json FROM entries \
         WHERE session_id = ?1 \
           AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
         ORDER BY pos DESC"
    };
    let mut stmt = conn.prepare_cached(sql).map_err(|_| ERR_NEEDS_HOST)?;
    let mut rows = stmt.query([session_id]).map_err(|_| ERR_NEEDS_HOST)?;

    let mut matches = Vec::with_capacity(limit.min(64));
    let mut capped = false;
    let mut seen_rows = 0usize;

    while let Some(row) = rows.next().map_err(|_| ERR_NEEDS_HOST)? {
        if seen_rows & 31 == 0 {
            check_cancelled(cancel)?;
        }
        seen_rows += 1;
        let pos: i64 = row.get(0).map_err(|_| ERR_NEEDS_HOST)?;
        let decoded = read_bounded_entry_column(row, 1, schema.has_json_zstd, &mut budget)?;
        if prefilter_rejects(&decoded, &prefilter) {
            continue;
        }
        let Value::Object(map) =
            serde_json::from_str::<Value>(&decoded).map_err(|_| ERR_NEEDS_HOST)?
        else {
            return Err(ERR_NEEDS_HOST);
        };
        if !is_valid_searchable_entry(&map) {
            continue;
        }
        let Some(indexed) = indexed_message_from_value(pos, &map, true) else {
            continue;
        };
        let folded = fold_bulk(&indexed.text, true);
        if !words.iter().all(|w| folded.contains(w.as_str())) {
            continue;
        }
        if matches.len() >= limit {
            capped = true;
            break;
        }
        let occurrences =
            count_match_byte_spans(&folded, &hit_words, MAX_MATCH_SPANS).max(1) as u32;
        matches.push(SessionFindHit {
            entry_id: indexed.entry_id,
            role: indexed.role.to_owned(),
            occurrences,
        });
    }

    matches.reverse();
    Ok((matches, capped))
}
