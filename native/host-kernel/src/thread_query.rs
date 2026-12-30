//! Thread database query, matching, aggregation, streaming chunk encoding, and
//! KTGZ backfill routines running directly on the worker's existing SQLite connection.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use memchr::{memchr, memchr2, memmem};
use napi_derive::napi;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, Result};
use serde_json::Value;

use crate::entry_codec::{decode_entry_json, encode_entry_json};
use crate::js_text::{is_js_whitespace, trim_js, utf16_len};
use crate::search::extract::{
    NativeIndexedMessage, indexed_message_from_value, is_valid_searchable_entry,
};
use crate::search::unicode_fold::fold_bulk;
use crate::search::{SearchFindInResult, SearchSessionMatch, count_hits};

const ENTRY_GZIP_PREFIX: &str = "KTGZ:";
const OUTPUT_REFERENCES_LIMIT: usize = 50;
const OUTPUT_REPLY_MAX_UNITS: usize = 600;
const MAX_SAFE_INT_U64: u64 = 9_007_199_254_740_991;

const SQL_OF_KIND: &str = "SELECT pos, json FROM kettu_thread_entries_by_kind \
     WHERE session_id = ? AND kind = ? ORDER BY pos DESC";
const SQL_LATEST_PLAN: &str = "SELECT pos, json FROM kettu_thread_entries_by_kind \
     WHERE session_id = ? AND kind = 'plan' ORDER BY pos DESC LIMIT 1";
const SQL_USER_MESSAGES: &str = "SELECT e.pos, e.entry_id, t.title, json_extract(e.json, '$.at') AS at, \
      CASE WHEN instr(e.json, '<kettu-bot-context>') > 0 \
        THEN (SELECT group_concat(json_extract(part.value, '$.text'), char(10)) \
          FROM json_each(e.json, '$.content') AS part \
          WHERE json_extract(part.value, '$.type') = 'text') \
        ELSE substr((SELECT group_concat(json_extract(part.value, '$.text'), char(10)) \
          FROM json_each(e.json, '$.content') AS part \
          WHERE json_extract(part.value, '$.type') = 'text'), 1, ?) \
      END AS text, \
      (SELECT group_concat(COALESCE( \
          json_extract(part.value, '$.ref.attachment.name'), \
          json_extract(part.value, '$.ref.name')), ', ') \
        FROM json_each(e.json, '$.content') AS part \
        WHERE json_extract(part.value, '$.type') = 'ref') AS names \
    FROM kettu_thread_entries_by_kind e \
    LEFT JOIN outline_titles t ON t.session_id = e.session_id AND t.pos = e.pos \
    WHERE e.session_id = ? AND e.kind = 'user' \
      AND json_extract(e.json, '$.from') IS NULL \
      AND json_extract(e.json, '$.approval') IS NULL \
      AND json_extract(e.json, '$.kettu') IS NULL \
    ORDER BY e.pos";
const SQL_ARTIFACT_WRITES: &str = "SELECT json_extract(json, '$.artifactId') AS id, \
        json_extract(json, '$.title') AS title, \
        json_extract(json, '$.action') AS action \
     FROM kettu_thread_entries_by_kind \
     WHERE session_id = ? AND kind = 'artifact' ORDER BY pos DESC";
const SQL_LAST_TURN_MS: &str = "SELECT json_extract(json, '$.durationMs') AS ms \
     FROM kettu_thread_entries_by_kind \
     WHERE session_id = ? AND kind = 'turn_end' ORDER BY pos DESC LIMIT 1";
const SQL_TURN_STARTS: &str = "SELECT pos, json FROM kettu_thread_entries_by_kind WHERE session_id = ? AND kind = 'user' \
     UNION ALL \
     SELECT pos, json FROM kettu_thread_entries_by_kind WHERE session_id = ? AND kind = 'takeover' \
     ORDER BY pos";
const SQL_LINKING_REPLIES: &str = "SELECT \
       CASE WHEN substr(json, 1, 5) = 'KTGZ:' THEN NULL ELSE json_extract(json, '$.markdown') END AS markdown, \
       CASE WHEN substr(json, 1, 5) = 'KTGZ:' THEN json ELSE NULL END AS compressed \
     FROM kettu_thread_entries_by_kind \
     WHERE session_id = ? AND kind = 'agent' \
       AND (substr(json, 1, 5) = 'KTGZ:' OR instr(json, 'github.com/') > 0) \
     ORDER BY pos DESC";
const SQL_LAST_REPLY: &str = "SELECT \
       CASE WHEN substr(json, 1, 5) = 'KTGZ:' THEN NULL ELSE substr(json_extract(json, '$.markdown'), 1, ?) END AS markdown, \
       CASE WHEN substr(json, 1, 5) = 'KTGZ:' THEN json ELSE NULL END AS compressed \
     FROM kettu_thread_entries_by_kind \
     WHERE session_id = ? AND kind = 'agent' \
       AND (substr(json, 1, 5) = 'KTGZ:' OR trim(json_extract(json, '$.markdown'), char(9, 10, 13, 32)) <> '') \
     ORDER BY pos DESC";
const SQL_TURN_USAGE_COSTS: &str = "SELECT json_extract(json, '$.usage.costUsd') AS cost_usd, \
        json_extract(json, '$.usage.partialCost') AS partial_cost \
     FROM kettu_thread_entries_by_kind \
     WHERE session_id = ? AND kind = 'turn_end' \
       AND json_type(json, '$.usage') = 'object'";
const SQL_UNCOMPRESSED_ENTRIES: &str = "SELECT pos, json FROM entries INDEXED BY entries_by_kind \
     WHERE session_id = ? AND kind = ? AND pos > ? \
       AND json_zstd IS NULL AND substr(json, 1, 5) <> 'KTGZ:' \
       AND octet_length(json) >= ? \
     ORDER BY pos ASC LIMIT ?";

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeRawEntryRow {
    pub pos: i64,
    pub json: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeOutputArtifact {
    pub id: String,
    pub title: String,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeThreadOutputs {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub updated_at: i64,
    pub artifacts: Vec<NativeOutputArtifact>,
    /// `None` when `cached_updated_at == Some(updated_at)` (cache hit).
    pub references: Option<Vec<String>>,
    pub reply: Option<String>,
    pub turn_ms: Option<f64>,
    pub plan_pos: Option<i64>,
    pub plan_json: Option<String>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeThreadUsageRow {
    pub session_id: String,
    pub found: bool,
    pub agent_id: Option<String>,
    pub session_json: Option<String>,
    pub estimated_cost_usd: Option<f64>,
    pub estimated_partial: bool,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeOutlineItem {
    pub pos: i64,
    pub entry_id: String,
    pub text: String,
    pub raw_title: Option<String>,
    pub at: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeThreadOutline {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub entries: Vec<NativeOutlineItem>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeLatestTurnReply {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub reply: Option<String>,
    pub failed_positions: Vec<i64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadEntriesRead {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub entries: Vec<NativeRawEntryRow>,
    pub failed_positions: Vec<i64>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadHistory {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub total: i64,
    pub first: i64,
    pub takeover_agent_id: Option<String>,
    pub entries: Vec<NativeRawEntryRow>,
    pub failed_positions: Vec<i64>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadPageRead {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub from: i64,
    pub older: Option<i64>,
    pub entries: Vec<NativeRawEntryRow>,
    pub plan_pos: Option<i64>,
    pub plan_json: Option<String>,
    pub failed_pos: Option<i64>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadPageWindowRead {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub from: i64,
    pub older: Option<i64>,
    pub newer: Option<i64>,
    pub entries: Vec<NativeRawEntryRow>,
    pub plan_pos: Option<i64>,
    pub plan_json: Option<String>,
    pub failed_pos: Option<i64>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadEntryRead {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub pos: Option<i64>,
    pub json: Option<String>,
    pub failed_pos: Option<i64>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadLoadRead {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub entries: Vec<NativeRawEntryRow>,
    pub set_aside: Vec<NativeRawEntryRow>,
    pub failed_pos: Option<i64>,
    pub failed_set_aside_positions: Vec<i64>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeKtgzBackfillBatch {
    pub scanned: i64,
    pub compressed: i64,
    pub last_pos: Option<i64>,
    pub done_kind: bool,
    pub stored_bytes_saved: i64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadMark {
    pub session_id: String,
    pub updated_at: i64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeThreadState {
    pub next_pos: i64,
    pub updated_at: i64,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeOutlineTitleInput {
    pub pos: i64,
    pub title: String,
}

#[derive(Debug)]
pub struct EncodedThreadResult {
    pub agent_id: String,
    pub acp_session_id: String,
    pub session_json: String,
    pub entry_chunks: Vec<Vec<u8>>,
    pub entry_count: i64,
    pub total_bytes: i64,
    pub set_aside: Vec<NativeRawEntryRow>,
    pub window_from: Option<i64>,
    pub window_left: Vec<(String, i64)>,
    pub failed_pos: Option<i64>,
    pub failed_set_aside_positions: Vec<i64>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum BackfillError {
    Sqlite(rusqlite::Error),
    Encode(napi::Error),
}

impl From<rusqlite::Error> for BackfillError {
    fn from(value: rusqlite::Error) -> Self {
        Self::Sqlite(value)
    }
}

struct ThreadHeader {
    agent_id: String,
    acp_session_id: String,
    session_json: String,
    next_pos: i64,
    updated_at: i64,
}

fn read_thread_header(conn: &Connection, session_id: &str) -> Result<Option<ThreadHeader>> {
    let mut stmt = conn.prepare_cached(
        "SELECT agent_id, acp_session_id, session_json, next_pos, updated_at \
         FROM threads WHERE session_id = ?",
    )?;
    let mut rows = stmt.query([session_id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    Ok(Some(ThreadHeader {
        agent_id: row.get(0)?,
        acp_session_id: row.get(1)?,
        session_json: row.get(2)?,
        next_pos: row.get(3)?,
        updated_at: row.get(4)?,
    }))
}

/// Returns `EXPLAIN QUERY PLAN` detail lines for one of the Rust-owned indexed queries.
pub fn thread_explain_query_plan(conn: &Connection, name: &str) -> Result<Option<Vec<String>>> {
    let sql = match name {
        "ofKind" => SQL_OF_KIND,
        "latestPlan" => SQL_LATEST_PLAN,
        "userMessages" => SQL_USER_MESSAGES,
        "artifactWrites" => SQL_ARTIFACT_WRITES,
        "lastTurnMs" => SQL_LAST_TURN_MS,
        "turnStarts" => SQL_TURN_STARTS,
        "linkingReplies" => SQL_LINKING_REPLIES,
        "lastReply" => SQL_LAST_REPLY,
        "turnUsageCosts" => SQL_TURN_USAGE_COSTS,
        "uncompressedEntries" => SQL_UNCOMPRESSED_ENTRIES,
        _ => return Ok(None),
    };
    let explain = format!("EXPLAIN QUERY PLAN {sql}");
    let mut stmt = conn.prepare(&explain)?;
    let mut rows = stmt.raw_query();
    let mut details = Vec::new();
    while let Some(row) = rows.next()? {
        // SQLite EXPLAIN QUERY PLAN columns: (id, parent, notused, detail).
        details.push(row.get::<_, String>(3)?);
    }
    Ok(Some(details))
}

fn decode_entry_raw(raw: &str) -> Option<Cow<'_, str>> {
    if !raw.starts_with(ENTRY_GZIP_PREFIX) {
        return Some(Cow::Borrowed(raw));
    }
    decode_entry_json(raw.to_owned()).map(Cow::Owned)
}

fn is_json_literal_safe(text: &str) -> bool {
    text.bytes().all(|b| b >= 0x20 && b != b'"' && b != b'\\')
}

fn is_fast_foldable(text: &str) -> bool {
    if text.is_ascii() {
        return true;
    }
    text.chars()
        .all(|ch| ch.is_ascii() || ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

/// Whether every character in `text` is guaranteed NFD-invariant, non-combining (`!\p{M}`),
/// and has no non-ASCII case folding. Covers ASCII, CJK Unified Ideographs, common CJK/general/
/// fullwidth punctuation, box drawing, and emoji while excluding accented Latin, combining marks,
/// math symbols with NFD decompositions (e.g. U+2260 `!=`), Hangul, Greek, and Cyrillic.
pub(crate) fn is_fold_inert_for_prefilter(text: &str) -> bool {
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

/// Zero-allocation SIMD ASCII case-insensitive substring check (`needle` must be lowercase).
pub(crate) fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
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

fn slice_utf16(s: &str, max_units: usize) -> &str {
    if max_units == 0 {
        return "";
    }
    if s.len() <= max_units {
        return s;
    }
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_units {
            return &s[..byte_idx];
        }
        units += ch_units;
    }
    s
}

/// Strips one or more leading `<kettu-bot-context>...</kettu-bot-context>` blocks,
/// matching `stripLegacyBotContext` in `src/shared/thread.ts`.
pub(crate) fn strip_legacy_bot_context(text: &str) -> &str {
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

fn value_to_js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn has_blob(conn: &Connection, session_id: &str, hash: &str) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM blob_refs WHERE session_id = ?1 AND hash = ?2
            AND kettu_has_blob(hash, size))
         OR EXISTS(SELECT 1 FROM blobs WHERE session_id = ?1 AND hash = ?2)",
    )?;
    stmt.query_row([session_id, hash], |row| row.get(0))
}

fn read_blob_bytes(conn: &Connection, session_id: &str, hash: &str) -> Result<Option<Vec<u8>>> {
    let mut stmt = conn.prepare_cached(
        "SELECT COALESCE(
            (SELECT kettu_read_blob(hash, size) FROM blob_refs WHERE session_id = ?1 AND hash = ?2),
            (SELECT data FROM blobs WHERE session_id = ?1 AND hash = ?2))",
    )?;
    stmt.query_row([session_id, hash], |row| row.get(0))
}

fn resolve_single_ref(
    conn: &Connection,
    session_id: &str,
    ref_obj: &mut serde_json::Map<String, Value>,
    inline_images: bool,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    let Some(hash) = ref_obj
        .get("blob")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(false);
    };
    let is_image = ref_obj.get("kind").and_then(Value::as_str) == Some("image");
    if !inline_images && is_image {
        if has_blob(conn, session_id, &hash)? {
            let mut replacement = serde_json::Map::with_capacity(3);
            replacement.insert("kind".to_owned(), Value::String("image".to_owned()));
            if let Some(mime) = ref_obj.get("mimeType").cloned() {
                replacement.insert("mimeType".to_owned(), mime);
            }
            replacement.insert("blob".to_owned(), Value::String(hash));
            *ref_obj = replacement;
        } else {
            warnings.push(format!("Media {hash} of session {session_id} is missing"));
            let label = value_to_js_string(ref_obj.get("mimeType"));
            let mut replacement = serde_json::Map::with_capacity(2);
            replacement.insert("kind".to_owned(), Value::String("unsupported".to_owned()));
            replacement.insert("label".to_owned(), Value::String(label));
            *ref_obj = replacement;
        }
        return Ok(true);
    }
    match read_blob_bytes(conn, session_id, &hash)? {
        Some(bytes) => {
            ref_obj.remove("blob");
            ref_obj.insert("data".to_owned(), Value::String(STANDARD.encode(&bytes)));
            Ok(true)
        }
        None => {
            warnings.push(format!("Media {hash} of session {session_id} is missing"));
            let label = value_to_js_string(ref_obj.get("mimeType"));
            let mut replacement = serde_json::Map::with_capacity(2);
            replacement.insert("kind".to_owned(), Value::String("unsupported".to_owned()));
            replacement.insert("label".to_owned(), Value::String(label));
            *ref_obj = replacement;
            Ok(true)
        }
    }
}

/// Resolves stored blob references on a decoded entry JSON string when needed.
/// Returns `Ok(None)` when the row had corrupt KTGZ or invalid JSON on a blob-mentioning row.
fn decode_and_resolve_entry(
    conn: &Connection,
    session_id: &str,
    raw_stored: &str,
    inline_images: bool,
    warnings: &mut Vec<String>,
) -> Result<Option<String>> {
    let is_compressed = raw_stored.starts_with(ENTRY_GZIP_PREFIX);
    let Some(decoded) = decode_entry_raw(raw_stored) else {
        return Ok(None);
    };
    if is_compressed || !decoded.contains("\"blob\"") {
        return Ok(Some(decoded.into_owned()));
    }
    let Ok(mut value) = serde_json::from_str::<Value>(&decoded) else {
        return Ok(None);
    };
    let Some(obj) = value.as_object_mut() else {
        return Ok(Some(decoded.into_owned()));
    };
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut changed = false;
    match kind.as_str() {
        "decision" => {
            if let Some(items) = obj.get_mut("fallbackImages").and_then(Value::as_array_mut) {
                for item in items {
                    if let Some(img) = item
                        .as_object_mut()
                        .and_then(|m| m.get_mut("image"))
                        .and_then(Value::as_object_mut)
                        && resolve_single_ref(conn, session_id, img, inline_images, warnings)?
                    {
                        changed = true;
                    }
                }
            }
        }
        "agent" => {
            if let Some(items) = obj.get_mut("attachments").and_then(Value::as_array_mut) {
                for item in items {
                    if let Some(ref_obj) = item.as_object_mut()
                        && resolve_single_ref(conn, session_id, ref_obj, inline_images, warnings)?
                    {
                        changed = true;
                    }
                }
            }
        }
        "user" | "session_message" | "tool" => {
            if let Some(items) = obj.get_mut("content").and_then(Value::as_array_mut) {
                for item in items {
                    let Some(item_obj) = item.as_object_mut() else {
                        continue;
                    };
                    if item_obj.get("type").and_then(Value::as_str) != Some("ref") {
                        continue;
                    }
                    if let Some(ref_obj) = item_obj.get_mut("ref").and_then(Value::as_object_mut)
                        && resolve_single_ref(conn, session_id, ref_obj, inline_images, warnings)?
                    {
                        changed = true;
                    }
                }
            }
        }
        _ => {}
    }
    if !changed {
        return Ok(Some(decoded.into_owned()));
    }
    Ok(serde_json::to_string(&value).ok())
}

fn is_ref_with_stored_blob(ref_obj: &serde_json::Map<String, Value>) -> bool {
    if ref_obj
        .get("blob")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
    {
        return true;
    }
    if ref_obj.get("kind").and_then(Value::as_str) == Some("attachment")
        && ref_obj
            .get("attachment")
            .and_then(Value::as_object)
            .and_then(|a| a.get("blob"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    {
        return true;
    }
    false
}

fn has_stored_blob_ref(obj: &serde_json::Map<String, Value>) -> bool {
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "decision" => obj
            .get("fallbackImages")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.as_object()
                        .and_then(|m| m.get("image"))
                        .and_then(Value::as_object)
                        .is_some_and(is_ref_with_stored_blob)
                })
            }),
        "agent" => obj
            .get("attachments")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.as_object().is_some_and(is_ref_with_stored_blob))
            }),
        "user" | "session_message" | "tool" => obj
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.as_object()
                        .filter(|m| m.get("type").and_then(Value::as_str) == Some("ref"))
                        .and_then(|m| m.get("ref"))
                        .and_then(Value::as_object)
                        .is_some_and(is_ref_with_stored_blob)
                })
            }),
        _ => false,
    }
}

fn is_compressible_entry(obj: &serde_json::Map<String, Value>) -> bool {
    match obj.get("kind").and_then(Value::as_str) {
        Some("tool") => true,
        Some("agent") | Some("thought") => obj.get("streaming") == Some(&Value::Bool(false)),
        _ => false,
    }
}

fn value_mentions_text(val: &Value, text: &str) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    match obj.get("kind").and_then(Value::as_str) {
        Some("agent") => obj
            .get("markdown")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains(text)),
        Some("user") => obj
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.as_object().is_some_and(|part| {
                        part.get("type").and_then(Value::as_str) == Some("text")
                            && part
                                .get("text")
                                .and_then(Value::as_str)
                                .is_some_and(|s| s.contains(text))
                    })
                })
            }),
        Some("tool") => {
            if obj.get("toolKind").and_then(Value::as_str) == Some("delete") {
                return false;
            }
            let content = obj.get("content").and_then(Value::as_array);
            if let Some(items) = content {
                for item in items {
                    if let Some(part) = item.as_object()
                        && part.get("type").and_then(Value::as_str) == Some("ref")
                        && part
                            .get("ref")
                            .and_then(Value::as_object)
                            .and_then(|r| r.get("kind"))
                            .and_then(Value::as_str)
                            == Some("image")
                    {
                        return false;
                    }
                }
            }
            if let Some(locations) = obj.get("locations").and_then(Value::as_array) {
                for loc in locations {
                    if loc
                        .as_object()
                        .and_then(|m| m.get("path"))
                        .and_then(Value::as_str)
                        == Some(text)
                    {
                        return true;
                    }
                }
            }
            if let Some(items) = content {
                for item in items {
                    if let Some(part) = item.as_object()
                        && part.get("type").and_then(Value::as_str) == Some("diff")
                        && part.get("path").and_then(Value::as_str) == Some(text)
                    {
                        return true;
                    }
                }
            }
            false
        }
        _ => false,
    }
}

/// Checks whether any agent reply, user text message, or non-deleted non-image tool location/diff
/// in `session_id` authorizes `text`, scanning newest-first and decoding KTGZ in Rust.
pub fn thread_mentions(conn: &Connection, session_id: &str, text: &str) -> Result<bool> {
    if text.is_empty() {
        return Ok(false);
    }
    let safe = is_json_literal_safe(text);
    let finder = memmem::Finder::new(text.as_bytes());
    let mut stmt = conn.prepare_cached(
        "SELECT kind, json FROM kettu_thread_entries \
         WHERE session_id = ? AND kind IN ('agent', 'user', 'tool') \
         ORDER BY pos DESC",
    )?;
    let mut rows = stmt.query([session_id])?;
    while let Some(row) = rows.next()? {
        let kind = row.get_ref(0)?.as_str()?;
        let raw_stored = row.get_ref(1)?.as_str()?;
        let is_compressed = raw_stored.starts_with(ENTRY_GZIP_PREFIX);
        if is_compressed && kind == "user" {
            continue;
        }
        let decoded = if is_compressed {
            let Some(d) = decode_entry_raw(raw_stored) else {
                continue;
            };
            d
        } else {
            Cow::Borrowed(raw_stored)
        };
        if safe && finder.find(decoded.as_bytes()).is_none() {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(&decoded) else {
            continue;
        };
        if value_mentions_text(&parsed, text) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_github_url_body_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'-'
                | b'.'
                | b'/'
                | b'?'
                | b'#'
                | b'='
                | b'&'
                | b'%'
                | b'~'
                | b'+'
                | b':'
                | b'@'
                | b'!'
                | b'$'
                | b'*'
                | b','
                | b';'
        )
}

fn is_schemeless_prev_forbidden(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'.'
                | b'@'
                | b'/'
                | b':'
                | b'='
                | b'?'
                | b'&'
                | b'%'
                | b'#'
                | b'~'
                | b'+'
                | b'-'
        )
}

fn is_github_login(owner: &str) -> bool {
    let base = owner.strip_suffix("[bot]").unwrap_or(owner);
    let bytes = base.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_repository_name(repo: &str) -> bool {
    if repo == "." || repo == ".." {
        return false;
    }
    let bytes = repo.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_' || bytes[0] == b'.';
    first_ok
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

fn normalize_url_path_segments(raw_path: &str) -> Vec<&str> {
    let mut segs: Vec<&str> = Vec::new();
    for seg in raw_path.split('/') {
        match seg {
            "." => {}
            ".." => {
                segs.pop();
            }
            other => segs.push(other),
        }
    }
    segs
}

/// Validates and canonicalizes a `https://(www.)?github.com/...` URL,
/// matching `githubReferenceFromLink` in `src/shared/git.ts`.
fn github_reference_from_https(href: &str) -> Option<String> {
    let rest = href.strip_prefix("https://")?;
    let slash_idx = rest.find('/')?;
    let authority = &rest[..slash_idx];
    if authority.contains('@') || authority.contains(':') {
        return None;
    }
    if !authority.eq_ignore_ascii_case("github.com")
        && !authority.eq_ignore_ascii_case("www.github.com")
    {
        return None;
    }
    let path_and_more = &rest[slash_idx + 1..];
    let path_end = path_and_more
        .find(['?', '#'])
        .unwrap_or(path_and_more.len());
    let raw_path = &path_and_more[..path_end];
    let segments = normalize_url_path_segments(raw_path);
    if segments.len() < 4 {
        return None;
    }
    let owner = segments[0];
    let repo = segments[1];
    let kind = segments[2];
    let number_str = segments[3];
    if !matches!(kind, "pull" | "issues" | "stacks") {
        return None;
    }
    if number_str.is_empty() || !number_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u64 = number_str.parse().ok()?;
    if !(1..=MAX_SAFE_INT_U64).contains(&number) {
        return None;
    }
    if !is_github_login(owner) || !is_repository_name(repo) {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}/{kind}/{number}"))
}

fn trim_trailing_link_punct(raw: &str) -> &str {
    raw.trim_end_matches(['.', ',', ';', ':', '!', '?'])
}

/// Extracts canonical GitHub PR/issue/stack URLs in document order,
/// matching `githubLinks(markdown)` in `src/agent-host/threads/db.ts`.
pub(crate) fn github_links(markdown: &str) -> Vec<String> {
    if memmem::find(markdown.as_bytes(), b"github.com/").is_none() {
        return Vec::new();
    }
    let bytes = markdown.as_bytes();
    let mut links: Vec<(usize, String)> = Vec::new();

    // 1) Explicit https://(www.)?github.com/... links
    let mut pos = 0usize;
    while let Some(rel) = markdown[pos..].find("https://") {
        let start = pos + rel;
        let after_scheme = &markdown[start + "https://".len()..];
        let host_len = if after_scheme.starts_with("github.com/") {
            "github.com/".len()
        } else if after_scheme.starts_with("www.github.com/") {
            "www.github.com/".len()
        } else {
            pos = start + "https://".len();
            continue;
        };
        let body_start = start + "https://".len() + host_len;
        let mut end = body_start;
        while end < bytes.len() && is_github_url_body_byte(bytes[end]) {
            end += 1;
        }
        if end > body_start {
            let candidate = trim_trailing_link_punct(&markdown[start..end]);
            if let Some(canonical) = github_reference_from_https(candidate) {
                links.push((start, canonical));
            }
            pos = end;
        } else {
            pos = body_start;
        }
    }

    // 2) Schemeless (www.)?github.com/owner/repo/(issues|pull|stacks)/N... links
    let finder = memmem::Finder::new(b"github.com/");
    let mut search_from = 0usize;
    while let Some(rel) = finder.find(&bytes[search_from..]) {
        let gh_idx = search_from + rel;
        let start = if gh_idx >= 4 && &bytes[gh_idx - 4..gh_idx] == b"www." {
            gh_idx - 4
        } else {
            gh_idx
        };
        // Lookbehind: `(?<![\w.@/:=?&%#~+-])`
        if start > 0 && is_schemeless_prev_forbidden(bytes[start - 1]) {
            search_from = gh_idx + "github.com/".len();
            continue;
        }
        // Parse `owner/repo/(issues|pull|stacks)/\d+`
        let p0 = gh_idx + "github.com/".len();
        let mut p = p0;
        let is_seg = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-');
        while p < bytes.len() && is_seg(bytes[p]) {
            p += 1;
        }
        if p == p0 || p >= bytes.len() || bytes[p] != b'/' {
            search_from = p0;
            continue;
        }
        p += 1;
        let repo_start = p;
        while p < bytes.len() && is_seg(bytes[p]) {
            p += 1;
        }
        if p == repo_start || p >= bytes.len() || bytes[p] != b'/' {
            search_from = p0;
            continue;
        }
        p += 1;
        let after_repo = &markdown[p..];
        let kind_len = if after_repo.starts_with("issues/") {
            "issues/".len()
        } else if after_repo.starts_with("pull/") {
            "pull/".len()
        } else if after_repo.starts_with("stacks/") {
            "stacks/".len()
        } else {
            search_from = p0;
            continue;
        };
        p += kind_len;
        let num_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if p == num_start {
            search_from = p0;
            continue;
        }
        let mut end = p;
        if end < bytes.len() && matches!(bytes[end], b'/' | b'?' | b'#') {
            end += 1;
            while end < bytes.len() && is_github_url_body_byte(bytes[end]) {
                end += 1;
            }
        }
        // Lookahead: `(?![\w-])`
        if end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
        {
            search_from = end;
            continue;
        }
        let written = trim_trailing_link_punct(&markdown[start..end]);
        let full = format!("https://{written}");
        if let Some(canonical) = github_reference_from_https(&full) {
            links.push((start, canonical));
        }
        search_from = end;
    }

    links.sort_by_key(|(at, _)| *at);
    links.into_iter().map(|(_, url)| url).collect()
}

fn artifact_visible(owner_account_id: Option<&str>, account_id: Option<&str>) -> bool {
    match owner_account_id {
        None => true,
        Some(owner) => account_id.is_some_and(|acc| acc == owner),
    }
}

fn optional_text_from_ref(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Text(b) => Some(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(r) => Some(r.to_string()),
        ValueRef::Blob(b) => Some(String::from_utf8_lossy(b).into_owned()),
    }
}

fn extract_markdown_from_ktgz(raw_compressed: &str, raw_filter: Option<&str>) -> Option<String> {
    let decoded = decode_entry_raw(raw_compressed)?;
    if let Some(needle) = raw_filter
        && memmem::find(decoded.as_bytes(), needle.as_bytes()).is_none()
    {
        return None;
    }
    let parsed: Value = serde_json::from_str(&decoded).ok()?;
    parsed
        .as_object()?
        .get("markdown")?
        .as_str()
        .map(str::to_owned)
}

/// Aggregates sidebar outputs (artifacts, GitHub references, latest non-blank reply, last turn
/// duration, latest plan) in a single pass on the existing SQLite connection.
pub fn thread_outputs(
    conn: &Connection,
    session_id: &str,
    account_id: Option<&str>,
    cached_updated_at: Option<i64>,
) -> Result<Option<NativeThreadOutputs>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };

    // 1) Artifact writes (latest action wins, respecting owner visibility)
    let mut artifacts = Vec::new();
    let mut seen_artifacts: HashSet<String> = HashSet::new();
    {
        let mut writes_stmt = conn.prepare_cached(SQL_ARTIFACT_WRITES)?;
        let mut owner_stmt =
            conn.prepare_cached("SELECT owner_account_id FROM artifacts WHERE id = ?")?;
        let mut rows = writes_stmt.query([session_id])?;
        while let Some(row) = rows.next()? {
            let Some(id) = optional_text_from_ref(row.get_ref(0)?).filter(|s| !s.is_empty()) else {
                continue;
            };
            if !seen_artifacts.insert(id.clone()) {
                continue;
            }
            let mut owner_rows = owner_stmt.query([id.as_str()])?;
            if let Some(owner_row) = owner_rows.next()? {
                let owner = optional_text_from_ref(owner_row.get_ref(0)?);
                if !artifact_visible(owner.as_deref(), account_id) {
                    continue;
                }
            }
            let action = optional_text_from_ref(row.get_ref(2)?);
            if action.as_deref() != Some("delete") {
                let title = optional_text_from_ref(row.get_ref(1)?).unwrap_or_default();
                artifacts.push(NativeOutputArtifact { id, title });
            }
        }
    }

    // 2) GitHub references (skipped when cache hits on updated_at)
    let references = if cached_updated_at == Some(header.updated_at) {
        None
    } else {
        let mut refs = Vec::new();
        let mut seen_refs: HashSet<String> = HashSet::new();
        let mut stmt = conn.prepare_cached(SQL_LINKING_REPLIES)?;
        let mut rows = stmt.query([session_id])?;
        while let Some(row) = rows.next()? {
            let markdown = match row.get_ref(1)? {
                ValueRef::Null => optional_text_from_ref(row.get_ref(0)?),
                ValueRef::Text(b) => {
                    let s = String::from_utf8_lossy(b);
                    extract_markdown_from_ktgz(&s, Some("github.com/"))
                }
                _ => None,
            };
            let Some(markdown) = markdown else {
                continue;
            };
            let links = github_links(&markdown);
            for link in links.into_iter().rev() {
                if seen_refs.insert(link.clone()) {
                    refs.push(link);
                    if refs.len() >= OUTPUT_REFERENCES_LIMIT {
                        break;
                    }
                }
            }
            if refs.len() >= OUTPUT_REFERENCES_LIMIT {
                break;
            }
        }
        Some(refs)
    };

    // 3) Latest non-blank reply (up to OUTPUT_REPLY_MAX_UNITS UTF-16 units)
    let mut reply: Option<String> = None;
    {
        let mut stmt = conn.prepare_cached(SQL_LAST_REPLY)?;
        let mut rows = stmt.query(rusqlite::params![OUTPUT_REPLY_MAX_UNITS as i64, session_id])?;
        while let Some(row) = rows.next()? {
            match row.get_ref(1)? {
                ValueRef::Null => {
                    reply = optional_text_from_ref(row.get_ref(0)?);
                    break;
                }
                ValueRef::Text(b) => {
                    let s = String::from_utf8_lossy(b);
                    if let Some(markdown) = extract_markdown_from_ktgz(&s, None)
                        && !trim_js(&markdown).is_empty()
                    {
                        reply = Some(slice_utf16(&markdown, OUTPUT_REPLY_MAX_UNITS).to_owned());
                        break;
                    }
                }
                _ => {}
            }
        }
    }

    // 4) Last turn durationMs
    let turn_ms = {
        let mut stmt = conn.prepare_cached(SQL_LAST_TURN_MS)?;
        let mut rows = stmt.query([session_id])?;
        if let Some(row) = rows.next()? {
            match row.get_ref(0)? {
                ValueRef::Integer(v) => Some(v as f64),
                ValueRef::Real(v) if v.is_finite() => Some(v),
                _ => None,
            }
        } else {
            None
        }
    };

    // 5) Latest plan entry (raw JSON decoded in Rust for TS validation)
    let mut warnings = Vec::new();
    let (plan_pos, plan_json) = {
        let mut stmt = conn.prepare_cached(SQL_LATEST_PLAN)?;
        let mut rows = stmt.query([session_id])?;
        if let Some(row) = rows.next()? {
            let pos: i64 = row.get(0)?;
            let raw = row.get_ref(1)?.as_str()?;
            match decode_and_resolve_entry(conn, session_id, raw, false, &mut warnings)? {
                Some(json) => (Some(pos), Some(json)),
                None => (Some(pos), None),
            }
        } else {
            (None, None)
        }
    };

    Ok(Some(NativeThreadOutputs {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        updated_at: header.updated_at,
        artifacts,
        references,
        reply,
        turn_ms,
        plan_pos,
        plan_json,
        warnings,
    }))
}

/// Checks if `session_json` definitely carries a positive reported cost (so `turn_end` aggregation
/// can be skipped). Zero costs still run `turn_end` aggregation so TS can apply OpenCode's
/// zero-placeholder policy accurately for any agent harness.
fn has_definitely_reported_positive_cost(session_json: &str) -> bool {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(session_json) else {
        return false;
    };
    let Some(Value::Object(cost)) = root
        .get("usage")
        .and_then(Value::as_object)
        .and_then(|u| u.get("cost"))
    else {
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

/// Batch reads session usage metadata and aggregates `turn_end.usage.costUsd` directly in Rust.
pub fn thread_usages(
    conn: &Connection,
    session_ids: &[String],
) -> Result<Vec<NativeThreadUsageRow>> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut head_stmt =
        conn.prepare_cached("SELECT agent_id, session_json FROM threads WHERE session_id = ?")?;
    let mut cost_stmt = conn.prepare_cached(SQL_TURN_USAGE_COSTS)?;
    let mut seen: HashSet<&str> = HashSet::with_capacity(session_ids.len());
    let mut out = Vec::with_capacity(session_ids.len());

    for session_id in session_ids {
        if !seen.insert(session_id.as_str()) {
            continue;
        }
        let mut head_rows = head_stmt.query([session_id.as_str()])?;
        let Some(head_row) = head_rows.next()? else {
            out.push(NativeThreadUsageRow {
                session_id: session_id.clone(),
                found: false,
                agent_id: None,
                session_json: None,
                estimated_cost_usd: None,
                estimated_partial: false,
            });
            continue;
        };
        let agent_id: String = head_row.get(0)?;
        let session_json: String = head_row.get(1)?;
        drop(head_rows);

        let (estimated_cost_usd, estimated_partial) =
            if has_definitely_reported_positive_cost(&session_json) {
                (None, false)
            } else {
                let mut total_usd = 0.0_f64;
                let mut priced_turns = 0usize;
                let mut has_unpriced = false;
                let mut cost_rows = cost_stmt.query([session_id.as_str()])?;
                while let Some(row) = cost_rows.next()? {
                    let cost_val = match row.get_ref(0)? {
                        ValueRef::Real(v) => Some(v),
                        ValueRef::Integer(v) => Some(v as f64),
                        ValueRef::Null => {
                            has_unpriced = true;
                            continue;
                        }
                        _ => continue,
                    };
                    if let Some(cost_usd) = cost_val
                        && cost_usd.is_finite()
                        && cost_usd >= 0.0
                    {
                        total_usd += cost_usd;
                        priced_turns += 1;
                        if matches!(row.get_ref(1)?, ValueRef::Integer(1)) {
                            has_unpriced = true;
                        }
                    }
                }
                if priced_turns == 0 {
                    (None, false)
                } else {
                    (Some(total_usd), has_unpriced)
                }
            };

        out.push(NativeThreadUsageRow {
            session_id: session_id.clone(),
            found: true,
            agent_id: Some(agent_id),
            session_json: Some(session_json),
            estimated_cost_usd,
            estimated_partial,
        });
    }
    Ok(out)
}

/// Reads the user-message outline for a session in one call, stripping legacy `<kettu-bot-context>`
/// preambles in Rust before slicing to `max_chars` UTF-16 units.
pub fn thread_outline(
    conn: &Connection,
    session_id: &str,
    max_chars: u32,
) -> Result<Option<NativeThreadOutline>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let mut stmt = conn.prepare_cached(SQL_USER_MESSAGES)?;
    let mut rows = stmt.query(rusqlite::params![max_chars as i64, session_id])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let entry_id: String = row.get(1)?;
        let raw_title = optional_text_from_ref(row.get_ref(2)?);
        let at = match row.get_ref(3)? {
            ValueRef::Integer(v) => Some(v as f64),
            ValueRef::Real(v) if v.is_finite() => Some(v),
            _ => None,
        };
        let raw_text = optional_text_from_ref(row.get_ref(4)?);
        let text = match raw_text {
            Some(ref s) => {
                let stripped = strip_legacy_bot_context(s);
                slice_utf16(stripped, max_chars as usize).to_owned()
            }
            None => String::new(),
        };
        let final_text = if text.is_empty() {
            optional_text_from_ref(row.get_ref(5)?).unwrap_or_default()
        } else {
            text
        };
        entries.push(NativeOutlineItem {
            pos,
            entry_id,
            text: final_text,
            raw_title,
            at,
        });
    }
    Ok(Some(NativeThreadOutline {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        entries,
    }))
}

fn is_valid_agent_shape(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("kind").and_then(Value::as_str) == Some("agent")
        && obj.get("id").and_then(Value::as_str).is_some()
        && obj.get("markdown").and_then(Value::as_str).is_some()
        && obj.get("attachments").and_then(Value::as_array).is_some()
        && obj.get("streaming").and_then(Value::as_bool).is_some()
}

fn is_valid_user_shape(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("kind").and_then(Value::as_str) == Some("user")
        && obj.get("id").and_then(Value::as_str).is_some()
        && obj.get("content").and_then(Value::as_array).is_some()
        && obj.get("steered").is_none_or(Value::is_boolean)
}

/// Scans backwards from the latest entry to collect the latest turn's non-blank agent replies,
/// skipping intermediate tools/thoughts without copying entries across N-API.
pub fn thread_latest_turn_reply(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<NativeLatestTurnReply>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let mut stmt = conn.prepare_cached(
        "SELECT pos, kind, json FROM kettu_thread_entries WHERE session_id = ? ORDER BY pos DESC",
    )?;
    let mut rows = stmt.query([session_id])?;
    let mut parts: Vec<String> = Vec::new();
    let mut failed_positions: Vec<i64> = Vec::new();
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let kind = row.get_ref(1)?.as_str()?;
        if kind == "agent" {
            let raw = row.get_ref(2)?.as_str()?;
            let Some(decoded) = decode_entry_raw(raw) else {
                failed_positions.push(pos);
                continue;
            };
            let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&decoded) else {
                failed_positions.push(pos);
                continue;
            };
            if !is_valid_agent_shape(&obj) {
                failed_positions.push(pos);
                continue;
            }
            if let Some(markdown) = obj.get("markdown").and_then(Value::as_str)
                && !trim_js(markdown).is_empty()
            {
                parts.push(markdown.to_owned());
            }
            continue;
        }
        if !parts.is_empty() {
            if kind == "thought" {
                continue;
            }
            break;
        }
        if kind == "user" {
            let raw = row.get_ref(2)?.as_str()?;
            let Some(decoded) = decode_entry_raw(raw) else {
                failed_positions.push(pos);
                continue;
            };
            let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&decoded) else {
                failed_positions.push(pos);
                continue;
            };
            if !is_valid_user_shape(&obj) {
                failed_positions.push(pos);
                continue;
            }
            if obj.get("steered") != Some(&Value::Bool(true)) {
                return Ok(Some(NativeLatestTurnReply {
                    agent_id: header.agent_id,
                    acp_session_id: header.acp_session_id,
                    session_json: header.session_json,
                    reply: None,
                    failed_positions,
                }));
            }
        }
    }
    parts.reverse();
    let reply = if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    };
    Ok(Some(NativeLatestTurnReply {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        reply,
        failed_positions,
    }))
}

/// Reads the first conversation turn and up to `max_recent_turns` most recent turns' `user`/`agent`
/// entries, decoding KTGZ and resolving blobs directly in Rust.
pub fn thread_title_entries(
    conn: &Connection,
    session_id: &str,
    max_recent_turns: u32,
) -> Result<Option<NativeThreadEntriesRead>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let mut turns = BTreeSet::new();
    {
        let mut first_stmt = conn.prepare_cached(
            "SELECT turn FROM entries WHERE session_id = ? AND kind IN ('user', 'agent') \
             ORDER BY pos ASC LIMIT 1",
        )?;
        let mut rows = first_stmt.query([session_id])?;
        if let Some(row) = rows.next()?
            && let Some(turn) = row.get::<_, Option<i64>>(0)?
        {
            turns.insert(turn);
        }
    }
    {
        let mut recent_stmt = conn.prepare_cached(
            "SELECT DISTINCT turn FROM entries WHERE session_id = ? AND kind IN ('user', 'agent') \
             ORDER BY pos DESC LIMIT ?",
        )?;
        let mut rows = recent_stmt.query(rusqlite::params![session_id, max_recent_turns as i64])?;
        while let Some(row) = rows.next()? {
            if let Some(turn) = row.get::<_, Option<i64>>(0)? {
                turns.insert(turn);
            }
        }
    }
    let mut entries = Vec::new();
    let mut failed_positions = Vec::new();
    let mut warnings = Vec::new();
    if !turns.is_empty() {
        let mut turn_stmt = conn.prepare_cached(
            "SELECT pos, json FROM kettu_thread_entries \
             WHERE session_id = ? AND turn = ? AND kind IN ('user', 'agent') \
             ORDER BY pos ASC",
        )?;
        for turn in turns {
            let mut rows = turn_stmt.query(rusqlite::params![session_id, turn])?;
            while let Some(row) = rows.next()? {
                let pos: i64 = row.get(0)?;
                let raw = row.get_ref(1)?.as_str()?;
                match decode_and_resolve_entry(conn, session_id, raw, false, &mut warnings)? {
                    Some(json) => entries.push(NativeRawEntryRow { pos, json }),
                    None => failed_positions.push(pos),
                }
            }
        }
    }
    Ok(Some(NativeThreadEntriesRead {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        entries,
        failed_positions,
        warnings,
    }))
}

/// Reads all entries of a single `kind` newest-first through `entries_by_kind`, decoding KTGZ
/// and resolving blobs in Rust.
pub fn thread_read_by_kind(
    conn: &Connection,
    session_id: &str,
    kind: &str,
) -> Result<Option<NativeThreadEntriesRead>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    let mut failed_positions = Vec::new();
    let mut warnings = Vec::new();
    let mut stmt = conn.prepare_cached(SQL_OF_KIND)?;
    let mut rows = stmt.query(rusqlite::params![session_id, kind])?;
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let raw = row.get_ref(1)?.as_str()?;
        match decode_and_resolve_entry(conn, session_id, raw, false, &mut warnings)? {
            Some(json) => entries.push(NativeRawEntryRow { pos, json }),
            None => failed_positions.push(pos),
        }
    }
    Ok(Some(NativeThreadEntriesRead {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        entries,
        failed_positions,
        warnings,
    }))
}

/// Resolves turn boundaries via `entries_by_kind` in Rust and reads only the requested turns.
pub fn thread_history(
    conn: &Connection,
    session_id: &str,
    before: Option<i64>,
    limit: i64,
    cut_at: Option<&str>,
) -> Result<Option<NativeThreadHistory>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let end: i64 = if let Some(cut_id) = cut_at {
        let mut stmt =
            conn.prepare_cached("SELECT pos FROM entries WHERE session_id = ? AND entry_id = ?")?;
        let mut rows = stmt.query(rusqlite::params![session_id, cut_id])?;
        match rows.next()? {
            Some(row) => row.get(0)?,
            None => i64::MAX,
        }
    } else {
        i64::MAX
    };

    let mut starts: Vec<i64> = Vec::new();
    let mut takeovers: Vec<(i64, String)> = Vec::new();
    let mut failed_positions: Vec<i64> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(SQL_TURN_STARTS)?;
        let mut rows = stmt.query(rusqlite::params![session_id, session_id])?;
        while let Some(row) = rows.next()? {
            let pos: i64 = row.get(0)?;
            if pos >= end {
                break;
            }
            let raw = row.get_ref(1)?.as_str()?;
            let Some(decoded) = decode_entry_raw(raw) else {
                failed_positions.push(pos);
                continue;
            };
            let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&decoded) else {
                failed_positions.push(pos);
                continue;
            };
            match obj.get("kind").and_then(Value::as_str) {
                Some("takeover") => {
                    if let Some(agent_id) = obj.get("agentId").and_then(Value::as_str) {
                        takeovers.push((pos, agent_id.to_owned()));
                    } else {
                        failed_positions.push(pos);
                    }
                }
                Some("user") => {
                    if !is_valid_user_shape(&obj) {
                        failed_positions.push(pos);
                    } else if obj.get("steered") != Some(&Value::Bool(true)) {
                        starts.push(pos);
                    }
                }
                _ => failed_positions.push(pos),
            }
        }
    }

    let total = starts.len() as i64;
    let last = match before {
        None => total,
        Some(b) => total.min(b.saturating_sub(1)),
    };
    let first = 0_i64.max(last.saturating_sub(limit));
    if first >= last {
        return Ok(Some(NativeThreadHistory {
            agent_id: header.agent_id,
            acp_session_id: header.acp_session_id,
            session_json: header.session_json,
            total,
            first: first + 1,
            takeover_agent_id: None,
            entries: Vec::new(),
            failed_positions,
            warnings: Vec::new(),
        }));
    }

    let from = starts[first as usize];
    let to = if last < total {
        starts[last as usize]
    } else {
        end
    };
    let mut takeover_agent_id: Option<String> = None;
    for (pos, agent_id) in takeovers {
        if pos < from {
            takeover_agent_id = Some(agent_id);
        }
    }

    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT pos, json FROM kettu_thread_entries WHERE session_id = ? AND pos >= ? AND pos < ? ORDER BY pos",
        )?;
        let mut rows = stmt.query(rusqlite::params![session_id, from, to])?;
        while let Some(row) = rows.next()? {
            let pos: i64 = row.get(0)?;
            let raw = row.get_ref(1)?.as_str()?;
            match decode_and_resolve_entry(conn, session_id, raw, false, &mut warnings)? {
                Some(json) => entries.push(NativeRawEntryRow { pos, json }),
                None => failed_positions.push(pos),
            }
        }
    }

    Ok(Some(NativeThreadHistory {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        total,
        first: first + 1,
        takeover_agent_id,
        entries,
        failed_positions,
        warnings,
    }))
}

fn read_range_decoded(
    conn: &Connection,
    session_id: &str,
    from: i64,
    before: i64,
    inline_images: bool,
    warnings: &mut Vec<String>,
) -> Result<(Vec<NativeRawEntryRow>, Option<i64>)> {
    let mut entries = Vec::new();
    let mut stmt = conn.prepare_cached(
        "SELECT pos, json FROM kettu_thread_entries WHERE session_id = ? AND pos >= ? AND pos < ? ORDER BY pos",
    )?;
    let mut rows = stmt.query(rusqlite::params![session_id, from, before])?;
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let raw = row.get_ref(1)?.as_str()?;
        let Some(json) = decode_and_resolve_entry(conn, session_id, raw, inline_images, warnings)?
        else {
            return Ok((Vec::new(), Some(pos)));
        };
        entries.push(NativeRawEntryRow { pos, json });
    }
    Ok((entries, None))
}

fn read_page_range(
    conn: &Connection,
    header: ThreadHeader,
    session_id: &str,
    from: i64,
    before: i64,
    inline_images: bool,
) -> Result<NativeThreadPageRead> {
    let mut warnings = Vec::new();
    let (entries, failed_pos) =
        read_range_decoded(conn, session_id, from, before, inline_images, &mut warnings)?;
    if failed_pos.is_some() {
        return Ok(NativeThreadPageRead {
            agent_id: header.agent_id,
            acp_session_id: header.acp_session_id,
            session_json: header.session_json,
            from,
            older: None,
            entries: Vec::new(),
            plan_pos: None,
            plan_json: None,
            failed_pos,
            warnings,
        });
    }
    let older = {
        let mut stmt = conn.prepare_cached(
            "SELECT pos FROM entries WHERE session_id = ? AND pos < ? ORDER BY pos DESC LIMIT 1",
        )?;
        let mut rows = stmt.query(rusqlite::params![session_id, from])?;
        if rows.next()?.is_some() {
            Some(from)
        } else {
            None
        }
    };
    let (plan_pos, plan_json) = {
        let mut stmt = conn.prepare_cached(SQL_LATEST_PLAN)?;
        let mut rows = stmt.query([session_id])?;
        if let Some(row) = rows.next()? {
            let pos: i64 = row.get(0)?;
            if pos < from {
                let raw = row.get_ref(1)?.as_str()?;
                let json =
                    decode_and_resolve_entry(conn, session_id, raw, inline_images, &mut warnings)?;
                (Some(pos), json)
            } else {
                (None, None)
            }
        } else {
            (None, None)
        }
    };

    Ok(NativeThreadPageRead {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        from,
        older,
        entries,
        plan_pos,
        plan_json,
        failed_pos: None,
        warnings,
    })
}

fn query_turn_from(conn: &Connection, session_id: &str, pos: i64) -> Result<Option<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT turn FROM entries WHERE session_id = ? AND pos >= ? ORDER BY pos LIMIT 1",
    )?;
    let mut rows = stmt.query(rusqlite::params![session_id, pos])?;
    match rows.next()? {
        Some(row) => row.get(0),
        None => Ok(None),
    }
}

fn query_page_floor(
    conn: &Connection,
    session_id: &str,
    bound: i64,
    offset: i64,
) -> Result<Option<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT pos FROM entries WHERE session_id = ? AND pos < ? ORDER BY pos DESC LIMIT 1 OFFSET ?",
    )?;
    let mut rows = stmt.query(rusqlite::params![session_id, bound, offset])?;
    match rows.next()? {
        Some(row) => row.get(0),
        None => Ok(None),
    }
}

/// Reads a single thread page (bounds + decoded entries + older cursor + prior plan) in one call.
#[allow(clippy::too_many_arguments)]
pub fn thread_read_page(
    conn: &Connection,
    session_id: &str,
    before: Option<i64>,
    reach: Option<i64>,
    page_entries: u32,
    page_limit: u32,
    inline_images: bool,
) -> Result<Option<NativeThreadPageRead>> {
    let bound = before.unwrap_or(i64::MAX);
    let floor_offset = (page_limit as i64).saturating_sub(1).max(0);
    if let Some(reach_pos) = reach
        && reach_pos < bound
    {
        let Some(header) = read_thread_header(conn, session_id)? else {
            return Ok(None);
        };
        let mut from = match query_turn_from(conn, session_id, reach_pos)? {
            Some(turn) => turn.min(reach_pos),
            None => reach_pos,
        };
        if let Some(floor) = query_page_floor(conn, session_id, bound, floor_offset)?
            && floor > from
        {
            from = floor;
        }
        return Ok(Some(read_page_range(
            conn,
            header,
            session_id,
            from,
            bound,
            inline_images,
        )?));
    }

    let bounds: (Option<i64>, Option<i64>) = {
        let mut stmt = conn.prepare_cached(
            "SELECT MIN(turn), MAX(pos) FROM ( \
               SELECT turn, pos FROM entries WHERE session_id = ? AND pos < ? ORDER BY pos DESC LIMIT ? \
             )",
        )?;
        stmt.query_row(rusqlite::params![session_id, bound, page_entries], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
    };
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let (Some(mut from), Some(last)) = bounds else {
        let end = before.unwrap_or(header.next_pos);
        return Ok(Some(NativeThreadPageRead {
            agent_id: header.agent_id,
            acp_session_id: header.acp_session_id,
            session_json: header.session_json,
            from: end,
            older: None,
            entries: Vec::new(),
            plan_pos: None,
            plan_json: None,
            failed_pos: None,
            warnings: Vec::new(),
        }));
    };
    // Even with gaps, the position span bounds the row count. Avoid walking
    // hundreds of older rows when the aligned turn already fits on the page.
    if last.saturating_sub(from) > floor_offset
        && let Some(floor) = query_page_floor(conn, session_id, bound, floor_offset)?
        && floor > from
    {
        from = floor;
    }
    Ok(Some(read_page_range(
        conn,
        header,
        session_id,
        from,
        bound,
        inline_images,
    )?))
}

/// Reads a bounded page window around `from` / `entry_id` below `before` in one call.
#[allow(clippy::too_many_arguments)]
pub fn thread_read_page_window(
    conn: &Connection,
    session_id: &str,
    before: i64,
    from_opt: Option<i64>,
    entry_id_opt: Option<&str>,
    align_turn: bool,
    page_entries: u32,
    page_limit: u32,
    inline_images: bool,
) -> Result<Option<NativeThreadPageWindowRead>> {
    let empty_window = |conn: &Connection,
                        cursor: i64|
     -> Result<Option<NativeThreadPageWindowRead>> {
        let Some(header) = read_thread_header(conn, session_id)? else {
            return Ok(None);
        };
        let older = {
            let mut stmt = conn.prepare_cached(
                "SELECT pos FROM entries WHERE session_id = ? AND pos < ? ORDER BY pos DESC LIMIT 1",
            )?;
            let mut rows = stmt.query(rusqlite::params![session_id, cursor])?;
            if rows.next()?.is_some() {
                Some(cursor)
            } else {
                None
            }
        };
        Ok(Some(NativeThreadPageWindowRead {
            agent_id: header.agent_id,
            acp_session_id: header.acp_session_id,
            session_json: header.session_json,
            from: cursor,
            older,
            newer: None,
            entries: Vec::new(),
            plan_pos: None,
            plan_json: None,
            failed_pos: None,
            warnings: Vec::new(),
        }))
    };

    let target_pos = if let Some(pos) = from_opt {
        pos
    } else if let Some(entry_id) = entry_id_opt {
        let mut stmt =
            conn.prepare_cached("SELECT pos FROM entries WHERE session_id = ? AND entry_id = ?")?;
        let mut rows = stmt.query(rusqlite::params![session_id, entry_id])?;
        let Some(row) = rows.next()? else {
            return empty_window(conn, before);
        };
        row.get(0)?
    } else {
        return empty_window(conn, before);
    };

    if target_pos >= before {
        return empty_window(conn, before);
    }

    let page_entries_usize = (page_entries as usize).max(1);
    let page_limit_usize = (page_limit as usize).max(1);
    let mut start = target_pos;
    if align_turn {
        if let Some(turn) = query_turn_from(conn, session_id, target_pos)? {
            start = turn.min(target_pos);
        }
        let max_before_target = (page_limit as i64 - page_entries as i64).max(1);
        if let Some(floor) = query_page_floor(conn, session_id, target_pos, max_before_target - 1)?
            && floor > start
        {
            start = floor;
        }
    }

    let meta: Vec<(i64, i64)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT pos, turn FROM entries \
             WHERE session_id = ? AND pos >= ? AND pos < ? \
             ORDER BY pos ASC LIMIT ?",
        )?;
        let mut rows = stmt.query(rusqlite::params![
            session_id,
            start,
            before,
            (page_limit_usize + 1) as i64
        ])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push((row.get(0)?, row.get(1)?));
        }
        out
    };
    if meta.is_empty() {
        return empty_window(conn, start);
    }

    let has_more_after_cap = meta.len() > page_limit_usize;
    let capped = if has_more_after_cap {
        &meta[..page_limit_usize]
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
        .min(page_entries_usize.max(target_idx + page_entries_usize));
    let last_turn = capped[end_idx - 1].1;
    while end_idx < capped.len() && capped[end_idx].1 == last_turn {
        end_idx += 1;
    }
    if !has_more_after_cap && capped.len() - end_idx <= page_entries_usize {
        end_idx = capped.len();
    }

    let (end_bound, newer) = if end_idx < capped.len() {
        let next_pos = capped[end_idx].0;
        (next_pos, Some(next_pos))
    } else if has_more_after_cap {
        let next_pos = meta[page_limit_usize].0;
        (next_pos, Some(next_pos))
    } else {
        (before, None)
    };

    let actual_from = capped[0].0;
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let page = read_page_range(
        conn,
        header,
        session_id,
        actual_from,
        end_bound,
        inline_images,
    )?;
    Ok(Some(NativeThreadPageWindowRead {
        agent_id: page.agent_id,
        acp_session_id: page.acp_session_id,
        session_json: page.session_json,
        from: page.from,
        older: page.older,
        newer,
        entries: page.entries,
        plan_pos: page.plan_pos,
        plan_json: page.plan_json,
        failed_pos: page.failed_pos,
        warnings: page.warnings,
    }))
}

/// Reads everything from `from` to the end of the thread in one call.
pub fn thread_read_tail(
    conn: &Connection,
    session_id: &str,
    from: i64,
    inline_images: bool,
) -> Result<Option<NativeThreadPageRead>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    Ok(Some(read_page_range(
        conn,
        header,
        session_id,
        from,
        i64::MAX,
        inline_images,
    )?))
}

/// Reads the full thread (entries + set-aside, refs mode) in one call.
pub fn thread_read_load(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<NativeThreadLoadRead>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let mut warnings = Vec::new();
    let (entries, failed_pos) =
        read_range_decoded(conn, session_id, 0, i64::MAX, false, &mut warnings)?;
    if failed_pos.is_some() {
        return Ok(Some(NativeThreadLoadRead {
            agent_id: header.agent_id,
            acp_session_id: header.acp_session_id,
            session_json: header.session_json,
            entries: Vec::new(),
            set_aside: Vec::new(),
            failed_pos,
            failed_set_aside_positions: Vec::new(),
            warnings,
        }));
    }
    let mut failed_set_aside_positions = Vec::new();
    let set_aside = read_set_aside_rows(
        conn,
        session_id,
        &mut warnings,
        &mut failed_set_aside_positions,
    )?;
    Ok(Some(NativeThreadLoadRead {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        entries,
        set_aside,
        failed_pos: None,
        failed_set_aside_positions,
        warnings,
    }))
}

/// Reads one entry by id (with KTGZ decoding and blob resolution) in one call.
pub fn thread_read_entry(
    conn: &Connection,
    session_id: &str,
    entry_id: &str,
    inline_images: bool,
) -> Result<Option<NativeThreadEntryRead>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let mut stmt = conn.prepare_cached(
        "SELECT pos, json FROM kettu_thread_entries WHERE session_id = ? AND entry_id = ?",
    )?;
    let mut rows = stmt.query(rusqlite::params![session_id, entry_id])?;
    let Some(row) = rows.next()? else {
        return Ok(Some(NativeThreadEntryRead {
            agent_id: header.agent_id,
            acp_session_id: header.acp_session_id,
            session_json: header.session_json,
            pos: None,
            json: None,
            failed_pos: None,
            warnings: Vec::new(),
        }));
    };
    let pos: i64 = row.get(0)?;
    let raw = row.get_ref(1)?.as_str()?;
    let mut warnings = Vec::new();
    let decoded = decode_and_resolve_entry(conn, session_id, raw, inline_images, &mut warnings)?;
    let (json, failed_pos) = match decoded {
        Some(text) => (Some(text), None),
        None => (None, Some(pos)),
    };
    Ok(Some(NativeThreadEntryRead {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        pos: Some(pos),
        json,
        failed_pos,
        warnings,
    }))
}

struct ChunkEncoder {
    target_bytes: usize,
    chunks: Vec<Vec<u8>>,
    buf: Vec<u8>,
    chunk_items: usize,
    entry_count: i64,
    total_bytes: i64,
}

impl ChunkEncoder {
    fn new(chunk_target_bytes: u32) -> Self {
        let target_bytes = (chunk_target_bytes as usize).max(1024);
        let mut buf = Vec::with_capacity(target_bytes.min(64 * 1024));
        buf.push(b'[');
        Self {
            target_bytes,
            chunks: Vec::new(),
            buf,
            chunk_items: 0,
            entry_count: 0,
            total_bytes: 0,
        }
    }

    fn flush(&mut self) {
        if self.chunk_items == 0 {
            return;
        }
        self.buf.push(b']');
        let finished = std::mem::replace(
            &mut self.buf,
            Vec::with_capacity(self.target_bytes.min(64 * 1024)),
        );
        self.chunks.push(finished);
        self.buf.push(b'[');
        self.chunk_items = 0;
    }

    fn push_entry(&mut self, pos: i64, entry_json: &str) {
        let pos_str = pos.to_string();
        // `{"pos":<pos>,"entry":<entry_json>}`
        let item_len = 7 + pos_str.len() + 9 + entry_json.len() + 1;
        let sep = usize::from(self.chunk_items > 0);
        if self.chunk_items > 0 && self.buf.len() + sep + item_len + 1 > self.target_bytes {
            self.flush();
        }
        if self.chunk_items > 0 {
            self.buf.push(b',');
        }
        self.buf.extend_from_slice(b"{\"pos\":");
        self.buf.extend_from_slice(pos_str.as_bytes());
        self.buf.extend_from_slice(b",\"entry\":");
        self.buf.extend_from_slice(entry_json.as_bytes());
        self.buf.push(b'}');
        self.chunk_items += 1;
        self.entry_count += 1;
        self.total_bytes += item_len as i64;
    }

    fn finish(mut self) -> (Vec<Vec<u8>>, i64, i64) {
        self.flush();
        (self.chunks, self.entry_count, self.total_bytes)
    }
}

fn read_set_aside_rows(
    conn: &Connection,
    session_id: &str,
    warnings: &mut Vec<String>,
    failed_positions: &mut Vec<i64>,
) -> Result<Vec<NativeRawEntryRow>> {
    let mut out = Vec::new();
    let mut stmt =
        conn.prepare_cached("SELECT pos, json FROM set_aside WHERE session_id = ? ORDER BY pos")?;
    let mut rows = stmt.query([session_id])?;
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let raw = row.get_ref(1)?.as_str()?;
        match decode_and_resolve_entry(conn, session_id, raw, false, warnings)? {
            Some(json) => out.push(NativeRawEntryRow { pos, json }),
            None => failed_positions.push(pos),
        }
    }
    Ok(out)
}

fn compute_window_start(
    conn: &Connection,
    session_id: &str,
    page_limit: i64,
    window_turns: i64,
) -> Result<i64> {
    let mut stmt =
        conn.prepare_cached("SELECT turn FROM entries WHERE session_id = ? ORDER BY pos DESC")?;
    let mut rows = stmt.query([session_id])?;
    let mut count: i64 = 0;
    let mut turns: i64 = 0;
    let mut last: Option<i64> = None;
    let mut start: i64 = i64::MAX;
    while let Some(row) = rows.next()? {
        let turn: i64 = row.get(0)?;
        if last != Some(turn) {
            turns += 1;
            last = Some(turn);
        }
        count += 1;
        start = start.min(turn);
        if count >= page_limit && turns >= window_turns {
            return Ok(start);
        }
    }
    Ok(0)
}

fn encode_thread_chunks(
    conn: &Connection,
    header: ThreadHeader,
    session_id: &str,
    window_from: Option<i64>,
    chunk_target_bytes: u32,
) -> Result<EncodedThreadResult> {
    let mut warnings = Vec::new();
    let mut failed_set_aside_positions = Vec::new();
    let set_aside = read_set_aside_rows(
        conn,
        session_id,
        &mut warnings,
        &mut failed_set_aside_positions,
    )?;
    let mut encoder = ChunkEncoder::new(chunk_target_bytes);
    let mut light: HashSet<i64> = HashSet::new();
    let from = window_from.unwrap_or(0);

    if window_from.is_some() && from > 0 {
        let mut stmt = conn.prepare_cached(
            "SELECT pos, json FROM kettu_thread_entries \
             WHERE session_id = ? AND pos < ? AND kind NOT IN ('agent', 'thought', 'tool') \
             ORDER BY pos",
        )?;
        let mut rows = stmt.query(rusqlite::params![session_id, from])?;
        while let Some(row) = rows.next()? {
            let pos: i64 = row.get(0)?;
            light.insert(pos);
            let raw = row.get_ref(1)?.as_str()?;
            let Some(json) = decode_and_resolve_entry(conn, session_id, raw, false, &mut warnings)?
            else {
                return Ok(EncodedThreadResult {
                    agent_id: header.agent_id,
                    acp_session_id: header.acp_session_id,
                    session_json: header.session_json,
                    entry_chunks: Vec::new(),
                    entry_count: 0,
                    total_bytes: 0,
                    set_aside,
                    window_from,
                    window_left: Vec::new(),
                    failed_pos: Some(pos),
                    failed_set_aside_positions,
                    warnings,
                });
            };
            encoder.push_entry(pos, &json);
        }
    }

    {
        let mut stmt = conn.prepare_cached(
            "SELECT pos, json FROM kettu_thread_entries WHERE session_id = ? AND pos >= ? AND pos < ? ORDER BY pos",
        )?;
        let mut rows = stmt.query(rusqlite::params![session_id, from, i64::MAX])?;
        while let Some(row) = rows.next()? {
            let pos: i64 = row.get(0)?;
            let raw = row.get_ref(1)?.as_str()?;
            let Some(json) = decode_and_resolve_entry(conn, session_id, raw, false, &mut warnings)?
            else {
                return Ok(EncodedThreadResult {
                    agent_id: header.agent_id,
                    acp_session_id: header.acp_session_id,
                    session_json: header.session_json,
                    entry_chunks: Vec::new(),
                    entry_count: 0,
                    total_bytes: 0,
                    set_aside,
                    window_from,
                    window_left: Vec::new(),
                    failed_pos: Some(pos),
                    failed_set_aside_positions,
                    warnings,
                });
            };
            encoder.push_entry(pos, &json);
        }
    }

    let mut window_left: Vec<(String, i64)> = Vec::new();
    if window_from.is_some() && from > 0 {
        let mut stmt = conn.prepare_cached(
            "SELECT entry_id, pos FROM entries INDEXED BY entries_by_id WHERE session_id = ?",
        )?;
        let mut rows = stmt.query([session_id])?;
        while let Some(row) = rows.next()? {
            let pos: i64 = row.get(1)?;
            if pos < from && !light.contains(&pos) {
                let entry_id: String = row.get(0)?;
                window_left.push((entry_id, pos));
            }
        }
        window_left.sort_by_key(|(_, pos)| *pos);
    }

    let (entry_chunks, entry_count, total_bytes) = encoder.finish();
    Ok(EncodedThreadResult {
        agent_id: header.agent_id,
        acp_session_id: header.acp_session_id,
        session_json: header.session_json,
        entry_chunks,
        entry_count,
        total_bytes,
        set_aside,
        window_from,
        window_left,
        failed_pos: None,
        failed_set_aside_positions,
        warnings,
    })
}

/// Encodes an entire thread into UTF-8 JSON array chunks in Rust.
pub fn thread_encode_load(
    conn: &Connection,
    session_id: &str,
    chunk_target_bytes: u32,
) -> Result<Option<EncodedThreadResult>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    Ok(Some(encode_thread_chunks(
        conn,
        header,
        session_id,
        None,
        chunk_target_bytes,
    )?))
}

/// Encodes a windowed thread (recent turns + light entries before them + left id/pos list) in Rust.
pub fn thread_encode_window(
    conn: &Connection,
    session_id: &str,
    linkless: bool,
    links_before: i64,
    page_limit: u32,
    window_turns: u32,
    chunk_target_bytes: u32,
) -> Result<Option<EncodedThreadResult>> {
    let Some(header) = read_thread_header(conn, session_id)? else {
        return Ok(None);
    };
    let from = if linkless || header.updated_at >= links_before {
        compute_window_start(conn, session_id, page_limit as i64, window_turns as i64)?
    } else {
        0
    };
    Ok(Some(encode_thread_chunks(
        conn,
        header,
        session_id,
        Some(from),
        chunk_target_bytes,
    )?))
}

fn build_prefilter_words(words: &[String], ascii_simple_lower: bool) -> Vec<&[u8]> {
    words
        .iter()
        .filter(|w| {
            !w.is_empty()
                && is_json_literal_safe(w)
                && is_fast_foldable(w)
                && (ascii_simple_lower || !w.as_bytes().iter().any(u8::is_ascii_alphabetic))
        })
        .map(String::as_bytes)
        .collect()
}

fn build_hit_words(words: &[String]) -> Vec<String> {
    let mut hit_words: Vec<String> = words
        .iter()
        .filter(|word| !word.is_empty())
        .cloned()
        .collect();
    hit_words.sort_unstable();
    hit_words.dedup();
    hit_words
}

fn match_entry_row(
    pos: i64,
    raw: &str,
    words: &[String],
    hit_words: &[String],
    prefilter: &[&[u8]],
    max_spans: u32,
    ascii_simple_lower: bool,
) -> Option<SearchSessionMatch> {
    let decoded = decode_entry_raw(raw)?;
    // Sound zero-alloc prefilter: only skip when raw JSON has no `\uXXXX` escapes and
    // contains only NFD-invariant / case-inert non-ASCII characters.
    if !prefilter.is_empty()
        && memmem::find(decoded.as_bytes(), b"\\u").is_none()
        && is_fold_inert_for_prefilter(&decoded)
        && prefilter
            .iter()
            .any(|word| !contains_ascii_ci(decoded.as_bytes(), word))
    {
        return None;
    }
    let Value::Object(map) = serde_json::from_str::<Value>(&decoded).ok()? else {
        return None;
    };
    if !is_valid_searchable_entry(&map) {
        return None;
    }
    let indexed = indexed_message_from_value(pos, &map, true)?;
    let folded = fold_bulk(&indexed.text, ascii_simple_lower);
    if !words.iter().all(|word| folded.contains(word.as_str())) {
        return None;
    }
    let occurrences = count_hits(&folded, hit_words, max_spans as usize).max(1) as u32;
    Some(SearchSessionMatch {
        pos: indexed.pos,
        entry_id: indexed.entry_id,
        role: indexed.role,
        occurrences,
    })
}

/// Reads searchable entries in `[from, to)`, decodes KTGZ, validates searchable entry shape,
/// and extracts `NativeIndexedMessage` directly in Rust.
pub fn thread_messages_in(
    conn: &Connection,
    session_id: &str,
    from: i64,
    to: i64,
) -> Result<Vec<NativeIndexedMessage>> {
    let mut stmt = conn.prepare_cached(
        "SELECT pos, json FROM kettu_thread_entries \
         WHERE session_id = ? AND pos >= ? AND pos < ? \
           AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
         ORDER BY pos",
    )?;
    let mut rows = stmt.query(rusqlite::params![session_id, from, to])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let raw = row.get_ref(1)?.as_str()?;
        let Some(decoded) = decode_entry_raw(raw) else {
            continue;
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&decoded) else {
            continue;
        };
        if !is_valid_searchable_entry(&map) {
            continue;
        }
        if let Some(indexed) = indexed_message_from_value(pos, &map, true) {
            out.push(indexed);
        }
    }
    Ok(out)
}

/// Reads searchable entries in `[from, to)`, extracts text, folds Unicode, matches every
/// folded word, and counts occurrences directly in Rust.
pub fn thread_messages_in_matching(
    conn: &Connection,
    session_id: &str,
    from: i64,
    to: i64,
    words: &[String],
    max_spans: u32,
    ascii_simple_lower: bool,
) -> Result<Vec<SearchSessionMatch>> {
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let prefilter = build_prefilter_words(words, ascii_simple_lower);
    let hit_words = build_hit_words(words);
    let mut stmt = conn.prepare_cached(
        "SELECT pos, json FROM kettu_thread_entries \
         WHERE session_id = ? AND pos >= ? AND pos < ? \
           AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
         ORDER BY pos",
    )?;
    let mut rows = stmt.query(rusqlite::params![session_id, from, to])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let raw = row.get_ref(1)?.as_str()?;
        if let Some(matched) = match_entry_row(
            pos,
            raw,
            words,
            &hit_words,
            &prefilter,
            max_spans,
            ascii_simple_lower,
        ) {
            out.push(matched);
        }
    }
    Ok(out)
}

/// Direct single-session reverse scan over `threads.db` for sessions excluded from the search
/// index, returning the newest `limit` matches in oldest-first order.
pub fn thread_find_in(
    conn: &Connection,
    session_id: &str,
    words: &[String],
    limit: i32,
    max_spans: u32,
    ascii_simple_lower: bool,
    messages_only: bool,
) -> Result<SearchFindInResult> {
    if words.is_empty() || limit <= 0 {
        return Ok(SearchFindInResult {
            matches: Vec::new(),
            capped: false,
        });
    }
    let effective_limit = limit as usize;
    let prefilter = build_prefilter_words(words, ascii_simple_lower);
    let hit_words = build_hit_words(words);
    let mut stmt = conn.prepare_cached(if messages_only {
        "SELECT pos, json FROM kettu_thread_entries WHERE session_id = ? AND kind IN ('user', 'agent') ORDER BY pos DESC"
    } else {
        "SELECT pos, json FROM kettu_thread_entries \
         WHERE session_id = ? \
           AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
         ORDER BY pos DESC"
    })?;
    let mut rows = stmt.query([session_id])?;
    let mut matches = Vec::with_capacity(effective_limit.min(64));
    let mut capped = false;
    while let Some(row) = rows.next()? {
        let pos: i64 = row.get(0)?;
        let raw = row.get_ref(1)?.as_str()?;
        if let Some(matched) = match_entry_row(
            pos,
            raw,
            words,
            &hit_words,
            &prefilter,
            max_spans,
            ascii_simple_lower,
        ) {
            if matches.len() >= effective_limit {
                capped = true;
                break;
            }
            matches.push(matched);
        }
    }
    matches.reverse();
    Ok(SearchFindInResult { matches, capped })
}

pub fn thread_marks(conn: &Connection) -> Result<Vec<NativeThreadMark>> {
    let mut stmt = conn.prepare_cached("SELECT session_id, updated_at FROM threads")?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(NativeThreadMark {
            session_id: row.get(0)?,
            updated_at: row.get(1)?,
        });
    }
    Ok(out)
}

pub fn thread_state(conn: &Connection, session_id: &str) -> Result<Option<NativeThreadState>> {
    let mut stmt =
        conn.prepare_cached("SELECT next_pos, updated_at FROM threads WHERE session_id = ?")?;
    let mut rows = stmt.query([session_id])?;
    match rows.next()? {
        Some(row) => Ok(Some(NativeThreadState {
            next_pos: row.get(0)?,
            updated_at: row.get(1)?,
        })),
        None => Ok(None),
    }
}

pub fn thread_count(conn: &Connection) -> Result<i64> {
    let mut stmt = conn.prepare_cached("SELECT count(*) FROM threads")?;
    stmt.query_row([], |row| row.get(0))
}

pub fn thread_remove(conn: &Connection, session_ids: &[String]) -> Result<()> {
    conn.execute_batch("BEGIN")?;
    let res = (|| -> Result<()> {
        let mut del_thread = conn.prepare_cached("DELETE FROM threads WHERE session_id = ?")?;
        let mut del_origins = conn.prepare_cached("DELETE FROM origins WHERE session_id = ?")?;
        for session_id in session_ids {
            del_thread.execute([session_id.as_str()])?;
            del_origins.execute([session_id.as_str()])?;
        }
        Ok(())
    })();
    match res {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(err) => {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            return Err(err);
        }
    }
    // Limit incremental vacuum pages so bulk deletes do not block the writer worker.
    let mut vacuum = conn.prepare_cached("PRAGMA incremental_vacuum(200)")?;
    let mut rows = vacuum.raw_query();
    while rows.next()?.is_some() {}
    Ok(())
}

pub fn thread_set_outline_titles(
    conn: &Connection,
    session_id: &str,
    titles: &[NativeOutlineTitleInput],
) -> Result<bool> {
    conn.execute_batch("BEGIN")?;
    let res = (|| -> Result<bool> {
        let exists = {
            let mut stmt =
                conn.prepare_cached("SELECT 1 FROM threads WHERE session_id = ? LIMIT 1")?;
            let mut rows = stmt.query([session_id])?;
            rows.next()?.is_some()
        };
        if !exists {
            return Ok(false);
        }
        let mut put = conn.prepare_cached(
            "INSERT INTO outline_titles (session_id, pos, title) VALUES (?, ?, ?) \
             ON CONFLICT (session_id, pos) DO UPDATE SET title = excluded.title",
        )?;
        for item in titles {
            put.execute(rusqlite::params![session_id, item.pos, item.title.as_str()])?;
        }
        Ok(true)
    })();
    match res {
        Ok(updated) => {
            conn.execute_batch("COMMIT")?;
            Ok(updated)
        }
        Err(err) => {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            Err(err)
        }
    }
}

pub fn thread_next_session_ids(
    conn: &Connection,
    after_session_id: Option<&str>,
    limit: i64,
) -> Result<Vec<String>> {
    let count = limit.max(1);
    let mut out = Vec::new();
    match after_session_id {
        None => {
            let mut stmt = conn
                .prepare_cached("SELECT session_id FROM threads ORDER BY session_id ASC LIMIT ?")?;
            let mut rows = stmt.query([count])?;
            while let Some(row) = rows.next()? {
                out.push(row.get(0)?);
            }
        }
        Some(cursor) => {
            let mut stmt = conn.prepare_cached(
                "SELECT session_id FROM threads WHERE session_id > ? ORDER BY session_id ASC LIMIT ?",
            )?;
            let mut rows = stmt.query(rusqlite::params![cursor, count])?;
            while let Some(row) = rows.next()? {
                out.push(row.get(0)?);
            }
        }
    }
    Ok(out)
}

/// Scans up to `limit` legacy uncompressed rows of one compressible `kind` after `after_pos`,
/// backfilling `KTGZ:` compression directly on the existing SQLite connection (caller owns the
/// transaction so maintenance_state updates remain atomic).
pub fn thread_backfill_ktgz_batch(
    conn: &Connection,
    session_id: &str,
    kind: &str,
    after_pos: i64,
    limit: u32,
    min_chars: u32,
) -> std::result::Result<NativeKtgzBackfillBatch, BackfillError> {
    let batch_limit = limit.max(1);
    let candidates: Vec<(i64, String)> = {
        let mut stmt = conn.prepare_cached(SQL_UNCOMPRESSED_ENTRIES)?;
        let mut rows = stmt.query(rusqlite::params![
            session_id,
            kind,
            after_pos,
            min_chars as i64,
            batch_limit as i64
        ])?;
        let mut list = Vec::new();
        while let Some(row) = rows.next()? {
            let pos: i64 = row.get(0)?;
            if let ValueRef::Text(bytes) = row.get_ref(1)? {
                list.push((pos, String::from_utf8_lossy(bytes).into_owned()));
            }
        }
        list
    };

    let scanned = candidates.len() as i64;
    let mut compressed: i64 = 0;
    let mut stored_bytes_saved: i64 = 0;
    let mut last_pos: Option<i64> = None;

    let mut update_stmt = conn.prepare_cached(
        "UPDATE entries SET json = ? WHERE session_id = ? AND pos = ? AND json = ?",
    )?;

    for (pos, stored_before) in candidates {
        last_pos = Some(pos);
        if stored_before.starts_with(ENTRY_GZIP_PREFIX) {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&stored_before) else {
            continue;
        };
        if !is_compressible_entry(&obj) || has_stored_blob_ref(&obj) {
            continue;
        }
        let before_u16 = utf16_len(&stored_before);
        let Some(stored_after) =
            encode_entry_json(stored_before.clone()).map_err(BackfillError::Encode)?
        else {
            continue;
        };
        // KTGZ payloads are pure ASCII, so `stored_after.len() == utf16_len(&stored_after)`.
        if stored_after == stored_before || stored_after.len() >= before_u16 {
            continue;
        }
        let changed = update_stmt.execute(rusqlite::params![
            stored_after.as_str(),
            session_id,
            pos,
            stored_before.as_str()
        ])?;
        if changed > 0 {
            compressed += 1;
            stored_bytes_saved += (before_u16 - stored_after.len()) as i64;
        }
    }

    Ok(NativeKtgzBackfillBatch {
        scanned,
        compressed,
        last_pos,
        done_kind: scanned < batch_limit as i64,
        stored_bytes_saved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_thread_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE threads (
               session_id TEXT PRIMARY KEY,
               agent_id TEXT NOT NULL,
               acp_session_id TEXT NOT NULL,
               session_json TEXT NOT NULL,
               next_pos INTEGER NOT NULL,
               updated_at INTEGER NOT NULL
             ) STRICT;
             CREATE TABLE entries (
               session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
               pos INTEGER NOT NULL,
               turn INTEGER NOT NULL,
               entry_id TEXT NOT NULL,
               kind TEXT NOT NULL,
               json TEXT NOT NULL,
               PRIMARY KEY (session_id, pos)
             ) STRICT, WITHOUT ROWID;
             CREATE UNIQUE INDEX entries_by_id ON entries (session_id, entry_id);
             CREATE INDEX entries_by_kind ON entries (session_id, kind, pos);
             CREATE TABLE blobs (
               session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
               hash TEXT NOT NULL,
               mime TEXT NOT NULL,
               data BLOB NOT NULL,
               PRIMARY KEY (session_id, hash)
             ) STRICT, WITHOUT ROWID;
             CREATE TABLE outline_titles (
               session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
               pos INTEGER NOT NULL,
               title TEXT NOT NULL,
               PRIMARY KEY (session_id, pos)
             ) STRICT, WITHOUT ROWID;
             CREATE TABLE set_aside (
               session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
               pos INTEGER NOT NULL,
               entry_id TEXT NOT NULL,
               json TEXT NOT NULL,
               PRIMARY KEY (session_id, pos)
             ) STRICT, WITHOUT ROWID;
             CREATE TABLE artifacts (
               id TEXT PRIMARY KEY,
               project TEXT NOT NULL,
               title TEXT NOT NULL,
               head INTEGER NOT NULL,
               session_id TEXT NOT NULL,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL,
               deleted_at INTEGER,
               seen INTEGER,
               owner_account_id TEXT
             ) STRICT;",
        )
        .unwrap();
        db.execute_batch(
            "ALTER TABLE entries ADD COLUMN json_zstd BLOB;
            CREATE TABLE blob_refs(session_id TEXT, hash TEXT, mime TEXT, size INTEGER);",
        )
        .unwrap();
        crate::thread_storage::configure(&db, None).unwrap();
        db
    }

    #[test]
    fn page_limits_count_rows_across_gaps_and_keep_short_turns_intact() {
        let db = make_thread_db();
        db.execute(
            "INSERT INTO threads VALUES ('s1', 'codex', 'acp', '{}', 1, 10)",
            [],
        )
        .unwrap();
        for (pos, turn) in [
            (0, 0),
            (20, 20),
            (22, 20),
            (24, 20),
            (26, 20),
            (27, 20),
            (28, 28),
            (29, 28),
            (30, 28),
        ] {
            db.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json)
                 VALUES ('s1', ?, ?, ?, 'agent', '{}')",
                rusqlite::params![pos, turn, pos.to_string()],
            )
            .unwrap();
        }
        let page = |before, reach| {
            let page = thread_read_page(&db, "s1", before, reach, 2, 4, false)
                .unwrap()
                .unwrap();
            let positions: Vec<_> = page.entries.iter().map(|e| e.pos).collect();
            (page.older, positions)
        };
        assert_eq!(page(None, None), (Some(28), vec![28, 29, 30]));
        assert_eq!(page(Some(28), None), (Some(22), vec![22, 24, 26, 27]));
        assert_eq!(page(Some(28), Some(20)), page(Some(28), None));
        assert_eq!(page(Some(26), None), (Some(20), vec![20, 22, 24]));
        assert_eq!(page(Some(20), None), (None, vec![0]));
        assert_eq!(page(Some(0), None), (None, vec![]));
    }

    #[test]
    fn github_links_matches_explicit_and_schemeless_rules() {
        let text = concat!(
            "Opened https://github.com/KettuAI/Kettu/issues/012, ",
            "and [fix](https://www.github.com/KettuAI/cloud/pull/7/files#diff-1). ",
            "Also github.com/KettuAI/Kettu/stacks/42?tab=1！",
            "Ignore gist.github.com/KettuAI/Kettu/issues/1 ",
            "and src/github.com/KettuAI/Kettu/pull/2 ",
            "and https://github.com/KettuAI/../pull/3."
        );
        assert_eq!(
            github_links(text),
            vec![
                "https://github.com/KettuAI/Kettu/issues/12",
                "https://github.com/KettuAI/cloud/pull/7",
                "https://github.com/KettuAI/Kettu/stacks/42",
            ]
        );
    }

    #[test]
    fn strip_legacy_bot_context_matches_shared_semantics() {
        let multi = "  <kettu-bot-context>\nline1\n</kettu-bot-context>\r\n\n<kettu-bot-context>b</kettu-bot-context>  Hello";
        assert_eq!(strip_legacy_bot_context(multi), "Hello");
        assert_eq!(
            strip_legacy_bot_context("<kettu-bot-context>only</kettu-bot-context>   \n"),
            ""
        );
        assert_eq!(
            strip_legacy_bot_context("Inline <kettu-bot-context>x</kettu-bot-context>"),
            "Inline <kettu-bot-context>x</kettu-bot-context>"
        );
    }

    #[test]
    fn mentions_handles_ktgz_special_chars_and_tool_rules() {
        let db = make_thread_db();
        db.execute(
            "INSERT INTO threads VALUES ('s1', 'claude-code', 'acp', '{}', 4, 10)",
            [],
        )
        .unwrap();
        let win_path = r#"C:\shots\"win".png"#;
        let big_agent = serde_json::json!({
            "kind": "agent",
            "id": "a0",
            "markdown": format!(
                "{}{win_path}",
                "padding line for ktgz compression\n".repeat(200)
            ),
            "attachments": [],
            "streaming": false,
        })
        .to_string();
        let compressed_agent = encode_entry_json(big_agent).unwrap().unwrap();
        assert!(compressed_agent.starts_with(ENTRY_GZIP_PREFIX));

        let big_tool_path = r"C:\repo\ktgz\diff.png";
        let big_tool = serde_json::json!({
            "kind": "tool",
            "id": "t4",
            "toolKind": "edit",
            "locations": [],
            "content": [
                {
                    "type": "markdown",
                    "markdown": "tool output padding\n".repeat(300),
                },
                {
                    "type": "diff",
                    "path": big_tool_path,
                },
            ],
        })
        .to_string();
        let compressed_tool = encode_entry_json(big_tool).unwrap().unwrap();
        assert!(compressed_tool.starts_with(ENTRY_GZIP_PREFIX));

        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 0, 0, 'a0', 'agent', ?)",
            [compressed_agent.as_str()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 1, 0, 't1', 'tool', ?)",
            [r#"{"kind":"tool","id":"t1","toolKind":"read","locations":[{"path":"/tmp/ok.png"}],"content":[]}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 2, 0, 't2', 'tool', ?)",
            [r#"{"kind":"tool","id":"t2","toolKind":"delete","locations":[{"path":"/tmp/del.png"}],"content":[]}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 3, 0, 't3', 'tool', ?)",
            [r#"{"kind":"tool","id":"t3","toolKind":"read","locations":[{"path":"/tmp/carried.png"}],"content":[{"type":"ref","ref":{"kind":"image","mimeType":"image/png","data":"AA"}}]}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 4, 0, 't4', 'tool', ?)",
            [compressed_tool.as_str()],
        )
        .unwrap();

        assert!(thread_mentions(&db, "s1", r#"C:\shots\"win".png"#).unwrap());
        assert!(thread_mentions(&db, "s1", big_tool_path).unwrap());
        assert!(thread_mentions(&db, "s1", "/tmp/ok.png").unwrap());
        assert!(!thread_mentions(&db, "s1", "/tmp/").unwrap());
        assert!(!thread_mentions(&db, "s1", "/tmp/del.png").unwrap());
        assert!(!thread_mentions(&db, "s1", "/tmp/carried.png").unwrap());
    }

    #[test]
    fn outputs_aggregates_artifacts_visibility_ktgz_links_and_cache_hit() {
        let db = make_thread_db();
        db.execute(
            "INSERT INTO threads VALUES ('s1', 'claude-code', 'acp', '{}', 5, 500)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO artifacts VALUES ('art_hidden', '/p', 'Secret', 1, 's1', 1, 1, NULL, 1, 'acct-other')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 0, 0, 'w0', 'artifact', ?)",
            [r#"{"kind":"artifact","id":"w0","artifactId":"art_ok","title":"Plan","action":"create"}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 1, 0, 'w1', 'artifact', ?)",
            [r#"{"kind":"artifact","id":"w1","artifactId":"art_hidden","title":"Secret","action":"create"}"#],
        )
        .unwrap();
        let big_reply = format!(
            "{{\"kind\":\"agent\",\"id\":\"a0\",\"markdown\":\"{}See github.com/KettuAI/Kettu/pull/99\",\"attachments\":[],\"streaming\":false}}",
            "long reply body ".repeat(400)
        );
        let compressed = encode_entry_json(big_reply).unwrap().unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 2, 0, 'a0', 'agent', ?)",
            [compressed.as_str()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 3, 0, 'a1', 'agent', ?)",
            [r#"{"kind":"agent","id":"a1","markdown":"   \n\t ","attachments":[],"streaming":false}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 4, 0, 'e0', 'turn_end', ?)",
            [r#"{"kind":"turn_end","id":"e0","durationMs":3210}"#],
        )
        .unwrap();

        let out = thread_outputs(&db, "s1", Some("acct-me"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            out.artifacts,
            vec![NativeOutputArtifact {
                id: "art_ok".to_owned(),
                title: "Plan".to_owned()
            }]
        );
        assert_eq!(
            out.references,
            Some(vec!["https://github.com/KettuAI/Kettu/pull/99".to_owned()])
        );
        assert!(
            out.reply
                .as_deref()
                .unwrap()
                .starts_with("long reply body ")
        );
        assert_eq!(out.turn_ms, Some(3210.0));

        // Cache hit skips references scan cleanly.
        let cached = thread_outputs(&db, "s1", Some("acct-me"), Some(500))
            .unwrap()
            .unwrap();
        assert!(cached.references.is_none());
    }

    #[test]
    fn usages_aggregates_turn_costs_and_deduplicates_session_ids() {
        let db = make_thread_db();
        db.execute(
            "INSERT INTO threads VALUES ('s1', 'antigravity', 'acp', ?, 2, 10)",
            [r#"{"usage":{"used":1,"size":10,"cost":null,"tokens":null}}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 0, 0, 'e0', 'turn_end', ?)",
            [r#"{"kind":"turn_end","id":"e0","usage":{"costUsd":0.25}}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 1, 1, 'e1', 'turn_end', ?)",
            [r#"{"kind":"turn_end","id":"e1","usage":{"costUsd":0.5,"partialCost":true}}"#],
        )
        .unwrap();

        let rows = thread_usages(
            &db,
            &["s1".to_owned(), "missing".to_owned(), "s1".to_owned()],
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].found);
        assert_eq!(rows[0].estimated_cost_usd, Some(0.75));
        assert!(rows[0].estimated_partial);
        assert!(!rows[1].found);
    }

    #[test]
    fn encode_load_read_load_and_ktgz_backfill_preserve_blobs_and_chunks() {
        let db = make_thread_db();
        db.execute(
            "INSERT INTO threads VALUES ('s1', 'claude-code', 'acp', '{}', 4, 100)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO blobs VALUES ('s1', 'h1', 'audio/mp3', ?)",
            [b"abc".as_slice()],
        )
        .unwrap();
        let big_tool_markdown = "TOOL_LINE_0123456789\n".repeat(300);
        let big_tool = serde_json::json!({
            "kind": "tool",
            "id": "t0",
            "title": "Run",
            "content": [{
                "type": "markdown",
                "markdown": big_tool_markdown,
            }],
        })
        .to_string();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 0, 0, 't0', 'tool', ?)",
            [big_tool.as_str()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 1, 0, 'u0', 'user', ?)",
            [r#"{"kind":"user","id":"u0","content":[{"type":"ref","ref":{"kind":"audio","mimeType":"audio/mp3","blob":"h1"}}]}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO set_aside VALUES ('s1', 2, 'bad', 'KTGZ:!!!')",
            [],
        )
        .unwrap();

        let batch = thread_backfill_ktgz_batch(&db, "s1", "tool", -1, 10, 4096).unwrap();
        assert_eq!(batch.scanned, 1);
        assert_eq!(batch.compressed, 1);
        assert!(batch.done_kind);
        assert!(batch.stored_bytes_saved > 0);
        let stored_t0: String = db
            .query_row(
                "SELECT json FROM entries WHERE session_id = 's1' AND pos = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(stored_t0.starts_with(ENTRY_GZIP_PREFIX));

        let full = thread_read_load(&db, "s1").unwrap().unwrap();
        assert!(full.failed_pos.is_none());
        assert_eq!(full.entries.len(), 2);
        assert_eq!(full.failed_set_aside_positions, vec![2]);

        let encoded = thread_encode_load(&db, "s1", 1024).unwrap().unwrap();
        assert!(encoded.failed_pos.is_none());
        assert_eq!(encoded.entry_count, 2);
        assert_eq!(encoded.failed_set_aside_positions, vec![2]);
        let decoded_all: Vec<Value> = encoded
            .entry_chunks
            .iter()
            .flat_map(|c| serde_json::from_slice::<Vec<Value>>(c).unwrap())
            .collect();
        assert_eq!(decoded_all.len(), 2);
        assert_eq!(
            decoded_all[0]["entry"]["content"][0]["markdown"].as_str(),
            Some(big_tool_markdown.as_str())
        );
        assert_eq!(
            decoded_all[1]["entry"]["content"][0]["ref"]["data"].as_str(),
            Some(STANDARD.encode(b"abc").as_str())
        );
    }

    #[test]
    fn messages_in_matching_and_find_in_handle_accents_unicode_escaped_and_limit() {
        let db = make_thread_db();
        db.execute(
            "INSERT INTO threads VALUES ('s1', 'claude-code', 'acp', '{}', 5, 10)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 0, 0, 'a0', 'agent', ?)",
            [r#"{"kind":"agent","id":"a0","markdown":"中文，标点—emoji🦊无关文本","attachments":[],"streaming":false}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 1, 0, 'a1', 'agent', ?)",
            [r#"{"kind":"agent","id":"a1","markdown":"CAFÉ menu and cafe","attachments":[],"streaming":false}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 2, 0, 'a2', 'agent', ?)",
            [r#"{"kind":"agent","id":"a2","markdown":"escaped \u0063afe","attachments":[],"streaming":false}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 3, 0, 'a3', 'agent', ?)",
            [r#"{"kind":"agent","id":"a3","markdown":"a ≠ b","attachments":[],"streaming":false}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s1', 4, 0, 'a4', 'agent', ?)",
            [r#"{"kind":"agent","id":"a4","markdown":"中文，标点—emoji🦊含 CAFE 目标","attachments":[],"streaming":false}"#],
        )
        .unwrap();

        let all = thread_messages_in(&db, "s1", 0, 10).unwrap();
        assert_eq!(all.len(), 5);

        let matched =
            thread_messages_in_matching(&db, "s1", 0, 10, &["cafe".to_owned()], 2000, true)
                .unwrap();
        assert_eq!(
            matched
                .iter()
                .map(|m| (m.pos, m.occurrences))
                .collect::<Vec<_>>(),
            vec![(1, 2), (2, 1), (4, 1)]
        );

        // Math symbol ≠ decomposes under NFD + mark strip to `=`.
        let math_hit =
            thread_messages_in_matching(&db, "s1", 0, 10, &["=".to_owned()], 2000, true).unwrap();
        assert_eq!(math_hit.iter().map(|m| m.pos).collect::<Vec<_>>(), vec![3]);

        // Reverse-scan find_in keeps the newest `limit` matches in oldest-first order.
        let found = thread_find_in(&db, "s1", &["cafe".to_owned()], 2, 2000, true, false).unwrap();
        assert!(found.capped);
        assert_eq!(
            found.matches.iter().map(|m| m.pos).collect::<Vec<_>>(),
            vec![2, 4]
        );

        assert!(contains_ascii_ci(b"Hello World", b"world"));
        assert!(!contains_ascii_ci(b"Hello World", b"worlds"));
        assert!(is_fold_inert_for_prefilter("中文，标点—emoji🦊"));
        assert!(!is_fold_inert_for_prefilter("a ≠ b"));
        assert!(!is_fold_inert_for_prefilter("CAFÉ"));
    }

    #[test]
    fn explain_query_plan_covers_all_rust_indexed_queries() {
        let db = make_thread_db();
        for name in [
            "ofKind",
            "latestPlan",
            "userMessages",
            "artifactWrites",
            "lastTurnMs",
            "turnStarts",
            "linkingReplies",
            "lastReply",
            "turnUsageCosts",
            "uncompressedEntries",
        ] {
            let plan = thread_explain_query_plan(&db, name).unwrap().unwrap();
            assert!(
                plan.iter()
                    .any(|line| line.contains("USING INDEX entries_by_kind")),
                "{name} expected entries_by_kind, got {plan:?}"
            );
            assert!(
                !plan.iter().any(|line| {
                    line.contains("entries USING PRIMARY KEY")
                        || line.contains("e USING PRIMARY KEY")
                }),
                "{name} must not scan entries via PRIMARY KEY, got {plan:?}"
            );
            assert!(
                !plan
                    .iter()
                    .any(|line| line.contains("USE TEMP B-TREE FOR ORDER BY")),
                "{name} must not sort via temp B-tree, got {plan:?}"
            );
        }
        assert!(thread_explain_query_plan(&db, "unknown").unwrap().is_none());
    }
}
