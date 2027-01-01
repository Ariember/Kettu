//! Safe, streaming read-only `threads.db` fallback scanning when `search-5.db` is missing,
//! rebuilding, or behind `threads.db` on specific sessions.
//!
//! Never writes to any database file, decodes each row in O(1) memory through bounded
//! `entries::read_column`, checks cooperative cancellation, and fails closed with
//! `Err("request_failed")` whenever rows cannot be decoded safely so incomplete results are
//! never presented as complete.

use std::sync::atomic::AtomicBool;

use memchr::{memchr, memchr2, memmem};
use rusqlite::Connection;
use serde_json::Value;

use crate::{count_match_byte_spans, is_fast_foldable};

use super::extract::{indexed_message_from_value, is_valid_searchable_entry};
use super::fold::{build_snippet, fold_bulk};
use super::state::{
    ERR_FAILED, MAX_MATCH_SPANS, SearchCandidate, SearchSnippet, SessionFindHit, ThreadsSchema,
    check_cancelled, read_column,
};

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

/// Scans a single differing or unindexed session in `threads.db` for global search matches
/// (`is_global == true`), returning the latest matching message snippet and total match count.
pub(super) fn scan_thread_global(
    conn: &Connection,
    schema: &ThreadsSchema,
    session_id: &str,
    updated_at: i64,
    words: &[String],
    cancel: Option<&AtomicBool>,
) -> Result<Option<GlobalThreadMatch>, &'static str> {
    if words.is_empty() {
        return Ok(None);
    }
    check_cancelled(cancel)?;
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
    let mut stmt = conn.prepare_cached(sql).map_err(|_| ERR_FAILED)?;
    let mut rows = stmt.query([session_id]).map_err(|_| ERR_FAILED)?;

    let mut latest: Option<(i64, SearchSnippet)> = None;
    let mut matches: i64 = 0;
    let mut seen_rows = 0usize;

    while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
        if seen_rows & 31 == 0 {
            check_cancelled(cancel)?;
        }
        seen_rows += 1;
        let pos: i64 = row.get(0).map_err(|_| ERR_FAILED)?;
        let decoded = read_column(row, 1, schema.has_json_zstd)?;
        if prefilter_rejects(&decoded, &prefilter) {
            continue;
        }
        let Value::Object(map) = serde_json::from_str::<Value>(&decoded).map_err(|_| ERR_FAILED)?
        else {
            return Err(ERR_FAILED);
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
        matches = matches.checked_add(1).ok_or(ERR_FAILED)?;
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
    let mut stmt = conn.prepare_cached(sql).map_err(|_| ERR_FAILED)?;
    let mut rows = stmt.query([session_id]).map_err(|_| ERR_FAILED)?;

    let mut matches = Vec::with_capacity(limit.min(64));
    let mut capped = false;
    let mut seen_rows = 0usize;

    while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
        if seen_rows & 31 == 0 {
            check_cancelled(cancel)?;
        }
        seen_rows += 1;
        let pos: i64 = row.get(0).map_err(|_| ERR_FAILED)?;
        let decoded = read_column(row, 1, schema.has_json_zstd)?;
        if prefilter_rejects(&decoded, &prefilter) {
            continue;
        }
        let Value::Object(map) = serde_json::from_str::<Value>(&decoded).map_err(|_| ERR_FAILED)?
        else {
            return Err(ERR_FAILED);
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
