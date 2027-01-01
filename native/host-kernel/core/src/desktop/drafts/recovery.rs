//! Stateful local recovery controller for returned drafts (`returnedPreview`
//! and `returnedDismiss`) backed by `<profile>/state/returned.json`.
//!
//! Mirrors `ReturnedDraftsController` in `native/desktop/preview/live-recovery-drafts.ts`
//! and `previewReturned`/`dismissReturned` in `src/agent-host/sessions.ts`:
//! - Issues opaque per-row `rd_<n>` handles with monotonically increasing revisions.
//! - Exposes `text` only for single plain-text (or slash-command) blocks within
//!   65,536 UTF-16 code units that are free of NUL bytes and secrets.
//! - Classifies any attachment-bearing, multi-block, media, or oversized returned
//!   draft as `kind: "unsupported", text: null`, blocks dismissal with
//!   `operation_restricted`, leaves the entry intact in `state/returned.json`, and
//!   never unlinks its attachments or leaks disk paths.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    INVALID_REQUEST, MAX_STORE_FILE_BYTES, OPERATION_RESTRICTED, REQUEST_FAILED,
    assert_allowed_keys, session, storage, trim_js,
};

pub const MAX_RETURNED_DRAFTS: usize = 8;
pub const MAX_RETURNED_TEXT_UNITS: usize = 65_536;
const MAX_HANDLE_CHARS: usize = 64;
const REDACTED: &str = "<redacted>";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReturnedScope {
    Session,
    Draft,
}

impl ReturnedScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Draft => "draft",
        }
    }
}

enum ParsedReturnedRequest {
    Preview {
        scope: ReturnedScope,
    },
    Dismiss {
        scope: ReturnedScope,
        handle: String,
        at: u64,
        revision: u64,
    },
}

#[derive(Clone, Debug)]
struct RestorableEntry {
    at: u64,
    content_hash: String,
}

struct RowPreviewSnapshot {
    scope: ReturnedScope,
    session_id: Option<String>,
    revision: u64,
    stale: bool,
    restorable: HashMap<String, RestorableEntry>,
    blocked_handles: HashSet<String>,
}

pub(crate) struct StoredReturnedMessage {
    pub(crate) raw: Value,
    pub(crate) session_id: Option<String>,
    pub(crate) at: u64,
    pub(crate) content_hash: String,
}

/// Stateful per-row controller for `recovery` (`returnedPreview` and
/// `returnedDismiss`) over `<profile>/state/returned.json`.
#[derive(Default)]
pub struct ReturnedDrafts {
    snapshots: HashMap<usize, RowPreviewSnapshot>,
    handles: HashMap<String, String>,
    next_handle: u64,
    next_revision: u64,
}

impl ReturnedDrafts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn detach(&mut self, row_id: usize) {
        self.snapshots.remove(&row_id);
    }

    pub fn clear(&mut self) {
        self.snapshots.clear();
        self.handles.clear();
    }

    /// Handles a `recovery` service request (`returnedPreview` or `returnedDismiss`)
    /// for `row_id` bound to `session` (`None` for unbound draft rows).
    pub fn handle(
        &mut self,
        profile: &Path,
        row_id: usize,
        session: Option<&str>,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let request = parse_returned_request(data)?;
        storage::validate_profile_path(profile)?;

        match request {
            ParsedReturnedRequest::Preview { scope } => {
                let target = resolve_target(profile, scope, session)?;
                self.preview(profile, row_id, scope, target)
            }
            ParsedReturnedRequest::Dismiss {
                scope,
                handle,
                at,
                revision,
            } => {
                let target = resolve_target(profile, scope, session)?;
                self.dismiss(profile, row_id, scope, target, handle, at, revision)
            }
        }
    }

    fn handle_for(&mut self, composite_key: &str) -> Result<String, &'static str> {
        if let Some(existing) = self.handles.get(composite_key) {
            return Ok(existing.clone());
        }
        self.next_handle = self.next_handle.checked_add(1).ok_or(REQUEST_FAILED)?;
        let handle = format!("rd_{}", self.next_handle);
        self.handles
            .insert(composite_key.to_owned(), handle.clone());
        Ok(handle)
    }

    fn preview(
        &mut self,
        profile: &Path,
        row_id: usize,
        scope: ReturnedScope,
        session_id: Option<String>,
    ) -> Result<Value, &'static str> {
        let messages = read_returned_messages(profile)?;
        let mut drafts = Vec::new();
        let mut restorable = HashMap::new();
        let mut blocked_handles = HashSet::new();
        let mut seen_counts: HashMap<(u64, String), usize> = HashMap::new();
        let mut more = false;

        for msg in &messages {
            if msg.session_id != session_id {
                continue;
            }
            if drafts.len() >= MAX_RETURNED_DRAFTS {
                more = true;
                break;
            }
            let occ_entry = seen_counts
                .entry((msg.at, msg.content_hash.clone()))
                .or_insert(0);
            let occ = *occ_entry;
            *occ_entry += 1;

            let scope_tag = session_id.as_deref().unwrap_or("__draft__");
            let composite = format!("{scope_tag}\0{}\0{}\0{occ}", msg.at, msg.content_hash);
            let handle = self.handle_for(&composite)?;

            let content_slice = msg
                .raw
                .get("content")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);

            match restorable_returned_text(content_slice) {
                None => {
                    blocked_handles.insert(handle.clone());
                    drafts.push(json!({
                        "handle": handle,
                        "at": msg.at,
                        "kind": "unsupported",
                        "text": Value::Null,
                    }));
                }
                Some(text) if is_sensitive_returned_text(text) => {
                    blocked_handles.insert(handle.clone());
                    drafts.push(json!({
                        "handle": handle,
                        "at": msg.at,
                        "kind": "sensitive",
                        "text": Value::Null,
                    }));
                }
                Some(text) => {
                    restorable.insert(
                        handle.clone(),
                        RestorableEntry {
                            at: msg.at,
                            content_hash: msg.content_hash.clone(),
                        },
                    );
                    drafts.push(json!({
                        "handle": handle,
                        "at": msg.at,
                        "kind": "text",
                        "text": text,
                    }));
                }
            }
        }

        self.next_revision = self.next_revision.checked_add(1).ok_or(REQUEST_FAILED)?;
        let revision = self.next_revision;
        self.snapshots.insert(
            row_id,
            RowPreviewSnapshot {
                scope,
                session_id,
                revision,
                stale: false,
                restorable,
                blocked_handles,
            },
        );

        Ok(json!({
            "action": "returnedPreview",
            "scope": scope.as_str(),
            "revision": revision,
            "supported": true,
            "drafts": drafts,
            "more": more,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn dismiss(
        &mut self,
        profile: &Path,
        row_id: usize,
        scope: ReturnedScope,
        session_id: Option<String>,
        handle: String,
        at: u64,
        revision: u64,
    ) -> Result<Value, &'static str> {
        let entry = {
            let Some(snapshot) = self.snapshots.get(&row_id) else {
                return Err("conflict");
            };
            if snapshot.stale
                || snapshot.scope != scope
                || snapshot.session_id != session_id
                || snapshot.revision != revision
            {
                return Err("conflict");
            }
            if snapshot.blocked_handles.contains(&handle) {
                return Err(OPERATION_RESTRICTED);
            }
            let Some(entry) = snapshot.restorable.get(&handle) else {
                return Err("conflict");
            };
            if entry.at != at {
                return Err("conflict");
            }
            entry.clone()
        };

        let mut messages = read_returned_messages(profile)?;
        let target_index = messages.iter().position(|msg| {
            msg.session_id == session_id
                && msg.at == entry.at
                && msg.content_hash == entry.content_hash
                && msg
                    .raw
                    .get("content")
                    .and_then(Value::as_array)
                    .and_then(|arr| restorable_returned_text(arr))
                    .is_some_and(|text| !is_sensitive_returned_text(text))
        });

        let Some(idx) = target_index else {
            if let Some(snapshot) = self.snapshots.get_mut(&row_id) {
                snapshot.stale = true;
            }
            return Ok(json!({
                "action": "returnedDismiss",
                "scope": scope.as_str(),
                "handle": handle,
                "at": at,
                "dismissed": false,
            }));
        };

        if storage::probe_profile_dir(profile)?.is_none() {
            return Err(REQUEST_FAILED);
        }
        let Some((_, state_meta)) = storage::probe_rel_entry(profile, &["state"])? else {
            return Err(REQUEST_FAILED);
        };
        if !state_meta.is_dir() {
            return Err(REQUEST_FAILED);
        }
        let returned_path = profile.join("state").join("returned.json");
        storage::assert_safe_regular_or_missing(&returned_path)?;

        messages.remove(idx);
        let raw_messages: Vec<Value> = messages.into_iter().map(|m| m.raw).collect();
        let mut serialized = serde_json::to_string_pretty(&json!({
            "version": 1,
            "messages": raw_messages,
        }))
        .map_err(|_| REQUEST_FAILED)?;
        serialized.push('\n');
        if serialized.len() > MAX_STORE_FILE_BYTES {
            return Err(REQUEST_FAILED);
        }
        storage::write_file_atomic(&returned_path, serialized.as_bytes())?;

        if let Some(snapshot) = self.snapshots.get_mut(&row_id) {
            snapshot.restorable.remove(&handle);
        }

        Ok(json!({
            "action": "returnedDismiss",
            "scope": scope.as_str(),
            "handle": handle,
            "at": at,
            "dismissed": true,
        }))
    }
}

fn parse_scope(value: Option<&Value>) -> Result<ReturnedScope, &'static str> {
    match value.and_then(Value::as_str) {
        Some("session") => Ok(ReturnedScope::Session),
        Some("draft") => Ok(ReturnedScope::Draft),
        _ => Err(INVALID_REQUEST),
    }
}

fn is_valid_returned_handle(handle: &str) -> bool {
    if handle.is_empty() || handle.len() > MAX_HANDLE_CHARS {
        return false;
    }
    let Some(digits) = handle.strip_prefix("rd_") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn parse_returned_request(data: &Value) -> Result<ParsedReturnedRequest, &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    match action {
        "returnedPreview" => {
            assert_allowed_keys(obj, &["action", "scope"])?;
            let scope = parse_scope(obj.get("scope"))?;
            Ok(ParsedReturnedRequest::Preview { scope })
        }
        "returnedDismiss" => {
            assert_allowed_keys(
                obj,
                &["action", "scope", "handle", "at", "revision", "confirmed"],
            )?;
            let scope = parse_scope(obj.get("scope"))?;
            let handle = obj
                .get("handle")
                .and_then(Value::as_str)
                .filter(|s| is_valid_returned_handle(s))
                .ok_or(INVALID_REQUEST)?;
            let at = obj
                .get("at")
                .and_then(storage::json_safe_nonneg_u64)
                .ok_or(INVALID_REQUEST)?;
            let revision = obj
                .get("revision")
                .and_then(storage::json_safe_nonneg_u64)
                .filter(|&r| r >= 1)
                .ok_or(INVALID_REQUEST)?;
            if obj.get("confirmed") != Some(&Value::Bool(true)) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(ParsedReturnedRequest::Dismiss {
                scope,
                handle: handle.to_owned(),
                at,
                revision,
            })
        }
        _ => Err(INVALID_REQUEST),
    }
}

fn resolve_target(
    profile: &Path,
    scope: ReturnedScope,
    session: Option<&str>,
) -> Result<Option<String>, &'static str> {
    match scope {
        ReturnedScope::Draft => {
            if session.is_some() {
                return Err("conflict");
            }
            Ok(None)
        }
        ReturnedScope::Session => {
            let sid = session::resolve_eligible_session(profile, session)?;
            Ok(Some(sid.to_owned()))
        }
    }
}

pub(crate) fn read_returned_messages(
    profile: &Path,
) -> Result<Vec<StoredReturnedMessage>, &'static str> {
    if storage::probe_profile_dir(profile)?.is_none() {
        return Ok(Vec::new());
    }
    let Some(raw) =
        storage::read_safe_json_rel(profile, &["state", "returned.json"], MAX_STORE_FILE_BYTES)?
    else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let list = obj
        .get("messages")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;

    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let rec = item.as_object().ok_or(REQUEST_FAILED)?;
        let session_id = match rec.get("sessionId") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err(REQUEST_FAILED),
        };
        let at = rec
            .get("at")
            .and_then(storage::json_safe_nonneg_u64)
            .ok_or(REQUEST_FAILED)?;
        let content = rec
            .get("content")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?;
        let content_bytes = serde_json::to_vec(content).map_err(|_| REQUEST_FAILED)?;
        let content_hash = sha256_hex(&content_bytes);
        out.push(StoredReturnedMessage {
            raw: item.clone(),
            session_id,
            at,
            content_hash,
        });
    }
    Ok(out)
}

/// Exact parity with `restorableReturnedText` in `src/agent-host/sessions.ts`:
/// only a single plain-text (or slash-command) block within 65,536 UTF-16 code
/// units, non-empty, and free of NUL bytes is restorable. Multi-block, media,
/// or attachment-bearing returned drafts return `None` (`unsupported`).
pub(crate) fn restorable_returned_text(content: &[Value]) -> Option<&str> {
    if content.len() != 1 {
        return None;
    }
    let part = content[0].as_object()?;
    if part.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    if part
        .keys()
        .any(|k| !matches!(k.as_str(), "type" | "text" | "command"))
    {
        return None;
    }
    let text = part.get("text").and_then(Value::as_str)?;
    if trim_js(text).is_empty()
        || text.encode_utf16().count() > MAX_RETURNED_TEXT_UNITS
        || text.contains('\0')
    {
        return None;
    }
    Some(text)
}

pub(crate) fn is_sensitive_returned_text(text: &str) -> bool {
    crate::desktop::files::redact_log_text(text) != text || text.contains(REDACTED)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}
