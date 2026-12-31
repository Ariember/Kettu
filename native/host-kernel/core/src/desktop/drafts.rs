//! Local pure-Rust cold-state takeover for desktop `"drafts"` service requests
//! (`load`, safe plain-text `save`, and `clearDraft`) backed by
//! `<profile>/composer-drafts.json`.
//!
//! Mirrors `native/desktop/preview/live-drafts.ts` and the wire contract in
//! `native/desktop/src/drafts_live.rs`:
//! - Validates wire request shapes, allowed keys, control characters, and bounds.
//! - Verifies the bound real session against `<profile>/state/sessions.json`
//!   (active, non-archived, non-child, non-fake-agent, eligible origin `user` or
//!   `bot_main`, listed non-side session, no pending carry/unreadable/running state).
//! - Enforces `settings.general.restoreLastSession` from the projected public
//!   settings snapshot (never reading or writing `composer-drafts.json` when off).
//! - Fails closed with `Err("needs_host")` before any write for complex or
//!   host-owned cases: quotes, attachments, quoted stash, computer bindings,
//!   potential sensitive content (conservative superset of `redactLogText` +
//!   `EXTRA_SENSITIVE_RE` + home-folder paths), symlinks/reparse points,
//!   hardlinks, directory obstacles, and corrupt or unrecognized store files.

mod sensitive;
mod session;
mod storage;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

pub const DRAFTS_FILE_NAME: &str = "composer-drafts.json";

const NEEDS_HOST: &str = "needs_host";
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
pub(crate) const MAX_STORE_SESSIONS: usize = 64;
pub(crate) const MAX_STORE_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_WIRE_STASH_INPUT: usize = 256;
const MAX_WIRE_QUOTES_INPUT: usize = 128;
const MAX_DRAFT_ATTACHMENTS: usize = 20;
const MAX_WIRE_TEXT_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_SESSION_ID_UTF16: usize = 512;
pub(crate) const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SkipReason {
    Command,
    TooLarge,
}

impl SkipReason {
    fn priority(self) -> u8 {
        match self {
            Self::Command => 2,
            Self::TooLarge => 3,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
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

enum ParsedRequest {
    Load,
    ClearDraft,
    Save { draft: String, stash: Vec<String> },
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
        .ok_or(NEEDS_HOST)?;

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
        ParsedRequest::Save { draft, stash } => handle_save(profile, session_id, draft, stash),
    }
}

/// Only the live host issues per-port handles to recover undelivered messages.
/// A verified empty queue requires no handles and is safe to read locally.
pub fn returned_preview(
    profile: &Path,
    session: Option<&str>,
    data: &Value,
    revision: &mut u64,
) -> Result<Value, &'static str> {
    if data["action"] != "returnedPreview" {
        return Err(NEEDS_HOST);
    }
    if data
        .as_object()
        .is_some_and(|o| o.keys().any(|k| !matches!(k.as_str(), "action" | "scope")))
    {
        return Err(UNEXPECTED_FIELD);
    }
    match data["scope"].as_str() {
        Some("draft") if session.is_some() => return Err("conflict"),
        Some("draft") => (),
        Some("session") => {
            session::resolve_eligible_session(profile, session)?;
        }
        _ => return Err(INVALID_REQUEST),
    }
    if let Some(queue) =
        storage::read_safe_json_rel(profile, &["state", "returned.json"], MAX_STORE_FILE_BYTES)?
    {
        if queue["version"] != 1 || !queue["messages"].as_array().is_some_and(Vec::is_empty) {
            return Err(NEEDS_HOST);
        }
    }
    *revision = revision.checked_add(1).ok_or(NEEDS_HOST)?;
    Ok(
        json!({"action":"returnedPreview","scope":data["scope"],"revision":*revision,
        "supported":true,"drafts":[],"more":false}),
    )
}

/// Reports whether `<profile>/composer-drafts.json` currently holds a persisted
/// entry for `session_id` without mutating disk.
///
/// Returns `Ok(false)` when the store file does not exist or has no entry for
/// `session_id`, and `Err("needs_host")` if the store is corrupt, unsafe, or
/// contains rich entries that must be handled by the Node host.
pub fn has_session_draft(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    storage::validate_profile_path(profile)?;
    if !is_valid_store_session_id(session_id) {
        return Err(NEEDS_HOST);
    }
    let store = storage::read_store(profile)?;
    Ok(store.sessions.contains_key(session_id))
}

/// Removes a single archived or removed session's entry from
/// `<profile>/composer-drafts.json` (deleting the file if it becomes empty).
///
/// Returns `Ok(true)` when an entry was removed, `Ok(false)` when no entry
/// existed, `Err("needs_host")` before any write when the store cannot be safely
/// updated locally, or `Err("request_failed")` if the post-validation disk
/// commit fails.
pub fn purge_session(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    storage::validate_profile_path(profile)?;
    if !is_valid_store_session_id(session_id) {
        return Err(NEEDS_HOST);
    }
    let mut store = storage::read_store(profile)?;
    if !store.sessions.contains_key(session_id) {
        return Ok(false);
    }
    storage::assert_writable_store_paths(profile)?;
    store.sessions.remove(session_id);
    storage::write_or_remove_store(profile, &store)?;
    Ok(true)
}

fn handle_load(profile: &Path, session_id: &str) -> Result<Value, &'static str> {
    let store = storage::read_store(profile)?;
    let (draft, stash) = match store.sessions.get(session_id) {
        Some(entry) => (entry.draft.clone(), entry.stash.clone()),
        None => (None, Vec::new()),
    };
    Ok(json!({
        "action": "load",
        "enabled": true,
        "draft": draft,
        "stash": stash,
    }))
}

fn handle_clear_draft(profile: &Path, session_id: &str) -> Result<Value, &'static str> {
    let mut store = storage::read_store(profile)?;
    let has_active_draft = store
        .sessions
        .get(session_id)
        .is_some_and(|entry| entry.draft.is_some());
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
        .is_some_and(|entry| entry.stash.is_empty());
    if stash_empty {
        store.sessions.remove(session_id);
    } else if let Some(entry) = store.sessions.get_mut(session_id) {
        entry.draft = None;
        entry.updated_at = now_ms();
    }

    storage::write_or_remove_store(profile, &store)?;
    Ok(json!({
        "action": "clearDraft",
        "cleared": true,
    }))
}

fn handle_save(
    profile: &Path,
    session_id: &str,
    draft: String,
    stash: Vec<String>,
) -> Result<Value, &'static str> {
    // Screen every non-empty input with the conservative sensitivity detector
    // BEFORE reading or modifying disk. Any potential match delegates to Node
    // so TS applies exact `redactLogText` + anti-resurrection semantics.
    if !trim_js(&draft).is_empty() && sensitive::may_be_sensitive(&draft) {
        return Err(NEEDS_HOST);
    }
    for item in &stash {
        if !trim_js(item).is_empty() && sensitive::may_be_sensitive(item) {
            return Err(NEEDS_HOST);
        }
    }

    let mut skipped: Option<SkipReason> = None;
    let mut session_bytes: usize = 0;
    let mut next_draft: Option<String> = None;

    if !trim_js(&draft).is_empty() {
        if is_slash_command(&draft) {
            skipped = pick_skip_reason(skipped, SkipReason::Command);
        } else if draft.len() > MAX_ITEM_BYTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
        } else {
            session_bytes += draft.len();
            next_draft = Some(draft);
        }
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
        if is_slash_command(&item) {
            skipped = pick_skip_reason(skipped, SkipReason::Command);
            continue;
        }
        if item.len() > MAX_ITEM_BYTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            continue;
        }
        if session_bytes.saturating_add(item.len()) > MAX_SESSION_BYTES {
            skipped = pick_skip_reason(skipped, SkipReason::TooLarge);
            continue;
        }
        session_bytes += item.len();
        next_stash.push(item);
    }

    let mut store = storage::read_store(profile)?;
    storage::assert_writable_store_paths(profile)?;

    if next_draft.is_none() && next_stash.is_empty() {
        store.sessions.remove(session_id);
    } else {
        store.sessions.insert(
            session_id.to_owned(),
            storage::StoredSessionDraft {
                draft: next_draft,
                stash: next_stash,
                updated_at: now_ms(),
            },
        );
        storage::prune_store(&mut store, Some(session_id));
    }

    storage::write_or_remove_store(profile, &store)?;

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

            // Complex draft features (quotes, attachments, quoted stash, computer
            // bindings) delegate to the Node host before any write so TS owns full
            // validation, thumbnail caps, and host-binding pruning.
            check_empty_array_or_delegate(obj.get("quotes"), MAX_WIRE_QUOTES_INPUT)?;
            check_empty_array_or_delegate(obj.get("attachments"), MAX_DRAFT_ATTACHMENTS)?;
            check_empty_array_or_delegate(obj.get("quotedStash"), MAX_WIRE_STASH_INPUT)?;
            if let Some(bindings) = obj.get("computerBindings") {
                let map = bindings.as_object().ok_or(INVALID_REQUEST)?;
                if !map.is_empty() {
                    return Err(NEEDS_HOST);
                }
            }

            Ok(ParsedRequest::Save {
                draft: draft.to_owned(),
                stash,
            })
        }
        _ => Err(UNSUPPORTED_OP),
    }
}

fn check_empty_array_or_delegate(
    value: Option<&Value>,
    max_len: usize,
) -> Result<(), &'static str> {
    let Some(val) = value else {
        return Ok(());
    };
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > max_len {
        return Err(TEXT_TOO_LONG);
    }
    if !arr.is_empty() {
        return Err(NEEDS_HOST);
    }
    Ok(())
}

fn assert_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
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
