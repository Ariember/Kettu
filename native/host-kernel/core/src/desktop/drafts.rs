//! Local pure-Rust implementation for desktop `"drafts"` service requests
//! (`load`, `save`, and `clearDraft`) backed by `<profile>/composer-drafts.json`,
//! covering plain text, stash, quotes, quoted stash, host-held attachments,
//! computer mention bindings, TTL renewal, safe unreferenced attachment cleanup
//! on session purge, and stateful returned-draft recovery (`ReturnedDrafts`).
//!
//! Mirrors `native/desktop/preview/live-drafts.ts`,
//! `native/desktop/preview/live-recovery-drafts.ts`, and the wire contract in
//! `native/desktop/src/drafts_live.rs`.

mod recovery;
mod sensitive;
mod session;
mod storage;

#[cfg(test)]
mod tests;

pub use recovery::{MAX_RETURNED_DRAFTS, MAX_RETURNED_TEXT_UNITS, ReturnedDrafts};
pub use storage::{ComputerBindings, WireDraftAttachment, WireDraftQuote, WireQuotedStashItem};

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::desktop::attachments::{
    AttachmentType, is_valid_attachment_id, is_valid_thumb_data_url,
};

pub const DRAFTS_FILE_NAME: &str = "composer-drafts.json";

const INVALID_REQUEST: &str = "invalid_request";
const UNEXPECTED_FIELD: &str = "unexpected_field";
const UNSUPPORTED_OP: &str = "unsupported_op";
const TEXT_TOO_LONG: &str = "text_too_long";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const SESSION_NOT_STARTED: &str = "session_not_started";
const SESSION_CLOSED: &str = "session_closed";
const REQUEST_FAILED: &str = "request_failed";

pub(crate) const MAX_ITEM_BYTES: usize = 32 * 1024;
pub(crate) const MAX_STASH_ITEMS: usize = 50;
pub(crate) const MAX_SESSION_BYTES: usize = 128 * 1024;
pub(crate) const MAX_DRAFT_QUOTES: usize = 64;
pub(crate) const MAX_STORE_SESSIONS: usize = 64;
pub(crate) const MAX_STORE_FILE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const HOST_MENTION_LIMIT: usize = 8;
const MAX_WIRE_STASH_INPUT: usize = 256;
const MAX_WIRE_QUOTES_INPUT: usize = 128;
pub(crate) const MAX_DRAFT_ATTACHMENTS: usize = 20;
const MAX_STORED_ATTACHMENT_THUMB_CHARS: usize = 16 * 1024;
const MAX_ATTACHMENT_NAME_U16: usize = 255;
const MAX_ATTACHMENT_MIME_U16: usize = 128;
const MAX_QUOTE_ID_LEN: usize = 64;
const MAX_QUOTE_ENTRY_ID_U16: usize = 128;
const MAX_HOST_MARKER_CHARS: usize = 144;
const MAX_HOST_LABEL_U16: usize = 128;
const MAX_WIRE_TEXT_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_SESSION_ID_UTF16: usize = 512;
pub(crate) const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SkipReason {
    Sensitive,
    Command,
    TooLarge,
}

impl SkipReason {
    fn priority(self) -> u8 {
        match self {
            Self::Sensitive => 1,
            Self::Command => 2,
            Self::TooLarge => 3,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Sensitive => "sensitive",
            Self::Command => "command",
            Self::TooLarge => "too_large",
        }
    }
}

fn pick_skip_reason(current: Option<SkipReason>, next: SkipReason) -> Option<SkipReason> {
    match current {
        None => Some(next),
        Some(prev) if next.priority() < prev.priority() => Some(next),
        Some(prev) => Some(prev),
    }
}

fn classify_persistable_text(text: &str) -> Result<(), SkipReason> {
    if sensitive::is_sensitive_text(text) {
        return Err(SkipReason::Sensitive);
    }
    if is_slash_command(text) {
        return Err(SkipReason::Command);
    }
    if text.len() > MAX_ITEM_BYTES {
        return Err(SkipReason::TooLarge);
    }
    Ok(())
}

/// Quotes may legitimately begin with `/` (paths, commands), so only check
/// sensitivity and byte size.
fn classify_persistable_quote_text(text: &str) -> Result<(), SkipReason> {
    if sensitive::is_sensitive_text(text) {
        return Err(SkipReason::Sensitive);
    }
    if text.len() > MAX_ITEM_BYTES {
        return Err(SkipReason::TooLarge);
    }
    Ok(())
}

enum ParsedRequest {
    Load,
    ClearDraft,
    Save {
        draft: String,
        stash: Vec<String>,
        quotes: Vec<WireDraftQuote>,
        attachments: Vec<WireDraftAttachment>,
        quoted_stash: Vec<WireQuotedStashItem>,
        computer_bindings: Option<ComputerBindings>,
    },
}

/// Handles one `"drafts"` desktop service request synchronously on the host thread.
///
/// - `profile`: resolved absolute Oinas profile directory.
/// - `settings`: projected public settings snapshot (`settings.get` payload).
/// - `session`: real session id verified by row binding, or `None` if unbound.
/// - `data`: raw wire service request JSON (`{ "action": ... }`).
pub fn service(
    profile: &Path,
    settings: &Value,
    session: Option<&str>,
    data: &Value,
) -> Result<Value, &'static str> {
    let request = parse_request(data)?;
    storage::validate_profile_path(profile)?;

    let restore_enabled = settings
        .pointer("/general/restoreLastSession")
        .and_then(Value::as_bool)
        .ok_or(REQUEST_FAILED)?;

    let session_id = session::resolve_eligible_session(profile, session)?;

    if !restore_enabled {
        return Ok(match request {
            ParsedRequest::Load => json!({
                "action": "load",
                "enabled": false,
                "draft": null,
                "stash": [],
            }),
            ParsedRequest::Save { .. } => json!({
                "action": "save",
                "saved": false,
                "skipped": "disabled",
            }),
            ParsedRequest::ClearDraft => json!({
                "action": "clearDraft",
                "cleared": false,
            }),
        });
    }

    match request {
        ParsedRequest::Load => handle_load(profile, session_id),
        ParsedRequest::ClearDraft => handle_clear_draft(profile, session_id),
        ParsedRequest::Save {
            draft,
            stash,
            quotes,
            attachments,
            quoted_stash,
            computer_bindings,
        } => handle_save(
            profile,
            session_id,
            draft,
            stash,
            quotes,
            attachments,
            quoted_stash,
            computer_bindings,
        ),
    }
}

/// Stateless returned-draft preview over `<profile>/state/returned.json`.
///
/// Callers supporting both `returnedPreview` and `returnedDismiss` should host
/// a stateful `ReturnedDrafts` controller per desktop broker connection.
pub fn returned_preview(
    profile: &Path,
    session: Option<&str>,
    data: &Value,
    revision: &mut u64,
) -> Result<Value, &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if action == "returnedDismiss" {
        assert_allowed_keys(
            obj,
            &["action", "scope", "handle", "at", "revision", "confirmed"],
        )?;
        return Err("conflict");
    }
    if action != "returnedPreview" {
        return Err(INVALID_REQUEST);
    }
    assert_allowed_keys(obj, &["action", "scope"])?;
    storage::validate_profile_path(profile)?;

    let (scope_str, target_session): (&str, Option<String>) =
        match obj.get("scope").and_then(Value::as_str) {
            Some("draft") if session.is_some() => return Err("conflict"),
            Some("draft") => ("draft", None),
            Some("session") => {
                let sid = session::resolve_eligible_session(profile, session)?;
                ("session", Some(sid.to_owned()))
            }
            _ => return Err(INVALID_REQUEST),
        };

    let messages = recovery::read_returned_messages(profile)?;
    let mut drafts = Vec::new();
    let mut more = false;
    let mut next_handle: u64 = 0;

    for msg in &messages {
        if msg.session_id != target_session {
            continue;
        }
        if drafts.len() >= MAX_RETURNED_DRAFTS {
            more = true;
            break;
        }
        next_handle = next_handle.checked_add(1).ok_or(REQUEST_FAILED)?;
        let handle = format!("rd_{next_handle}");
        let content_slice = msg
            .raw
            .get("content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        match recovery::restorable_returned_text(content_slice) {
            None => drafts.push(json!({
                "handle": handle,
                "at": msg.at,
                "kind": "unsupported",
                "text": Value::Null,
            })),
            Some(text) if recovery::is_sensitive_returned_text(text) => drafts.push(json!({
                "handle": handle,
                "at": msg.at,
                "kind": "sensitive",
                "text": Value::Null,
            })),
            Some(text) => drafts.push(json!({
                "handle": handle,
                "at": msg.at,
                "kind": "text",
                "text": text,
            })),
        }
    }

    *revision = revision.checked_add(1).ok_or(REQUEST_FAILED)?;
    Ok(json!({
        "action": "returnedPreview",
        "scope": scope_str,
        "revision": *revision,
        "supported": true,
        "drafts": drafts,
        "more": more,
    }))
}

/// Reports whether `<profile>/composer-drafts.json` currently holds a persisted
/// entry for `session_id` without mutating disk.
///
/// Returns `Ok(false)` when the store file does not exist or has no entry for
/// `session_id`, `Err("invalid_request")` for an invalid session ID, and
/// `Err("request_failed")` if the store is corrupt or unsafe.
pub fn has_session_draft(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    storage::validate_profile_path(profile)?;
    if !is_valid_store_session_id(session_id) {
        return Err(INVALID_REQUEST);
    }
    let store = storage::read_store(profile)?;
    Ok(store.sessions.contains_key(session_id))
}

/// Removes a single archived or removed session's entry from
/// `<profile>/composer-drafts.json` (deleting the file if it becomes empty),
/// and releases any draft attachments verified unreferenced by remaining drafts,
/// recovery drafts (`state/returned.json`), and session state.
///
/// Returns `Ok(true)` when an entry was removed, `Ok(false)` when no entry
/// existed, `Err("invalid_request")` for an invalid session ID, or
/// `Err("request_failed")` when the store cannot be safely read or updated.
pub fn purge_session(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    storage::validate_profile_path(profile)?;
    if !is_valid_store_session_id(session_id) {
        return Err(INVALID_REQUEST);
    }
    let mut store = storage::read_store(profile)?;
    if !store.sessions.contains_key(session_id) {
        return Ok(false);
    }
    storage::assert_writable_store_paths(profile)?;
    let removed = store.sessions.remove(session_id);
    storage::write_or_remove_store(profile, &store)?;
    if let Some(entry) = removed
        && !entry.attachments.is_empty()
    {
        let ids: Vec<String> = entry.attachments.into_iter().map(|a| a.id).collect();
        let _ =
            crate::desktop::attachments::release_unreferenced_attachments(profile, &ids, now_ms());
    }
    Ok(true)
}

/// Safely removes `<profile>/composer-drafts.json` (and any stale `.tmp`) when
/// `general.restoreLastSession` is disabled. Never unlinks host attachments.
pub fn purge_drafts_store(profile: &Path) -> Result<(), &'static str> {
    storage::purge_store_files(profile)
}

fn handle_load(profile: &Path, session_id: &str) -> Result<Value, &'static str> {
    let store = storage::read_store(profile)?;
    let Some(entry) = store.sessions.get(session_id) else {
        return Ok(json!({
            "action": "load",
            "enabled": true,
            "draft": null,
            "stash": [],
        }));
    };

    let mut out = json!({
        "action": "load",
        "enabled": true,
        "draft": entry.draft,
        "stash": entry.stash,
    });
    if !entry.quotes.is_empty() {
        out["quotes"] = serde_json::to_value(&entry.quotes).map_err(|_| REQUEST_FAILED)?;
    }
    if !entry.attachments.is_empty() {
        out["attachments"] =
            serde_json::to_value(&entry.attachments).map_err(|_| REQUEST_FAILED)?;
    }
    if !entry.quoted_stash.is_empty() {
        out["quotedStash"] =
            serde_json::to_value(&entry.quoted_stash).map_err(|_| REQUEST_FAILED)?;
    }
    if let Some(bindings) = &entry.computer_bindings
        && !bindings.is_empty()
    {
        out["computerBindings"] = serde_json::to_value(bindings).map_err(|_| REQUEST_FAILED)?;
    }
    Ok(out)
}

fn handle_clear_draft(profile: &Path, session_id: &str) -> Result<Value, &'static str> {
    let mut store = storage::read_store(profile)?;
    let has_active_draft = store.sessions.get(session_id).is_some_and(|entry| {
        entry.draft.is_some() || !entry.quotes.is_empty() || !entry.attachments.is_empty()
    });
    if !has_active_draft {
        return Ok(json!({
            "action": "clearDraft",
            "cleared": false,
        }));
    }

    storage::assert_writable_store_paths(profile)?;

    let stash_empty = store
        .sessions
        .get(session_id)
        .is_some_and(|entry| entry.stash.is_empty() && entry.quoted_stash.is_empty());
    if stash_empty {
        store.sessions.remove(session_id);
    } else if let Some(entry) = store.sessions.get_mut(session_id) {
        entry.draft = None;
        entry.quotes.clear();
        entry.attachments.clear();
        entry.computer_bindings = filter_computer_bindings(
            entry.computer_bindings.as_ref(),
            None,
            &entry.stash,
            &entry.quoted_stash,
        );
        entry.updated_at = now_ms();
    }

    // Do not unlink host attachments here: `clearDraft` runs after submitting a
    // turn while the sent turn, queue, or recovery draft may own those records.
    storage::write_or_remove_store(profile, &store)?;
    Ok(json!({
        "action": "clearDraft",
        "cleared": true,
    }))
}

#[allow(clippy::too_many_arguments)]
fn handle_save(
    profile: &Path,
    session_id: &str,
    draft: String,
    stash: Vec<String>,
    quotes: Vec<WireDraftQuote>,
    attachments: Vec<WireDraftAttachment>,
    quoted_stash: Vec<WireQuotedStashItem>,
    computer_bindings: Option<ComputerBindings>,
) -> Result<Value, &'static str> {
    let mut skipped: Option<SkipReason> = None;
    let mut session_bytes: usize = 0;
    let mut next_draft: Option<String> = None;

    if !trim_js(&draft).is_empty() {
        match classify_persistable_text(&draft) {
            Ok(()) => {
                session_bytes += draft.len();
                next_draft = Some(draft);
            }
            Err(reason) => {
                skipped = pick_skip_reason(skipped, reason);
            }
        }
    }

    let mut next_quotes: Vec<WireDraftQuote> = Vec::new();
    let mut seen_quote_ids: HashSet<String> = HashSet::new();
    for quote in quotes {
        if trim_js(&quote.text).is_empty() || seen_quote_ids.contains(&quote.id) {
            continue;
        }
        if next_quotes.len() >= MAX_DRAFT_QUOTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            break;
        }
        if let Err(reason) = classify_persistable_quote_text(&quote.text) {
            skipped = pick_skip_reason(skipped, reason);
            continue;
        }
        let bytes = storage::quote_byte_size(&quote);
        if session_bytes.saturating_add(bytes) > MAX_SESSION_BYTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            continue;
        }
        seen_quote_ids.insert(quote.id.clone());
        session_bytes += bytes;
        next_quotes.push(quote);
    }

    let mut next_attachments: Vec<WireDraftAttachment> = Vec::new();
    let mut seen_attachment_ids: HashSet<String> = HashSet::new();
    for item in attachments {
        if seen_attachment_ids.contains(&item.id) {
            continue;
        }
        if next_attachments.len() >= MAX_DRAFT_ATTACHMENTS {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            break;
        }
        if sensitive::is_sensitive_text(&item.name) {
            skipped = pick_skip_reason(skipped, SkipReason::Sensitive);
            continue;
        }
        let mut candidate = item;
        let mut bytes = storage::attachment_byte_size(&candidate);
        if candidate.thumb.is_some() && session_bytes.saturating_add(bytes) > MAX_SESSION_BYTES {
            candidate.thumb = None;
            bytes = storage::attachment_byte_size(&candidate);
        }
        if session_bytes.saturating_add(bytes) > MAX_SESSION_BYTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            continue;
        }
        seen_attachment_ids.insert(candidate.id.clone());
        session_bytes += bytes;
        next_attachments.push(candidate);
    }

    let mut next_stash: Vec<String> = Vec::new();
    for item in stash {
        if trim_js(&item).is_empty() {
            continue;
        }
        if next_stash.len() >= MAX_STASH_ITEMS {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            break;
        }
        if let Err(reason) = classify_persistable_text(&item) {
            skipped = pick_skip_reason(skipped, reason);
            continue;
        }
        if session_bytes.saturating_add(item.len()) > MAX_SESSION_BYTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            continue;
        }
        session_bytes += item.len();
        next_stash.push(item);
    }

    let mut next_quoted_stash: Vec<WireQuotedStashItem> = Vec::new();
    for entry in quoted_stash {
        if entry.quotes.is_empty() {
            continue;
        }
        if next_stash.len().saturating_add(next_quoted_stash.len()) >= MAX_STASH_ITEMS {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            break;
        }
        let mut entry_skip: Option<SkipReason> = None;
        if !trim_js(&entry.text).is_empty()
            && let Err(reason) = classify_persistable_text(&entry.text)
        {
            entry_skip = pick_skip_reason(entry_skip, reason);
        }
        let mut clean_entry_quotes: Vec<WireDraftQuote> = Vec::new();
        let mut entry_seen: HashSet<String> = HashSet::new();
        let mut entry_bytes = entry.text.len();
        for q in entry.quotes {
            if trim_js(&q.text).is_empty() || entry_seen.contains(&q.id) {
                continue;
            }
            if clean_entry_quotes.len() >= MAX_DRAFT_QUOTES {
                entry_skip = pick_skip_reason(entry_skip, SkipReason::TooLarge);
                break;
            }
            if let Err(reason) = classify_persistable_quote_text(&q.text) {
                entry_skip = pick_skip_reason(entry_skip, reason);
                continue;
            }
            entry_seen.insert(q.id.clone());
            entry_bytes = entry_bytes.saturating_add(storage::quote_byte_size(&q));
            clean_entry_quotes.push(q);
        }
        if let Some(reason) = entry_skip {
            skipped = pick_skip_reason(skipped, reason);
            continue;
        }
        if clean_entry_quotes.is_empty() {
            continue;
        }
        if session_bytes.saturating_add(entry_bytes) > MAX_SESSION_BYTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            continue;
        }
        session_bytes += entry_bytes;
        next_quoted_stash.push(WireQuotedStashItem {
            text: entry.text,
            quotes: clean_entry_quotes,
        });
    }

    let mut store = storage::read_store(profile)?;
    storage::assert_writable_store_paths(profile)?;

    let held_ids: Vec<String> = next_attachments.iter().map(|a| a.id.clone()).collect();
    if next_draft.is_none()
        && next_quotes.is_empty()
        && next_attachments.is_empty()
        && next_stash.is_empty()
        && next_quoted_stash.is_empty()
    {
        store.sessions.remove(session_id);
    } else {
        let next_bindings = filter_computer_bindings(
            computer_bindings.as_ref(),
            next_draft.as_deref(),
            &next_stash,
            &next_quoted_stash,
        );
        store.sessions.insert(
            session_id.to_owned(),
            storage::StoredSessionDraft {
                draft: next_draft,
                stash: next_stash,
                quotes: next_quotes,
                attachments: next_attachments,
                quoted_stash: next_quoted_stash,
                computer_bindings: next_bindings,
                updated_at: now_ms(),
            },
        );
        storage::prune_store(&mut store, Some(session_id));
    }

    storage::write_or_remove_store(profile, &store)?;
    if !held_ids.is_empty() {
        let _ = crate::desktop::attachments::renew_held_if_present(profile, &held_ids, now_ms());
    }

    Ok(match skipped {
        None => json!({ "action": "save", "saved": true }),
        Some(reason) => json!({
            "action": "save",
            "saved": false,
            "skipped": reason.as_str(),
        }),
    })
}

fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;

    match action {
        "load" => {
            assert_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::Load)
        }
        "clearDraft" => {
            assert_allowed_keys(obj, &["action"])?;
            Ok(ParsedRequest::ClearDraft)
        }
        "save" => {
            assert_allowed_keys(
                obj,
                &[
                    "action",
                    "draft",
                    "stash",
                    "quotes",
                    "attachments",
                    "quotedStash",
                    "computerBindings",
                ],
            )?;

            let draft = obj
                .get("draft")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            let raw_stash = obj
                .get("stash")
                .and_then(Value::as_array)
                .ok_or(INVALID_REQUEST)?;

            if raw_stash.len() > MAX_WIRE_STASH_INPUT {
                return Err(TEXT_TOO_LONG);
            }
            if draft.len() > MAX_WIRE_TEXT_BYTES {
                return Err(TEXT_TOO_LONG);
            }
            if has_forbidden_control(draft) {
                return Err(INVALID_REQUEST);
            }

            let mut stash = Vec::with_capacity(raw_stash.len());
            for item in raw_stash {
                let text = item.as_str().ok_or(INVALID_REQUEST)?;
                if has_forbidden_control(text) {
                    return Err(INVALID_REQUEST);
                }
                if text.len() > MAX_WIRE_TEXT_BYTES {
                    return Err(TEXT_TOO_LONG);
                }
                stash.push(text.to_owned());
            }

            let quotes = parse_wire_quotes(obj.get("quotes"))?;
            let attachments = parse_wire_attachments(obj.get("attachments"))?;
            let quoted_stash = parse_wire_quoted_stash(obj.get("quotedStash"))?;
            let computer_bindings = computer_bindings_for_value(
                obj.get("computerBindings"),
                Some(draft),
                &stash,
                &quoted_stash,
                INVALID_REQUEST,
            )?;

            Ok(ParsedRequest::Save {
                draft: draft.to_owned(),
                stash,
                quotes,
                attachments,
                quoted_stash,
                computer_bindings,
            })
        }
        _ => Err(UNSUPPORTED_OP),
    }
}

fn parse_wire_quotes(value: Option<&Value>) -> Result<Vec<WireDraftQuote>, &'static str> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > MAX_WIRE_QUOTES_INPUT {
        return Err(TEXT_TOO_LONG);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_wire_quote(item)?);
    }
    Ok(out)
}

pub(crate) fn parse_wire_quote(raw: &Value) -> Result<WireDraftQuote, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    assert_allowed_keys(
        obj,
        &["id", "text", "entryId", "start", "end", "turnNumber"],
    )?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= MAX_QUOTE_ID_LEN
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
        .ok_or(INVALID_REQUEST)?;

    let text = obj
        .get("text")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if has_forbidden_control(text) {
        return Err(INVALID_REQUEST);
    }
    if text.len() > MAX_WIRE_TEXT_BYTES {
        return Err(TEXT_TOO_LONG);
    }

    let entry_id = match obj.get("entryId") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or(INVALID_REQUEST)?;
            if s.is_empty()
                || s.encode_utf16().count() > MAX_QUOTE_ENTRY_ID_U16
                || has_forbidden_control(s)
            {
                return Err(INVALID_REQUEST);
            }
            Some(s.to_owned())
        }
    };

    let start = match obj.get("start") {
        None => None,
        Some(v) => Some(storage::json_safe_nonneg_u64(v).ok_or(INVALID_REQUEST)?),
    };

    let end = match obj.get("end") {
        None => None,
        Some(v) => Some(storage::json_safe_nonneg_u64(v).ok_or(INVALID_REQUEST)?),
    };

    let turn_number = match obj.get("turnNumber") {
        None => None,
        Some(v) => Some(
            storage::json_safe_nonneg_u64(v)
                .filter(|&n| n >= 1)
                .ok_or(INVALID_REQUEST)?,
        ),
    };

    Ok(WireDraftQuote {
        id: id.to_owned(),
        text: text.to_owned(),
        entry_id,
        start,
        end,
        turn_number,
    })
}

fn parse_wire_quoted_stash(
    value: Option<&Value>,
) -> Result<Vec<WireQuotedStashItem>, &'static str> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > MAX_WIRE_STASH_INPUT {
        return Err(TEXT_TOO_LONG);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_wire_quoted_stash_item(item)?);
    }
    Ok(out)
}

pub(crate) fn parse_wire_quoted_stash_item(
    raw: &Value,
) -> Result<WireQuotedStashItem, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    assert_allowed_keys(obj, &["text", "quotes"])?;

    let text = obj
        .get("text")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if has_forbidden_control(text) {
        return Err(INVALID_REQUEST);
    }
    if text.len() > MAX_WIRE_TEXT_BYTES {
        return Err(TEXT_TOO_LONG);
    }

    let raw_quotes = obj
        .get("quotes")
        .and_then(Value::as_array)
        .ok_or(INVALID_REQUEST)?;
    if raw_quotes.len() > MAX_WIRE_QUOTES_INPUT {
        return Err(INVALID_REQUEST);
    }

    let mut quotes = Vec::with_capacity(raw_quotes.len());
    for q in raw_quotes {
        quotes.push(parse_wire_quote(q)?);
    }

    Ok(WireQuotedStashItem {
        text: text.to_owned(),
        quotes,
    })
}

fn valid_host_label(value: &str) -> bool {
    !trim_js(value).is_empty()
        && value.encode_utf16().count() <= MAX_HOST_LABEL_U16
        && !value.chars().any(char::is_control)
}

fn valid_host_binding(marker: &str, host_id: Option<&str>) -> bool {
    let Some(inner) = marker.strip_prefix("[@").and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    let count = inner.chars().count();
    if count == 0
        || count > MAX_HOST_MARKER_CHARS
        || inner
            .chars()
            .any(|c| matches!(c, '[' | ']') || c.is_control())
    {
        return false;
    }
    match host_id {
        None => true,
        Some(id) => valid_host_label(id) && !id.contains('`') && !sensitive::is_sensitive_text(id),
    }
}

pub(crate) fn computer_bindings_for_value(
    value: Option<&Value>,
    draft: Option<&str>,
    stash: &[String],
    quoted_stash: &[WireQuotedStashItem],
    error: &'static str,
) -> Result<Option<ComputerBindings>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(error)?;
    if obj.len() > (MAX_STASH_ITEMS + 1) * HOST_MENTION_LIMIT {
        return Err(error);
    }
    let mut out = BTreeMap::new();
    for (marker, raw_host_id) in obj {
        let host_id = match raw_host_id {
            Value::Null => None,
            Value::String(s) => Some(s.as_str()),
            _ => return Err(error),
        };
        if !valid_host_binding(marker, host_id) {
            return Err(error);
        }
        if marker_present_in_texts(marker, draft, stash, quoted_stash) {
            out.insert(marker.clone(), host_id.map(str::to_owned));
        }
    }
    Ok((!out.is_empty()).then_some(out))
}

fn filter_computer_bindings(
    bindings: Option<&ComputerBindings>,
    draft: Option<&str>,
    stash: &[String],
    quoted_stash: &[WireQuotedStashItem],
) -> Option<ComputerBindings> {
    let map = bindings?;
    let mut out = BTreeMap::new();
    for (marker, host_id) in map {
        if marker_present_in_texts(marker, draft, stash, quoted_stash) {
            out.insert(marker.clone(), host_id.clone());
        }
    }
    (!out.is_empty()).then_some(out)
}

fn marker_present_in_texts(
    marker: &str,
    draft: Option<&str>,
    stash: &[String],
    quoted_stash: &[WireQuotedStashItem],
) -> bool {
    draft.is_some_and(|text| text.contains(marker))
        || stash.iter().any(|text| text.contains(marker))
        || quoted_stash.iter().any(|item| item.text.contains(marker))
}

fn parse_wire_attachments(value: Option<&Value>) -> Result<Vec<WireDraftAttachment>, &'static str> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > MAX_DRAFT_ATTACHMENTS {
        return Err(TEXT_TOO_LONG);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_wire_attachment(item)?);
    }
    Ok(out)
}

pub(crate) fn parse_wire_attachment(raw: &Value) -> Result<WireDraftAttachment, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    assert_allowed_keys(
        obj,
        &[
            "id", "type", "name", "mimeType", "size", "thumb", "animated",
        ],
    )?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_valid_attachment_id(s))
        .ok_or(INVALID_REQUEST)?;

    let kind = match obj.get("type").and_then(Value::as_str) {
        Some("image") => AttachmentType::Image,
        Some("file") => AttachmentType::File,
        Some("folder") => AttachmentType::Folder,
        Some("text") => AttachmentType::Text,
        _ => return Err(INVALID_REQUEST),
    };

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if trim_js(name).is_empty()
        || name.encode_utf16().count() > MAX_ATTACHMENT_NAME_U16
        || name.contains(['/', '\\'])
        || has_forbidden_control(name)
    {
        return Err(INVALID_REQUEST);
    }

    let mime_type = match obj.get("mimeType") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or(INVALID_REQUEST)?;
            if s.is_empty()
                || s.encode_utf16().count() > MAX_ATTACHMENT_MIME_U16
                || has_forbidden_control(s)
            {
                return Err(INVALID_REQUEST);
            }
            Some(s.to_owned())
        }
    };

    let size = match obj.get("size") {
        None => None,
        Some(v) => Some(storage::json_safe_nonneg_u64(v).ok_or(INVALID_REQUEST)?),
    };

    let thumb = match obj.get("thumb") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or(INVALID_REQUEST)?;
            if !is_valid_thumb_data_url(s) {
                return Err(INVALID_REQUEST);
            }
            if s.encode_utf16().count() <= MAX_STORED_ATTACHMENT_THUMB_CHARS {
                Some(s.to_owned())
            } else {
                None
            }
        }
    };

    let animated = match obj.get("animated") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(INVALID_REQUEST),
    };

    Ok(WireDraftAttachment {
        id: id.to_owned(),
        kind,
        name: name.to_owned(),
        mime_type,
        size,
        thumb,
        animated,
    })
}

pub(crate) fn assert_allowed_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.iter().any(|a| a == key) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

pub(crate) fn has_forbidden_control(value: &str) -> bool {
    value
        .bytes()
        .any(|b| b == 0x7f || (b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r'))
}

pub(crate) fn is_js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

pub(crate) fn trim_js(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

pub(crate) fn is_slash_command(text: &str) -> bool {
    text.trim_start_matches(is_js_whitespace).starts_with('/')
}

pub(crate) fn is_valid_store_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.encode_utf16().count() <= MAX_SESSION_ID_UTF16
        && !has_forbidden_control(id)
        && !matches!(id, "__proto__" | "constructor" | "prototype")
}

fn now_ms() -> u64 {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    (ms as u64).min(MAX_SAFE_INT)
}
