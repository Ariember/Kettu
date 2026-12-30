//! Pure-Rust send acknowledgement and recovery lifecycle state machine for live desktop sessions.
//!
//! Tracks pending unanswered remote sends (bounded FIFO), idempotency keys, restore/unarchive
//! exclusivity and fallback decisions, confirmation backoff scheduling, and sleep readiness.
//! Network RPCs, timers, and attachment payloads stay in the caller.

use std::collections::{BTreeMap, HashMap};

/// Maximum number of unanswered remote sends retained per client (matches desktop renderer).
pub const MAX_KEPT: usize = 200;

/// Maximum configurable capacity accepted from untrusted callers.
pub const MAX_ALLOWED_KEPT: usize = 10_000;

/// Quick confirmation window before returning the unanswered error to the caller while
/// background confirmation continues.
pub const ACK_GRACE_MS: u32 = 500;

/// Backoff schedule (in ms) for probing `sessions.checkSend` on remote hosts (~30 minutes total).
pub const CONFIRM_WAITS_MS: [u32; 35] = [
    0, 2_000, 5_000, 10_000, 30_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000,
    60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000,
    60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000, 60_000,
];

/// Supported session submission RPC methods managed by send recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMethod {
    Create,
    Prompt,
    Queue,
}

impl SendMethod {
    /// Parses a wire method name into a `SendMethod`.
    pub fn parse(method: &str) -> Result<Self, &'static str> {
        match method {
            "sessions.create" => Ok(Self::Create),
            "sessions.prompt" => Ok(Self::Prompt),
            "sessions.queue" => Ok(Self::Queue),
            _ => Err("Unsupported send recovery method"),
        }
    }
}

/// Returns true when a port error code indicates the host may already have received the send.
pub fn may_have_arrived(code: Option<&str>) -> bool {
    matches!(
        code,
        Some("timeout" | "host_offline" | "host_restarted" | "unavailable")
    )
}

/// Returns true only when an `invalid_params` error explicitly reports `unarchive` as an
/// unknown or unsupported parameter (proving the host rejected the request before dispatch).
pub fn rejects_unarchive(code: Option<&str>, message: Option<&str>) -> bool {
    if code != Some("invalid_params") {
        return false;
    }
    let Some(msg) = message else {
        return false;
    };
    matches_unarchive_rejection(msg)
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn has_word_start_boundary(full: &str, idx: usize) -> bool {
    idx == 0 || !is_word_byte(full.as_bytes()[idx - 1])
}

fn has_word_end_boundary(rest: &str) -> bool {
    rest.as_bytes().first().is_none_or(|&b| !is_word_byte(b))
}

fn strip_ascii_icase<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = s.as_bytes();
    let pbytes = prefix.as_bytes();
    if bytes.len() >= pbytes.len() && bytes[..pbytes.len()].eq_ignore_ascii_case(pbytes) {
        Some(&s[pbytes.len()..])
    } else {
        None
    }
}

fn skip_ws(s: &str) -> &str {
    s.trim_start_matches(is_js_whitespace)
}

fn skip_ws_plus(s: &str) -> Option<&str> {
    let trimmed = skip_ws(s);
    if trimmed.len() < s.len() {
        Some(trimmed)
    } else {
        None
    }
}

fn match_quoted_unarchive(s: &str, allow_curly_open: bool) -> bool {
    let rest = if let Some(after) = s
        .strip_prefix('"')
        .or_else(|| s.strip_prefix('\''))
        .or_else(|| (!allow_curly_open).then(|| s.strip_prefix('`')).flatten())
        .or_else(|| {
            allow_curly_open
                .then(|| s.strip_prefix('\u{201C}'))
                .flatten()
        }) {
        after
    } else {
        s
    };
    let Some(after) = strip_ascii_icase(rest, "unarchive") else {
        return false;
    };
    has_word_end_boundary(after)
}

fn matches_english_prefix_pattern(full: &str, idx: usize) -> bool {
    const ADJECTIVES: [&str; 5] = [
        "unknown",
        "unexpected",
        "unrecognised",
        "unrecognized",
        "unsupported",
    ];
    const NOUNS: [&str; 7] = [
        "parameter",
        "property",
        "argument",
        "option",
        "field",
        "param",
        "key",
    ];
    if !has_word_start_boundary(full, idx) {
        return false;
    }
    let slice = &full[idx..];
    let Some(after_adj) = ADJECTIVES
        .iter()
        .find_map(|word| strip_ascii_icase(slice, word))
    else {
        return false;
    };
    let Some(after_ws) = skip_ws_plus(after_adj) else {
        return false;
    };
    // Direct form: "unknown unarchive" / "unsupported 'unarchive'"
    if match_quoted_unarchive(after_ws, false) {
        return true;
    }
    // Noun form: "unknown field(s) in object: 'unarchive'"
    let Some(after_noun) = NOUNS
        .iter()
        .find_map(|noun| strip_ascii_icase(after_ws, noun))
    else {
        return false;
    };
    let rest = strip_ascii_icase(after_noun, "(s)").unwrap_or(after_noun);
    let rest = strip_ascii_icase(rest, " in object").unwrap_or(rest);
    let rest = skip_ws(rest);
    let rest = rest
        .strip_prefix(':')
        .or_else(|| rest.strip_prefix('='))
        .unwrap_or(rest);
    let rest = skip_ws(rest);
    match_quoted_unarchive(rest, false)
}

fn matches_english_suffix_pattern(full: &str, idx: usize) -> bool {
    const PHRASES: [&str; 5] = [
        "not supported",
        "not recognised",
        "not recognized",
        "unsupported",
        "unknown",
    ];
    if !has_word_start_boundary(full, idx) {
        return false;
    }
    let Some(after_name) = strip_ascii_icase(&full[idx..], "unarchive") else {
        return false;
    };
    if !has_word_end_boundary(after_name) {
        return false;
    }
    let rest = after_name
        .strip_prefix('"')
        .or_else(|| after_name.strip_prefix('\''))
        .or_else(|| after_name.strip_prefix('`'))
        .unwrap_or(after_name);
    let Some(rest) = skip_ws_plus(rest) else {
        return false;
    };
    let rest = strip_ascii_icase(rest, "is")
        .and_then(skip_ws_plus)
        .unwrap_or(rest);
    PHRASES
        .iter()
        .any(|phrase| strip_ascii_icase(rest, phrase).is_some_and(has_word_end_boundary))
}

fn matches_cjk_pattern(slice: &str) -> bool {
    // Matches Chinese unsupported-field diagnostics for `unarchive`.
    const PREFIXES: [&str; 3] = [
        "\u{672A}\u{77E5}",
        "\u{4E0D}\u{652F}\u{6301}",
        "\u{65E0}\u{6CD5}\u{8BC6}\u{522B}",
    ];
    const NOUNS: [&str; 3] = ["\u{5B57}\u{6BB5}", "\u{53C2}\u{6570}", "\u{9009}\u{9879}"];
    let Some(after_prefix) = PREFIXES.iter().find_map(|p| slice.strip_prefix(p)) else {
        return false;
    };
    let rest = after_prefix
        .strip_prefix('\u{7684}')
        .unwrap_or(after_prefix);
    let Some(after_noun) = NOUNS.iter().find_map(|n| rest.strip_prefix(n)) else {
        return false;
    };
    let rest = skip_ws(after_noun);
    let rest = rest
        .strip_prefix(':')
        .or_else(|| rest.strip_prefix('\u{FF1A}'))
        .unwrap_or(rest);
    let rest = skip_ws(rest);
    match_quoted_unarchive(rest, true)
}

fn matches_unarchive_rejection(msg: &str) -> bool {
    for (idx, _) in msg.char_indices() {
        if matches_english_prefix_pattern(msg, idx)
            || matches_english_suffix_pattern(msg, idx)
            || matches_cjk_pattern(&msg[idx..])
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SendKey {
    row: i64,
    scope: String,
    message_fp: String,
    options_fp: String,
}

#[derive(Debug, Clone)]
struct UnansweredEntry {
    attempt_id: u64,
    order_seq: u64,
    row: i64,
    key: SendKey,
    method: SendMethod,
    request_id: String,
    confirmed: bool,
    watching: bool,
    in_grace: bool,
    confirm_index: usize,
}

#[derive(Debug, Clone)]
struct SavedBefore {
    attempt_id: u64,
    row: i64,
    key: SendKey,
    method: SendMethod,
    request_id: String,
    confirmed: bool,
}

#[derive(Debug, Clone)]
struct ActiveSend {
    remote: bool,
    method: SendMethod,
    row: i64,
    restore_token: Option<u64>,
    unarchive_stripped: bool,
    can_fallback_unarchive: bool,
    key: Option<SendKey>,
    request_id: Option<String>,
    before: Option<SavedBefore>,
}

/// Result of registering a new send invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginSendOutcome {
    Busy,
    Local {
        send_id: u64,
    },
    Remote {
        send_id: u64,
        request_id: String,
        reused_attempt_id: Option<u64>,
    },
}

/// Decision made after `prepare(content)` succeeds for a remote send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchReadyStatus {
    SessionClosed,
    AlreadyConfirmed,
    Issue { first: bool, request_id: String },
}

/// Result of committing dispatch readiness for a remote send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchReadyOutcome {
    pub status: DispatchReadyStatus,
    pub abort_attempt_ids: Vec<u64>,
    pub drop_content_attempt_ids: Vec<u64>,
}

/// Action to take before sending one RPC attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestPlan {
    SessionClosed,
    SendOriginal,
    SendPlain,
}

/// Action to take when an RPC attempt throws an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestErrorAction {
    Rethrow,
    RestoreAndRetry,
}

/// Action to take after an explicit session restore completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreCompleteOutcome {
    SessionClosed,
    SendPlain,
}

/// Decision made when a remote send RPC fails outside unarchive fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteFailureAction {
    Throw {
        reinserted_attempt_id: Option<u64>,
    },
    UnansweredNoWatch,
    Watch {
        attempt_id: u64,
        request_id: String,
        first_wait_ms: u32,
        grace_ms: u32,
    },
}

/// Full outcome of handling a remote send failure, including any evicted attempt IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFailureOutcome {
    pub action: RemoteFailureAction,
    pub abort_attempt_ids: Vec<u64>,
    pub drop_content_attempt_ids: Vec<u64>,
}

/// Next step after a `sessions.checkSend` probe completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmCheckOutcome {
    Stop,
    Wait { wait_ms: u32 },
    ConfirmedLate,
    RecoverPrompt,
    RecoverReplay,
}

/// Outcome of finalizing an in-grace recovery result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoverOutcome {
    pub accepted: bool,
    pub abort_attempt_ids: Vec<u64>,
    pub drop_content_attempt_ids: Vec<u64>,
}

/// Attempt IDs whose controllers or staged content should be released by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CleanupIds {
    pub abort_attempt_ids: Vec<u64>,
    pub drop_content_attempt_ids: Vec<u64>,
}

/// Stateful send-recovery coordinator for one live desktop client.
#[derive(Debug)]
pub struct SendRecoveryState {
    max_kept: usize,
    next_send_id: u64,
    next_attempt_id: u64,
    next_restore_token: u64,
    next_order_seq: u64,
    restore_sends: HashMap<i64, u64>,
    unanswered: HashMap<SendKey, UnansweredEntry>,
    order: BTreeMap<u64, SendKey>,
    by_attempt_id: HashMap<u64, SendKey>,
    active_sends: HashMap<u64, ActiveSend>,
}

impl Default for SendRecoveryState {
    fn default() -> Self {
        Self::new()
    }
}

impl SendRecoveryState {
    /// Creates a coordinator using the default desktop capacity (`MAX_KEPT`).
    pub fn new() -> Self {
        Self {
            max_kept: MAX_KEPT,
            next_send_id: 1,
            next_attempt_id: 1,
            next_restore_token: 1,
            next_order_seq: 1,
            restore_sends: HashMap::new(),
            unanswered: HashMap::new(),
            order: BTreeMap::new(),
            by_attempt_id: HashMap::new(),
            active_sends: HashMap::new(),
        }
    }

    /// Creates a coordinator with an explicit bounded unanswered capacity.
    pub fn with_max_kept(max_kept: usize) -> Result<Self, &'static str> {
        if max_kept == 0 || max_kept > MAX_ALLOWED_KEPT {
            return Err("Invalid send recovery capacity");
        }
        let mut state = Self::new();
        state.max_kept = max_kept;
        Ok(state)
    }

    /// True only when no unanswered sends or active restore-capable sends remain.
    pub fn can_sleep(&self) -> bool {
        self.unanswered.is_empty() && self.restore_sends.is_empty()
    }

    /// Stops background confirmation watches and cancels pending restore authorization for `row`.
    /// Unanswered entries stay retained so a later retry still reuses their `requestId`.
    pub fn stop_watching(&mut self, row: i64) -> Vec<u64> {
        self.restore_sends.remove(&row);
        let mut aborted = Vec::new();
        for entry in self.unanswered.values_mut() {
            if entry.row == row {
                entry.watching = false;
                aborted.push(entry.attempt_id);
            }
        }
        aborted
    }

    /// Cancels all watches, clears unanswered history and restore tokens, and returns IDs to clean up.
    pub fn close(&mut self) -> CleanupIds {
        self.restore_sends.clear();
        let mut cleanup = CleanupIds::default();
        for (_, entry) in self.unanswered.drain() {
            cleanup.abort_attempt_ids.push(entry.attempt_id);
            cleanup.drop_content_attempt_ids.push(entry.attempt_id);
        }
        self.order.clear();
        self.by_attempt_id.clear();
        cleanup
    }

    /// Begins a local or remote send, enforcing per-row restore exclusivity and reusing any
    /// matching unanswered send's idempotency key and attempt handle.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_send(
        &mut self,
        remote: bool,
        method: SendMethod,
        row: i64,
        has_restore: bool,
        scope: Option<String>,
        message_fp: Option<String>,
        options_fp: Option<String>,
        candidate_request_id: Option<String>,
    ) -> Result<BeginSendOutcome, &'static str> {
        let remote_parts = if remote {
            let scope = scope.ok_or("Missing remote send scope")?;
            let message_fp = message_fp.ok_or("Missing remote send message fingerprint")?;
            let options_fp = options_fp.ok_or("Missing remote send options fingerprint")?;
            let candidate = candidate_request_id.ok_or("Missing remote request id")?;
            if candidate.trim().is_empty() {
                return Err("Invalid remote request id");
            }
            Some((
                SendKey {
                    row,
                    scope,
                    message_fp,
                    options_fp,
                },
                candidate,
            ))
        } else {
            None
        };

        if has_restore && self.restore_sends.contains_key(&row) {
            return Ok(BeginSendOutcome::Busy);
        }

        let restore_token = if has_restore {
            let token = self.alloc_restore_token();
            self.restore_sends.insert(row, token);
            Some(token)
        } else {
            None
        };

        let send_id = self.alloc_send_id();
        let Some((key, candidate_id)) = remote_parts else {
            self.active_sends.insert(
                send_id,
                ActiveSend {
                    remote: false,
                    method,
                    row,
                    restore_token,
                    unarchive_stripped: false,
                    can_fallback_unarchive: false,
                    key: None,
                    request_id: None,
                    before: None,
                },
            );
            return Ok(BeginSendOutcome::Local { send_id });
        };

        let before = self.unanswered.get(&key).map(|entry| SavedBefore {
            attempt_id: entry.attempt_id,
            row: entry.row,
            key: entry.key.clone(),
            method: entry.method,
            request_id: entry.request_id.clone(),
            confirmed: entry.confirmed,
        });
        let request_id = before
            .as_ref()
            .map_or(candidate_id, |saved| saved.request_id.clone());
        let reused_attempt_id = before.as_ref().map(|saved| saved.attempt_id);

        self.active_sends.insert(
            send_id,
            ActiveSend {
                remote: true,
                method,
                row,
                restore_token,
                unarchive_stripped: false,
                can_fallback_unarchive: false,
                key: Some(key),
                request_id: Some(request_id.clone()),
                before,
            },
        );

        Ok(BeginSendOutcome::Remote {
            send_id,
            request_id,
            reused_attempt_id,
        })
    }

    /// Checks whether a restore-capable send is still authorized to restore and retry.
    pub fn can_restore(&self, send_id: u64, current: bool) -> bool {
        let Some(send) = self.active_sends.get(&send_id) else {
            return false;
        };
        self.is_restore_active(send.row, send.restore_token, current)
    }

    /// Commits dispatch after `prepare(content)` resolves for a remote send.
    pub fn on_dispatch_ready(
        &mut self,
        send_id: u64,
        current: bool,
    ) -> Result<DispatchReadyOutcome, &'static str> {
        let Some(send) = self.active_sends.get(&send_id) else {
            return Err("Unknown send id");
        };
        if !send.remote {
            return Err("Dispatch ready called on local send");
        }
        if !current {
            return Ok(DispatchReadyOutcome {
                status: DispatchReadyStatus::SessionClosed,
                abort_attempt_ids: Vec::new(),
                drop_content_attempt_ids: Vec::new(),
            });
        }

        let key = send.key.clone().ok_or("Missing send key for remote send")?;
        let removed = self.remove_unanswered_by_key(&key);

        let send = self
            .active_sends
            .get_mut(&send_id)
            .ok_or("Unknown send id")?;
        let mut abort_attempt_ids = Vec::new();
        let mut drop_content_attempt_ids = Vec::new();
        if let Some(entry) = removed {
            if let Some(before) = send.before.as_mut()
                && before.attempt_id == entry.attempt_id
            {
                before.confirmed = entry.confirmed;
            }
            abort_attempt_ids.push(entry.attempt_id);
            drop_content_attempt_ids.push(entry.attempt_id);
        }

        if send.before.as_ref().is_some_and(|b| b.confirmed) && send.method == SendMethod::Prompt {
            return Ok(DispatchReadyOutcome {
                status: DispatchReadyStatus::AlreadyConfirmed,
                abort_attempt_ids,
                drop_content_attempt_ids,
            });
        }

        let first = send.before.is_none();
        let request_id = send
            .request_id
            .clone()
            .ok_or("Missing request id for remote send")?;
        Ok(DispatchReadyOutcome {
            status: DispatchReadyStatus::Issue { first, request_id },
            abort_attempt_ids,
            drop_content_attempt_ids,
        })
    }

    /// Determines whether an RPC attempt should abort as closed, strip `unarchive`, or send as-is.
    pub fn plan_request(
        &mut self,
        send_id: u64,
        first: bool,
        has_unarchive: bool,
        current: bool,
    ) -> RequestPlan {
        let Some((row, restore_token, unarchive_stripped, method)) =
            self.active_sends.get(&send_id).map(|send| {
                (
                    send.row,
                    send.restore_token,
                    send.unarchive_stripped,
                    send.method,
                )
            })
        else {
            return RequestPlan::SessionClosed;
        };

        let restore_ok =
            restore_token.is_none() || self.is_restore_active(row, restore_token, current);
        let Some(send) = self.active_sends.get_mut(&send_id) else {
            return RequestPlan::SessionClosed;
        };
        if !restore_ok {
            send.can_fallback_unarchive = false;
            return RequestPlan::SessionClosed;
        }
        if unarchive_stripped {
            send.can_fallback_unarchive = false;
            return RequestPlan::SendPlain;
        }
        send.can_fallback_unarchive =
            first && restore_token.is_some() && method != SendMethod::Create && has_unarchive;
        RequestPlan::SendOriginal
    }

    /// Decides whether an RPC failure should trigger explicit unarchive restore before retrying.
    pub fn on_request_error(
        &mut self,
        send_id: u64,
        error_code: Option<&str>,
        error_message: Option<&str>,
        current: bool,
    ) -> RequestErrorAction {
        let Some((eligible, row, restore_token)) =
            self.active_sends.get_mut(&send_id).map(|send| {
                let eligible = send.can_fallback_unarchive;
                send.can_fallback_unarchive = false;
                (eligible, send.row, send.restore_token)
            })
        else {
            return RequestErrorAction::Rethrow;
        };

        if eligible
            && rejects_unarchive(error_code, error_message)
            && self.is_restore_active(row, restore_token, current)
        {
            RequestErrorAction::RestoreAndRetry
        } else {
            RequestErrorAction::Rethrow
        }
    }

    /// Verifies restore authorization after the restore callback resolves and switches the send
    /// to plain (no-`unarchive`) parameters for the retry and any subsequent recovery replay.
    pub fn on_restore_complete(&mut self, send_id: u64, current: bool) -> RestoreCompleteOutcome {
        let Some((row, restore_token)) = self
            .active_sends
            .get(&send_id)
            .map(|send| (send.row, send.restore_token))
        else {
            return RestoreCompleteOutcome::SessionClosed;
        };
        if !self.is_restore_active(row, restore_token, current) {
            return RestoreCompleteOutcome::SessionClosed;
        }
        if let Some(send) = self.active_sends.get_mut(&send_id) {
            send.unarchive_stripped = true;
            send.can_fallback_unarchive = false;
        }
        RestoreCompleteOutcome::SendPlain
    }

    /// Classifies a remote RPC failure: permanent error (optionally re-storing `before`),
    /// unanswered without watch (`!current`), or unanswered with confirmation watch + grace window.
    pub fn on_remote_failure(
        &mut self,
        send_id: u64,
        error_code: Option<&str>,
        error_message: Option<&str>,
        is_preview_error: bool,
        current: bool,
    ) -> Result<RemoteFailureOutcome, &'static str> {
        let Some(send) = self.active_sends.get(&send_id) else {
            return Err("Unknown send id");
        };
        if !send.remote {
            return Err("Remote failure called on local send");
        }

        if !may_have_arrived(error_code) {
            let preserve_before = send.before.is_some()
                && current
                && ((is_preview_error && error_code == Some("agent_unavailable"))
                    || rejects_unarchive(error_code, error_message));
            if preserve_before {
                let saved = self
                    .active_sends
                    .get_mut(&send_id)
                    .and_then(|s| s.before.take())
                    .ok_or("Missing prior send state")?;
                let reinserted_id = saved.attempt_id;
                let order_seq = self.alloc_order_seq();
                let entry = UnansweredEntry {
                    attempt_id: saved.attempt_id,
                    order_seq,
                    row: saved.row,
                    key: saved.key,
                    method: saved.method,
                    request_id: saved.request_id,
                    confirmed: saved.confirmed,
                    watching: false,
                    in_grace: false,
                    confirm_index: CONFIRM_WAITS_MS.len(),
                };
                let cleanup = self.insert_unanswered(entry);
                return Ok(RemoteFailureOutcome {
                    action: RemoteFailureAction::Throw {
                        reinserted_attempt_id: Some(reinserted_id),
                    },
                    abort_attempt_ids: cleanup.abort_attempt_ids,
                    drop_content_attempt_ids: cleanup.drop_content_attempt_ids,
                });
            }
            return Ok(RemoteFailureOutcome {
                action: RemoteFailureAction::Throw {
                    reinserted_attempt_id: None,
                },
                abort_attempt_ids: Vec::new(),
                drop_content_attempt_ids: Vec::new(),
            });
        }

        if !current {
            return Ok(RemoteFailureOutcome {
                action: RemoteFailureAction::UnansweredNoWatch,
                abort_attempt_ids: Vec::new(),
                drop_content_attempt_ids: Vec::new(),
            });
        }

        let row = send.row;
        let method = send.method;
        let key = send.key.clone().ok_or("Missing send key for remote send")?;
        let request_id = send
            .request_id
            .clone()
            .ok_or("Missing request id for remote send")?;
        let confirmed = send.before.as_ref().is_some_and(|b| b.confirmed);

        let attempt_id = self.alloc_attempt_id();
        let order_seq = self.alloc_order_seq();
        let entry = UnansweredEntry {
            attempt_id,
            order_seq,
            row,
            key,
            method,
            request_id: request_id.clone(),
            confirmed,
            watching: true,
            in_grace: true,
            confirm_index: 0,
        };
        let cleanup = self.insert_unanswered(entry);

        Ok(RemoteFailureOutcome {
            action: RemoteFailureAction::Watch {
                attempt_id,
                request_id,
                first_wait_ms: CONFIRM_WAITS_MS[0],
                grace_ms: ACK_GRACE_MS,
            },
            abort_attempt_ids: cleanup.abort_attempt_ids,
            drop_content_attempt_ids: cleanup.drop_content_attempt_ids,
        })
    }

    /// Checks whether a background confirmation loop may issue its next `sessions.checkSend` RPC.
    pub fn can_check_confirm(&mut self, attempt_id: u64, current: bool) -> bool {
        let Some(entry) = self.get_unanswered_mut_by_attempt(attempt_id) else {
            return false;
        };
        if !current || !entry.watching {
            entry.watching = false;
            return false;
        }
        true
    }

    /// Advances the confirmation schedule after one `sessions.checkSend` probe returns or fails.
    pub fn on_confirm_check(
        &mut self,
        attempt_id: u64,
        sent: bool,
        error_code: Option<&str>,
        current: bool,
    ) -> ConfirmCheckOutcome {
        let Some(entry) = self.get_unanswered_mut_by_attempt(attempt_id) else {
            return ConfirmCheckOutcome::Stop;
        };
        if !entry.watching || !current {
            entry.watching = false;
            return ConfirmCheckOutcome::Stop;
        }
        if error_code == Some("unknown_method") {
            entry.watching = false;
            return ConfirmCheckOutcome::Stop;
        }
        if error_code.is_none() && sent {
            entry.confirmed = true;
            if !entry.in_grace {
                entry.watching = false;
                return ConfirmCheckOutcome::ConfirmedLate;
            }
            return match entry.method {
                SendMethod::Prompt => ConfirmCheckOutcome::RecoverPrompt,
                SendMethod::Create | SendMethod::Queue => ConfirmCheckOutcome::RecoverReplay,
            };
        }
        entry.confirm_index = entry.confirm_index.saturating_add(1);
        if let Some(&wait_ms) = CONFIRM_WAITS_MS.get(entry.confirm_index) {
            ConfirmCheckOutcome::Wait { wait_ms }
        } else {
            entry.watching = false;
            ConfirmCheckOutcome::Stop
        }
    }

    /// Closes the in-submit grace window while keeping unconfirmed background probes running.
    pub fn on_grace_expired(&mut self, attempt_id: u64) {
        if let Some(entry) = self.get_unanswered_mut_by_attempt(attempt_id) {
            entry.in_grace = false;
            if entry.confirmed {
                entry.watching = false;
            }
        }
    }

    /// Finalizes a recovered answer if the attempt is still active, forgetting it from `unanswered`.
    pub fn on_recovered(&mut self, attempt_id: u64, current: bool) -> RecoverOutcome {
        if !current {
            return RecoverOutcome {
                accepted: false,
                abort_attempt_ids: Vec::new(),
                drop_content_attempt_ids: Vec::new(),
            };
        }
        let Some(key) = self.by_attempt_id.get(&attempt_id).cloned() else {
            return RecoverOutcome {
                accepted: false,
                abort_attempt_ids: Vec::new(),
                drop_content_attempt_ids: Vec::new(),
            };
        };
        let still_active = self
            .unanswered
            .get(&key)
            .is_some_and(|entry| entry.attempt_id == attempt_id && entry.watching);
        if !still_active {
            return RecoverOutcome {
                accepted: false,
                abort_attempt_ids: Vec::new(),
                drop_content_attempt_ids: Vec::new(),
            };
        }
        let _ = self.remove_unanswered_by_key(&key);
        RecoverOutcome {
            accepted: true,
            abort_attempt_ids: vec![attempt_id],
            drop_content_attempt_ids: vec![attempt_id],
        }
    }

    /// Releases per-send state and restores sleep eligibility once a `send()` call settles.
    pub fn finish_send(&mut self, send_id: u64) {
        if let Some(send) = self.active_sends.remove(&send_id)
            && let Some(token) = send.restore_token
            && self.restore_sends.get(&send.row).copied() == Some(token)
        {
            self.restore_sends.remove(&send.row);
        }
    }

    fn is_restore_active(&self, row: i64, restore_token: Option<u64>, current: bool) -> bool {
        current && restore_token.is_some_and(|token| self.restore_sends.get(&row) == Some(&token))
    }

    fn alloc_send_id(&mut self) -> u64 {
        let id = self.next_send_id;
        self.next_send_id = self.next_send_id.saturating_add(1);
        id
    }

    fn alloc_attempt_id(&mut self) -> u64 {
        let id = self.next_attempt_id;
        self.next_attempt_id = self.next_attempt_id.saturating_add(1);
        id
    }

    fn alloc_restore_token(&mut self) -> u64 {
        let token = self.next_restore_token;
        self.next_restore_token = self.next_restore_token.saturating_add(1);
        token
    }

    fn alloc_order_seq(&mut self) -> u64 {
        let seq = self.next_order_seq;
        self.next_order_seq = self.next_order_seq.saturating_add(1);
        seq
    }

    fn get_unanswered_mut_by_attempt(&mut self, attempt_id: u64) -> Option<&mut UnansweredEntry> {
        let key = self.by_attempt_id.get(&attempt_id)?;
        let entry = self.unanswered.get_mut(key)?;
        if entry.attempt_id == attempt_id {
            Some(entry)
        } else {
            None
        }
    }

    fn remove_unanswered_by_key(&mut self, key: &SendKey) -> Option<UnansweredEntry> {
        let entry = self.unanswered.remove(key)?;
        self.order.remove(&entry.order_seq);
        if self.by_attempt_id.get(&entry.attempt_id) == Some(key) {
            self.by_attempt_id.remove(&entry.attempt_id);
        }
        Some(entry)
    }

    fn insert_unanswered(&mut self, entry: UnansweredEntry) -> CleanupIds {
        let mut cleanup = CleanupIds::default();
        if let Some(replaced) = self.remove_unanswered_by_key(&entry.key) {
            cleanup.abort_attempt_ids.push(replaced.attempt_id);
            cleanup.drop_content_attempt_ids.push(replaced.attempt_id);
        }
        self.order.insert(entry.order_seq, entry.key.clone());
        self.by_attempt_id
            .insert(entry.attempt_id, entry.key.clone());
        self.unanswered.insert(entry.key.clone(), entry);

        while self.unanswered.len() > self.max_kept {
            let Some((_, oldest_key)) = self.order.pop_first() else {
                break;
            };
            if let Some(evicted) = self.unanswered.remove(&oldest_key) {
                if self.by_attempt_id.get(&evicted.attempt_id) == Some(&oldest_key) {
                    self.by_attempt_id.remove(&evicted.attempt_id);
                }
                cleanup.abort_attempt_ids.push(evicted.attempt_id);
                cleanup.drop_content_attempt_ids.push(evicted.attempt_id);
            }
        }
        cleanup
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin_remote(
        state: &mut SendRecoveryState,
        method: SendMethod,
        row: i64,
        scope: &str,
        msg: &str,
        opts: &str,
        req_id: &str,
        has_restore: bool,
    ) -> BeginSendOutcome {
        state
            .begin_send(
                true,
                method,
                row,
                has_restore,
                Some(scope.to_string()),
                Some(msg.to_string()),
                Some(opts.to_string()),
                Some(req_id.to_string()),
            )
            .unwrap()
    }

    #[test]
    fn classifies_unarchive_rejections_precisely() {
        for msg in [
            r#"Unknown field "unarchive""#,
            "unexpected parameter(s) in object: `unarchive`",
            "Unrecognized key = 'unarchive'",
            "Unsupported option unarchive",
            "unrecognised property unarchive",
            "unknown unarchive",
            "error: unknown argument: unarchive",
            "`unarchive` is not supported",
            "unarchive is not recognised",
            "unarchive is not recognized",
            "unarchive unsupported",
            "unarchive unknown",
            "\u{672A}\u{77E5}\u{5B57}\u{6BB5}\u{FF1A}\u{201C}unarchive",
            "\u{4E0D}\u{652F}\u{6301}\u{7684}\u{53C2}\u{6570}: unarchive",
            "\u{65E0}\u{6CD5}\u{8BC6}\u{522B}\u{9009}\u{9879} 'unarchive'",
        ] {
            assert!(
                rejects_unarchive(Some("invalid_params"), Some(msg)),
                "expected match for: {msg}"
            );
        }

        for (code, msg) in [
            ("restricted", "Session is archived"),
            ("invalid_params", "unarchive is not allowed in this session"),
            ("invalid_params", "unarchive must be a boolean"),
            ("invalid_params", "Unknown field requestId"),
            ("invalid_params", "Unknown field unarchived"),
            ("invalid_params", "myunknown field unarchive"),
            ("timeout", "Unknown field unarchive"),
            ("internal", r#"Unknown field "unarchive""#),
        ] {
            assert!(
                !rejects_unarchive(Some(code), Some(msg)),
                "expected no match for ({code}, {msg})"
            );
        }
        assert!(!rejects_unarchive(None, Some("Unknown field unarchive")));
        assert!(!rejects_unarchive(Some("invalid_params"), None));
    }

    #[test]
    fn classifies_may_have_arrived_codes() {
        for code in ["timeout", "host_offline", "host_restarted", "unavailable"] {
            assert!(may_have_arrived(Some(code)));
        }
        for code in ["invalid_params", "restricted", "agent_unavailable", "busy"] {
            assert!(!may_have_arrived(Some(code)));
        }
        assert!(!may_have_arrived(None));
    }

    #[test]
    fn enforces_restore_exclusivity_cancellation_and_sleep_state() {
        let mut state = SendRecoveryState::new();
        assert!(state.can_sleep());

        let BeginSendOutcome::Local { send_id } = state
            .begin_send(false, SendMethod::Prompt, 1, true, None, None, None, None)
            .unwrap()
        else {
            panic!("expected local send");
        };
        assert!(!state.can_sleep());
        assert!(state.can_restore(send_id, true));
        assert!(!state.can_restore(send_id, false));

        // Second restore-capable send on the same row is rejected as busy.
        assert_eq!(
            state
                .begin_send(false, SendMethod::Queue, 1, true, None, None, None, None)
                .unwrap(),
            BeginSendOutcome::Busy
        );

        // First call with unarchive=true is eligible for fallback on rejects_unarchive.
        assert_eq!(
            state.plan_request(send_id, true, true, true),
            RequestPlan::SendOriginal
        );
        assert_eq!(
            state.on_request_error(
                send_id,
                Some("invalid_params"),
                Some(r#"Unknown field "unarchive""#),
                true,
            ),
            RequestErrorAction::RestoreAndRetry
        );

        // Detach during restore cancels restore authorization and makes post-restore fail closed.
        assert!(state.stop_watching(1).is_empty());
        assert!(!state.can_restore(send_id, true));
        assert_eq!(
            state.on_restore_complete(send_id, true),
            RestoreCompleteOutcome::SessionClosed
        );

        state.finish_send(send_id);
        assert!(state.can_sleep());
    }

    #[test]
    fn restores_unarchive_once_and_reuses_plain_params_on_recovery_replay() {
        let mut state = SendRecoveryState::new();
        let BeginSendOutcome::Remote {
            send_id,
            request_id,
            reused_attempt_id,
        } = begin_remote(
            &mut state,
            SendMethod::Queue,
            2,
            "sess-1",
            "msg-fp",
            "opt-fp",
            "req-1",
            true,
        )
        else {
            panic!("expected remote send");
        };
        assert_eq!(request_id, "req-1");
        assert_eq!(reused_attempt_id, None);

        let dispatch = state.on_dispatch_ready(send_id, true).unwrap();
        assert_eq!(
            dispatch.status,
            DispatchReadyStatus::Issue {
                first: true,
                request_id: "req-1".to_string(),
            }
        );
        assert_eq!(
            state.plan_request(send_id, true, true, true),
            RequestPlan::SendOriginal
        );
        assert_eq!(
            state.on_request_error(
                send_id,
                Some("invalid_params"),
                Some(r#"Unknown field "unarchive""#),
                true,
            ),
            RequestErrorAction::RestoreAndRetry
        );
        assert_eq!(
            state.on_restore_complete(send_id, true),
            RestoreCompleteOutcome::SendPlain
        );

        // Post-restore RPC times out -> enters watch -> checkSend confirms -> replay uses plain.
        let failure = state
            .on_remote_failure(send_id, Some("timeout"), Some("Timed out"), false, true)
            .unwrap();
        let RemoteFailureAction::Watch {
            attempt_id,
            first_wait_ms,
            grace_ms,
            ..
        } = failure.action
        else {
            panic!("expected watch");
        };
        assert_eq!(first_wait_ms, 0);
        assert_eq!(grace_ms, ACK_GRACE_MS);
        assert!(state.can_check_confirm(attempt_id, true));
        assert_eq!(
            state.on_confirm_check(attempt_id, true, None, true),
            ConfirmCheckOutcome::RecoverReplay
        );
        assert_eq!(
            state.plan_request(send_id, false, true, true),
            RequestPlan::SendPlain
        );

        let recovered = state.on_recovered(attempt_id, true);
        assert!(recovered.accepted);
        assert_eq!(recovered.abort_attempt_ids, vec![attempt_id]);
        assert_eq!(recovered.drop_content_attempt_ids, vec![attempt_id]);
        state.finish_send(send_id);
        assert!(state.can_sleep());
    }

    #[test]
    fn preserves_before_on_permanent_pre_dispatch_errors_and_reuses_request_id() {
        let mut state = SendRecoveryState::new();
        // First send times out and host lacks checkSend.
        let BeginSendOutcome::Remote { send_id: s1, .. } = begin_remote(
            &mut state,
            SendMethod::Prompt,
            1,
            "sess-1",
            "m1",
            "o1",
            "req-orig",
            true,
        ) else {
            panic!("expected remote");
        };
        let _ = state.on_dispatch_ready(s1, true).unwrap();
        let fail1 = state
            .on_remote_failure(
                s1,
                Some("timeout"),
                Some("Unknown field unarchive"),
                false,
                true,
            )
            .unwrap();
        let RemoteFailureAction::Watch { attempt_id: a1, .. } = fail1.action else {
            panic!("expected watch");
        };
        assert_eq!(
            state.on_confirm_check(a1, false, Some("unknown_method"), true),
            ConfirmCheckOutcome::Stop
        );
        state.on_grace_expired(a1);
        state.finish_send(s1);
        assert!(!state.can_sleep());

        // Retry gets invalid_params for unarchive: must NOT restore (first=false) and must
        // re-insert the original unanswered entry so req-orig stays reserved.
        let BeginSendOutcome::Remote {
            send_id: s2,
            request_id: r2,
            reused_attempt_id,
        } = begin_remote(
            &mut state,
            SendMethod::Prompt,
            1,
            "sess-1",
            "m1",
            "o1",
            "req-fresh",
            true,
        )
        else {
            panic!("expected remote");
        };
        assert_eq!(r2, "req-orig");
        assert_eq!(reused_attempt_id, Some(a1));

        let d2 = state.on_dispatch_ready(s2, true).unwrap();
        assert_eq!(
            d2.status,
            DispatchReadyStatus::Issue {
                first: false,
                request_id: "req-orig".to_string(),
            }
        );
        assert_eq!(
            state.plan_request(s2, false, true, true),
            RequestPlan::SendOriginal
        );
        assert_eq!(
            state.on_request_error(
                s2,
                Some("invalid_params"),
                Some(r#"Unknown field "unarchive""#),
                true,
            ),
            RequestErrorAction::Rethrow
        );
        let fail2 = state
            .on_remote_failure(
                s2,
                Some("invalid_params"),
                Some(r#"Unknown field "unarchive""#),
                false,
                true,
            )
            .unwrap();
        assert_eq!(
            fail2.action,
            RemoteFailureAction::Throw {
                reinserted_attempt_id: Some(a1),
            }
        );
        state.finish_send(s2);
        assert!(!state.can_sleep());

        // Third retry gets agent_unavailable PreviewError: still keeps a1 / req-orig.
        let BeginSendOutcome::Remote {
            send_id: s3,
            request_id: r3,
            reused_attempt_id: reused3,
        } = begin_remote(
            &mut state,
            SendMethod::Prompt,
            1,
            "sess-1",
            "m1",
            "o1",
            "req-fresh-2",
            false,
        )
        else {
            panic!("expected remote");
        };
        assert_eq!(r3, "req-orig");
        assert_eq!(reused3, Some(a1));
        let _ = state.on_dispatch_ready(s3, true).unwrap();
        let fail3 = state
            .on_remote_failure(s3, Some("agent_unavailable"), None, true, true)
            .unwrap();
        assert_eq!(
            fail3.action,
            RemoteFailureAction::Throw {
                reinserted_attempt_id: Some(a1),
            }
        );
        state.finish_send(s3);
        assert!(!state.can_sleep());
    }

    #[test]
    fn late_confirmation_short_circuits_prompt_retry_and_respects_backoff_and_eviction() {
        let mut state = SendRecoveryState::with_max_kept(2).unwrap();
        let BeginSendOutcome::Remote { send_id: s1, .. } = begin_remote(
            &mut state,
            SendMethod::Prompt,
            1,
            "sess-1",
            "m1",
            "o1",
            "req-1",
            false,
        ) else {
            panic!("expected remote");
        };
        let _ = state.on_dispatch_ready(s1, true).unwrap();
        let f1 = state
            .on_remote_failure(s1, Some("timeout"), None, false, true)
            .unwrap();
        let RemoteFailureAction::Watch { attempt_id: a1, .. } = f1.action else {
            panic!("expected watch");
        };

        // First probe says not yet sent, second fails transiently, then grace expires.
        assert_eq!(
            state.on_confirm_check(a1, false, None, true),
            ConfirmCheckOutcome::Wait { wait_ms: 2_000 }
        );
        state.on_grace_expired(a1);
        state.finish_send(s1);
        assert_eq!(
            state.on_confirm_check(a1, false, Some("host_offline"), true),
            ConfirmCheckOutcome::Wait { wait_ms: 5_000 }
        );
        // Background probe later confirms arrival.
        assert_eq!(
            state.on_confirm_check(a1, true, None, true),
            ConfirmCheckOutcome::ConfirmedLate
        );

        // Retrying the confirmed prompt succeeds without re-issuing the RPC.
        let BeginSendOutcome::Remote { send_id: s2, .. } = begin_remote(
            &mut state,
            SendMethod::Prompt,
            1,
            "sess-1",
            "m1",
            "o1",
            "req-new",
            false,
        ) else {
            panic!("expected remote");
        };
        let d2 = state.on_dispatch_ready(s2, true).unwrap();
        assert_eq!(d2.status, DispatchReadyStatus::AlreadyConfirmed);
        assert_eq!(d2.drop_content_attempt_ids, vec![a1]);
        state.finish_send(s2);
        assert!(state.can_sleep());

        // FIFO eviction enforces max_kept = 2.
        let mut ids = Vec::new();
        for idx in 0..3 {
            let BeginSendOutcome::Remote { send_id, .. } = begin_remote(
                &mut state,
                SendMethod::Queue,
                1,
                "sess-1",
                &format!("msg-{idx}"),
                "opt",
                &format!("req-{idx}"),
                false,
            ) else {
                panic!("expected remote");
            };
            let _ = state.on_dispatch_ready(send_id, true).unwrap();
            let fail = state
                .on_remote_failure(send_id, Some("host_restarted"), None, false, true)
                .unwrap();
            let RemoteFailureAction::Watch { attempt_id, .. } = fail.action else {
                panic!("expected watch");
            };
            ids.push((
                attempt_id,
                fail.abort_attempt_ids,
                fail.drop_content_attempt_ids,
            ));
            state.finish_send(send_id);
        }
        assert!(ids[0].1.is_empty());
        assert!(ids[1].1.is_empty());
        assert_eq!(ids[2].1, vec![ids[0].0]);
        assert_eq!(ids[2].2, vec![ids[0].0]);

        // stop_watching stops probes for row 1 while retaining unanswered entries until close().
        let stopped = state.stop_watching(1);
        assert_eq!(stopped.len(), 2);
        assert!(!state.can_sleep());
        assert!(!state.can_check_confirm(ids[1].0, true));
        assert!(!state.on_recovered(ids[2].0, true).accepted);

        let closed = state.close();
        assert_eq!(closed.drop_content_attempt_ids.len(), 2);
        assert!(state.can_sleep());
    }

    #[test]
    fn exhausts_confirm_schedule_after_exact_probe_count() {
        let mut state = SendRecoveryState::new();
        let BeginSendOutcome::Remote { send_id, .. } = begin_remote(
            &mut state,
            SendMethod::Create,
            0,
            "sessions.create",
            "m",
            "o",
            "req-c",
            false,
        ) else {
            panic!("expected remote");
        };
        let _ = state.on_dispatch_ready(send_id, true).unwrap();
        let fail = state
            .on_remote_failure(send_id, Some("unavailable"), None, false, true)
            .unwrap();
        let RemoteFailureAction::Watch { attempt_id, .. } = fail.action else {
            panic!("expected watch");
        };

        let mut waits = vec![0u32];
        loop {
            match state.on_confirm_check(attempt_id, false, None, true) {
                ConfirmCheckOutcome::Wait { wait_ms } => waits.push(wait_ms),
                ConfirmCheckOutcome::Stop => break,
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
        assert_eq!(waits.as_slice(), &CONFIRM_WAITS_MS);
    }
}
