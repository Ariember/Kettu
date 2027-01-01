//! Inbound native desktop Noise `IK` and explicit pairing `IKpsk1` responder,
//! host identity loader, pairing invitation/confirmation/expiry state machine,
//! and paired device persistence.
//!
//! Interoperable with `src/remote-host/server.ts`, `src/remote-host/devices.ts`,
//! `src/remote-host/pairing.ts`, `src/host-services/remote-identity.ts`,
//! `src/shared/remote/pairing.ts`, and `native/desktop/preview/live-hosting.ts`.
//!
//! Security invariants:
//! - Uses `crate::transport::channel` (`HandshakeResponder`, `ResponderConfig`, `StaticKeypair`)
//!   exclusively for Noise cryptography; no custom crypto and no outbound dialing.
//! - Never dials relays, never accepts discovery handshakes, never advertises
//!   remote browser capability (`browser` feature stripped).
//! - Fails closed on missing/corrupt/undecryptable/newer-schema files, symlinks/reparse points,
//!   unknown keys, `data` role from unpaired peers, and cross-account peers.
//! - Releases pairing claims unconditionally on `Attempt` drop so read timeouts never leak slots.
//! - Never writes secrets, keys, or pairing links to logs or `Debug` output.

mod devices;
mod identity;
mod link;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};

use crate::desktop::account::vault::{zero_bytes, zero_string};
use crate::transport::channel::{
    ChannelConfig, DISCOVER_PROLOGUE, FramedChannel, HANDSHAKE_HASH_LEN, HandshakeResponder,
    KEY_LEN, MAX_NOISE_MESSAGE, PSK_LEN, Psk, ResponderConfig, StaticKeypair,
};
use crate::transport::session::protocol::{
    BROWSER_FEATURE, MAX_CLIENT_FIELD, MAX_FEATURES, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION,
};

use super::fs_safe::{
    AUTH_REQUIRED, CONFLICT, HOST_START_FAILED, INVALID_REQUEST, NOT_FOUND, OPERATION_RESTRICTED,
    REQUEST_FAILED, UNEXPECTED_FIELD, now_unix_ms,
};
use super::parse::{
    DirectAddress, DirectStatus, MAX_LABEL_CHARS, MAX_PLATFORM_CHARS, is_device_model,
    json_safe_u64, normalize_device_name, parse_direct_status, require_positive_int, sanitize_str,
    utf16_len,
};
use super::relay::Route;
use super::store::{MAX_DEVICES_SHOWN, other_account};

use devices::{
    NewPairedDevice, current_host_account, is_account_id, is_direct_web_enabled,
    load_device_store_strict, note_device_connected, persist_paired_device,
};
use identity::load_or_create_host_identity;
use link::{DirectBrowserLink, direct_browser_links, pairing_link, pairing_verification_code};

/// How long a pairing code stays open (5 minutes, matching `PAIRING_TTL_MS`).
const PAIRING_TTL_MS: i64 = 5 * 60_000;
/// Failed IKpsk1 handshakes that void an open code (`PAIRING_ATTEMPTS`).
const PAIRING_ATTEMPTS: u32 = 5;
/// Time allowed from accepted handshake to hello (`HELLO_TIMEOUT_MS`).
const HELLO_TIMEOUT_MS: i64 = 10_000;
/// Random bytes for per-attempt pairing confirmation ids (`ATTEMPT_BYTES`).
const ATTEMPT_ID_BYTES: usize = 16;
/// Maximum retained terminal attempt outcomes for late `Attempt::hello` polls.
const MAX_TERMINAL_OUTCOMES: usize = 32;

const AGENT_UNAVAILABLE: &str = "agent_unavailable";

/// Authenticated inbound remote peer returned after Noise handshake and `hello` authorization.
#[derive(Clone, PartialEq, Eq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    public_key: [u8; KEY_LEN],
    kind: String,
    platform: String,
    model: String,
    account: Option<String>,
    protocol: u32,
    data_role: bool,
    features: Vec<String>,
}

impl Peer {
    /// Returns the negotiated remote channel protocol version.
    pub const fn protocol(&self) -> u32 {
        self.protocol
    }

    /// Returns `true` when this peer authenticated for the `data` lane role.
    pub const fn is_data(&self) -> bool {
        self.data_role
    }

    /// Returns validated capability feature flags advertised in `hello.features`.
    #[cfg(test)]
    pub fn features(&self) -> &[String] {
        &self.features
    }
}

impl fmt::Debug for Peer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Peer")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("platform", &self.platform)
            .field("protocol", &self.protocol)
            .field("data_role", &self.data_role)
            .field("has_account", &self.account.is_some())
            .finish()
    }
}

/// Thread-safe inbound direct-only pairing and device authorization coordinator.
#[derive(Clone)]
pub struct Pairing {
    inner: Arc<PairingInner>,
}

impl fmt::Debug for Pairing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pairing")
            .field("plain_text_key", &self.inner.plain_text_key)
            .finish()
    }
}

struct PairingInner {
    profile: PathBuf,
    static_key: StaticKeypair,
    plain_text_key: bool,
    // Lock ordering invariant: always acquire `store_lock` before `state` if both are needed.
    store_lock: Mutex<()>,
    state: Mutex<PairingStateMachine>,
    #[cfg(test)]
    now_override: Mutex<Option<i64>>,
    #[cfg(test)]
    ttl_override_ms: Mutex<Option<i64>>,
}

impl PairingInner {
    fn now_ms(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = *self
            .now_override
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            return now;
        }
        now_unix_ms()
    }

    fn ttl_ms(&self) -> i64 {
        #[cfg(test)]
        if let Some(ttl) = *self
            .ttl_override_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            return ttl;
        }
        PAIRING_TTL_MS
    }
}

impl Pairing {
    /// Initializes inbound pairing for `profile` while the direct listener is active.
    ///
    /// Loads `<profile>/remote/identity.json` securely via OS encryption (DPAPI on Windows).
    /// Generating and persisting a new identity key is permitted only when neither an existing
    /// `remote/identity.json` nor any existing paired devices exist on disk.
    pub fn new(profile: &Path) -> Result<Self, &'static str> {
        load_device_store_strict(profile)?;
        let loaded = load_or_create_host_identity(profile)?;
        let pair = Self::from_loaded(profile, loaded);
        // A delayed owner answer from the previous listener must never match a
        // fresh invitation after a restart or an interface change.
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
        let base = u64::from_le_bytes(bytes) & ((1 << 52) - 1);
        pair.inner
            .state
            .lock()
            .map_err(|_| REQUEST_FAILED)?
            .next_code_id = base;
        Ok(pair)
    }

    fn from_loaded(profile: &Path, loaded: identity::HostIdentity) -> Self {
        Self {
            inner: Arc::new(PairingInner {
                profile: profile.to_path_buf(),
                static_key: loaded.static_key,
                plain_text_key: loaded.plain_text,
                store_lock: Mutex::new(()),
                state: Mutex::new(PairingStateMachine::default()),
                #[cfg(test)]
                now_override: Mutex::new(None),
                #[cfg(test)]
                ttl_override_ms: Mutex::new(None),
            }),
        }
    }

    /// Returns the host's 32-byte X25519 static public key.
    #[cfg(test)]
    pub fn public_key(&self) -> [u8; 32] {
        *self.inner.static_key.public_key()
    }

    /// Returns `true` when the loaded `remote/identity.json` key was stored without OS encryption.
    pub fn plain_text_key(&self) -> bool {
        self.inner.plain_text_key
    }

    /// Processes an unframed Noise handshake message 1 (`IK` for paired/removed devices, or
    /// `IKpsk1` for an active pairing invite) and returns unframed message 2, the transport
    /// `FramedChannel`, and a `Send` `Attempt` whose drop releases any pairing claim.
    pub fn respond(
        &self,
        first_message_unframed: &[u8],
    ) -> Result<(Vec<u8>, FramedChannel, Attempt), &'static str> {
        if first_message_unframed.is_empty() || first_message_unframed.len() > MAX_NOISE_MESSAGE {
            return Err(INVALID_REQUEST);
        }

        let now = self.inner.now_ms();
        {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.expire_if_needed(now, self.inner.static_key.public_key(), &self.inner.profile);
        }

        // Step 1: Attempt Noise IK for paired or previously removed devices.
        let mut named_as_ik = false;
        let mut matched_known: Option<([u8; KEY_LEN], String, bool)> = None;
        {
            let store = {
                let _guard = self
                    .inner
                    .store_lock
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                load_device_store_strict(&self.inner.profile).ok()
            };
            if let Ok(mut responder) =
                HandshakeResponder::new(ResponderConfig::paired(&self.inner.static_key))
            {
                let res = responder.read_message_1(first_message_unframed, |remote_key| {
                    named_as_ik = true;
                    let Some(ref loaded) = store else {
                        return false;
                    };
                    if let Some((idx, dev)) = loaded.find_paired_by_key(remote_key)
                        && idx < MAX_DEVICES_SHOWN
                        && !dev.hidden_or_revoked
                    {
                        matched_known = Some((*remote_key, dev.id.clone(), false));
                        return true;
                    }
                    if let Some(rem) = loaded.find_removed_by_key(remote_key) {
                        matched_known = Some((*remote_key, rem.id.clone(), true));
                        return true;
                    }
                    false
                });
                if res.is_ok()
                    && let Some((public_key, device_id, was_removed)) = matched_known
                {
                    let (msg2, transport) =
                        responder.write_message_2(&[]).map_err(|_| REQUEST_FAILED)?;
                    let framed = FramedChannel::new(transport, ChannelConfig::default())
                        .map_err(|_| REQUEST_FAILED)?;
                    let attempt = Attempt {
                        inner: Arc::clone(&self.inner),
                        mode: AttemptMode::Known {
                            public_key,
                            device_id,
                            was_removed,
                            hello_deadline: now.saturating_add(HELLO_TIMEOUT_MS),
                        },
                        finished: false,
                        terminal_err: None,
                    };
                    return Ok((msg2, framed, attempt));
                }
            }
        }

        // An IK handshake from an unknown static key is never a pairing attempt.
        if named_as_ik {
            return Err(OPERATION_RESTRICTED);
        }

        // Reject account-discovery handshakes on direct connections without spending a code attempt.
        if is_discovery_prologue_message(&self.inner.static_key, first_message_unframed) {
            return Err(OPERATION_RESTRICTED);
        }

        // Step 2: Attempt Noise IKpsk1 against the currently open pairing code, if any.
        let open_code = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.expire_if_needed(now, self.inner.static_key.public_key(), &self.inner.profile);
            state.open_code_secret(now)
        };
        let Some((code_id, psk)) = open_code else {
            return Err(AUTH_REQUIRED);
        };

        let mut responder =
            HandshakeResponder::new(ResponderConfig::pairing(&self.inner.static_key, &psk))
                .map_err(|_| REQUEST_FAILED)?;
        let mut remote_key: Option<[u8; KEY_LEN]> = None;
        let read_res = responder.read_message_1(first_message_unframed, |key| {
            remote_key = Some(*key);
            true
        });
        drop(psk);

        let Ok(_) = read_res else {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.record_failed_attempt(code_id);
            return Err(AUTH_REQUIRED);
        };
        let Some(public_key) = remote_key else {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.record_failed_attempt(code_id);
            return Err(AUTH_REQUIRED);
        };

        // Atomically claim the open code; construct a drop guard immediately so any later
        // failure releases the claim without leaking.
        let attempt_id = new_attempt_id()?;
        let hello_deadline = now.saturating_add(HELLO_TIMEOUT_MS);
        {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !state.claim_open_code(code_id, attempt_id.clone(), hello_deadline, now) {
                return Err(CONFLICT);
            }
        }
        let mut claim_guard = ClaimReleaseGuard {
            inner: Arc::clone(&self.inner),
            claim: Some((code_id, attempt_id)),
        };

        let (msg2, transport) = responder.write_message_2(&[]).map_err(|_| REQUEST_FAILED)?;
        let handshake_hash = *transport.handshake_hash();
        let framed =
            FramedChannel::new(transport, ChannelConfig::default()).map_err(|_| REQUEST_FAILED)?;

        let (claimed_code_id, claimed_attempt_id) = claim_guard
            .claim
            .take()
            .expect("claim guard holds active claim");
        let attempt = Attempt {
            inner: Arc::clone(&self.inner),
            mode: AttemptMode::Pairing {
                code_id: claimed_code_id,
                attempt_id: claimed_attempt_id,
                public_key,
                handshake_hash,
                hello_deadline,
                phase: PairingAttemptPhase::AwaitingHello,
            },
            finished: false,
            terminal_err: None,
        };
        Ok((msg2, framed, attempt))
    }

    /// Advances expiration checks and returns `true` when any pairing state change occurred
    /// since the previous poll (including incoming confirmation requests and expirations).
    pub fn poll(&self) -> bool {
        let now = self.inner.now_ms();
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.expire_if_needed(now, self.inner.static_key.public_key(), &self.inner.profile);
        std::mem::take(&mut state.dirty)
    }

    /// Projects the current pairing state matching `WireHostingPairing | null` exactly.
    /// Never exposes pairing secrets or invite links.
    pub fn snapshot(&self) -> Value {
        let now = self.inner.now_ms();
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.expire_if_needed(now, self.inner.static_key.public_key(), &self.inner.profile);
        state.snapshot_value()
    }

    /// Handles already-validated local owner pairing requests (`invite`, `cancel`, `answer`,
    /// `copy`, `display`), preserving monotonic `codeId`/`requestId`/`linkRevision` identity
    /// and rejecting unsupported or stale requests with precise error codes.
    pub(super) fn request(
        &self,
        request: &Value,
        direct_status: &Value,
        route: Option<Route>,
    ) -> Result<(), &'static str> {
        let obj = request.as_object().ok_or(INVALID_REQUEST)?;
        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        match action {
            "invite" => self.handle_invite(obj, direct_status, route),
            "cancel" => self.handle_cancel(obj),
            "answer" => self.handle_answer(obj, direct_status, route.is_some()),
            "copy" | "display" => {
                let mut result =
                    self.handle_copy_or_display(obj, direct_status, route.is_some())?;
                scrub_copy_result(&mut result);
                Ok(())
            }
            "shortCode" => Err(OPERATION_RESTRICTED),
            _ => Err(INVALID_REQUEST),
        }
    }

    /// Validates a local owner `copy` or `display` request and returns the exact
    /// `WireHostingCopyResult` payload carrying the invite link only to the local owner.
    pub(super) fn copy_link(
        &self,
        request: &Value,
        direct_status: &Value,
        relayed: bool,
    ) -> Result<Value, &'static str> {
        let obj = request.as_object().ok_or(INVALID_REQUEST)?;
        let action = obj
            .get("action")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if action != "copy" && action != "display" {
            return Err(INVALID_REQUEST);
        }
        self.handle_copy_or_display(obj, direct_status, relayed)
    }

    /// Cancels all invitations that have not yet committed their device record.
    pub fn stop(&self) {
        let now = self.inner.now_ms();
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.expire_if_needed(now, self.inner.static_key.public_key(), &self.inner.profile);
        state.end_active_code("stopped", "remote_off");
    }

    /// Re-reads the current paired device record from disk by id and stored public key,
    /// failing closed on removed, revoked, hidden, corrupt, or cross-account devices.
    pub fn allowed(&self, peer: &Peer) -> bool {
        let _guard = self
            .inner
            .store_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Ok(store) = load_device_store_strict(&self.inner.profile) else {
            return false;
        };
        let host_account = current_host_account(&self.inner.profile);
        store.is_visible_allowed_device(
            &peer.id,
            &peer.public_key,
            peer.account.as_deref(),
            host_account.as_deref(),
        )
    }

    /// Serializes a profile device-store mutation with pairing persistence and authorization checks.
    pub fn with_store<T>(&self, f: impl FnOnce() -> T) -> T {
        let _guard = self
            .inner
            .store_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f()
    }

    fn handle_invite(
        &self,
        obj: &Map<String, Value>,
        direct_status: &Value,
        route: Option<Route>,
    ) -> Result<(), &'static str> {
        check_allowed_keys(obj, &["action"])?;
        let parsed = parse_direct_status(direct_status).ok_or(HOST_START_FAILED)?;
        let addresses = match parsed {
            DirectStatus::Listening { addresses, .. } => addresses,
            DirectStatus::Off | DirectStatus::Failed { .. } if route.is_some() => Vec::new(),
            DirectStatus::Off | DirectStatus::Failed { .. } => return Err(HOST_START_FAILED),
        };
        if addresses.is_empty() && route.is_none() {
            return Err(AGENT_UNAVAILABLE);
        }

        let mut secret = [0u8; PSK_LEN];
        getrandom::fill(&mut secret).map_err(|_| REQUEST_FAILED)?;

        let host_key = self.inner.static_key.public_key();
        let link = match pairing_link(host_key, &secret, &addresses, route.as_ref()) {
            Ok(link) => link,
            Err(err) => {
                zero_bytes(&mut secret);
                return Err(err);
            }
        };
        let direct_web = is_direct_web_enabled(&self.inner.profile);
        let browsers = direct_browser_links(host_key, &secret, &addresses, direct_web);

        let now = self.inner.now_ms();
        let ttl = self.inner.ttl_ms();
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.open_new_code(secret, addresses, route, link, browsers, now, ttl);
        zero_bytes(&mut secret);
        Ok(())
    }

    fn handle_cancel(&self, obj: &Map<String, Value>) -> Result<(), &'static str> {
        check_allowed_keys(obj, &["action", "codeId"])?;
        let code_id = require_positive_int(obj.get("codeId"))?;

        let now = self.inner.now_ms();
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.expire_if_needed(now, self.inner.static_key.public_key(), &self.inner.profile);
        match state.active_pairing.as_ref() {
            None => return Err(NOT_FOUND),
            Some(current) if current.code_id() != code_id => return Err(NOT_FOUND),
            Some(current) if !current.is_active() => return Err(CONFLICT),
            Some(_) => {}
        }
        state.end_active_code("closed", "invalid");
        Ok(())
    }

    fn handle_answer(
        &self,
        obj: &Map<String, Value>,
        direct_status: &Value,
        relayed: bool,
    ) -> Result<(), &'static str> {
        check_allowed_keys(obj, &["action", "codeId", "requestId", "accept"])?;
        let code_id = require_positive_int(obj.get("codeId"))?;
        let request_id = require_positive_int(obj.get("requestId"))?;
        let accept = obj
            .get("accept")
            .and_then(Value::as_bool)
            .ok_or(INVALID_REQUEST)?;

        match parse_direct_status(direct_status) {
            Some(DirectStatus::Listening { .. }) => {}
            Some(_) if relayed => {}
            _ => return Err(OPERATION_RESTRICTED),
        }

        let now = self.inner.now_ms();
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.expire_if_needed(now, self.inner.static_key.public_key(), &self.inner.profile);

        // Validate projection first without holding borrows across mutations.
        match state.active_pairing.as_ref() {
            None => return Err(NOT_FOUND),
            Some(current) if current.code_id() != code_id => return Err(NOT_FOUND),
            Some(PairingProjection::Confirm {
                request_id: current_req_id,
                approved,
                code,
                ..
            }) => {
                if *current_req_id != request_id || *approved {
                    return Err(CONFLICT);
                }
                if accept && code.is_none() {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            Some(_) => return Err(CONFLICT),
        }

        let kept_name = match state.active_code.as_ref() {
            Some(code) if code.code_id == code_id => match &code.phase {
                CodePhase::Asking {
                    decision: None,
                    default_name,
                    ..
                } => default_name.clone(),
                _ => return Err(CONFLICT),
            },
            _ => return Err(CONFLICT),
        };

        if accept {
            if let Some(code) = state.active_code.as_mut()
                && let CodePhase::Asking { decision, .. } = &mut code.phase
            {
                *decision = Some(OwnerDecision::Accept { name: kept_name });
            }
            if let Some(PairingProjection::Confirm { approved, .. }) = state.active_pairing.as_mut()
            {
                *approved = true;
            }
            state.dirty = true;
        } else {
            state.end_active_code("rejected", "rejected");
        }
        Ok(())
    }

    fn handle_copy_or_display(
        &self,
        obj: &Map<String, Value>,
        direct_status: &Value,
        relayed: bool,
    ) -> Result<Value, &'static str> {
        check_allowed_keys(obj, &["action", "codeId", "browserIndex", "linkRevision"])?;
        let code_id = require_positive_int(obj.get("codeId"))?;
        let (browser_index, link_revision) =
            if obj.contains_key("browserIndex") || obj.contains_key("linkRevision") {
                let idx_u64 = obj
                    .get("browserIndex")
                    .and_then(json_safe_u64)
                    .ok_or(INVALID_REQUEST)?;
                let idx = usize::try_from(idx_u64).map_err(|_| INVALID_REQUEST)?;
                let rev = require_positive_int(obj.get("linkRevision"))?;
                (Some(idx), Some(rev))
            } else {
                (None, None)
            };

        let current_addresses = match parse_direct_status(direct_status) {
            Some(DirectStatus::Listening { addresses, .. }) => addresses,
            Some(_) if relayed => Vec::new(),
            _ => return Err(OPERATION_RESTRICTED),
        };

        let now = self.inner.now_ms();
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);

        match state.active_pairing.as_ref() {
            None => return Err(NOT_FOUND),
            Some(current) if current.code_id() != code_id => return Err(NOT_FOUND),
            Some(PairingProjection::Waiting { .. }) => {}
            Some(_) => return Err(CONFLICT),
        }

        let (expired, link_valid) = match state.pending_link.as_ref() {
            Some(pending) if pending.code_id == code_id => (
                now >= pending.expires_at,
                state.active_code.as_ref().is_some_and(|code| {
                    let Ok(mut expected) = pairing_link(
                        self.inner.static_key.public_key(),
                        &code.secret,
                        &code.addresses,
                        code.route.as_ref(),
                    ) else {
                        return false;
                    };
                    let valid = pending.link == expected;
                    zero_string(&mut expected);
                    valid
                }),
            ),
            _ => return Err(CONFLICT),
        };
        if expired {
            state.end_active_code("expired", "invalid");
            return Err(CONFLICT);
        }
        if !link_valid {
            state.pending_link = None;
            return Err(REQUEST_FAILED);
        }

        let pending = state.pending_link.as_ref().expect("pending link validated");
        let chosen_link = if let Some(idx) = browser_index {
            if Some(pending.link_revision) != link_revision {
                return Err(CONFLICT);
            }
            let browser = pending.browsers.get(idx).ok_or(INVALID_REQUEST)?;
            // Confirm the browser link is still valid for the current direct listener addresses.
            let Some(active_code) = state.active_code.as_ref() else {
                return Err(CONFLICT);
            };
            let direct_web = is_direct_web_enabled(&self.inner.profile);
            let live_browsers = direct_browser_links(
                self.inner.static_key.public_key(),
                &active_code.secret,
                &current_addresses,
                direct_web,
            );
            if !live_browsers.iter().any(|item| item.link == browser.link) {
                return Err(CONFLICT);
            }
            browser.link.clone()
        } else {
            pending.link.clone()
        };

        let mut out = Map::new();
        out.insert("codeId".to_owned(), Value::from(pending.code_id));
        out.insert(
            "linkRevision".to_owned(),
            Value::from(pending.link_revision),
        );
        out.insert("link".to_owned(), Value::String(chosen_link));
        out.insert("expiresAt".to_owned(), Value::from(pending.expires_at));
        if let Some(idx) = browser_index {
            out.insert("browserIndex".to_owned(), Value::from(idx as u64));
        }
        if !pending.browsers.is_empty() {
            let browsers: Vec<Value> = pending
                .browsers
                .iter()
                .map(|b| {
                    json!({
                        "kind": b.kind,
                        "origin": b.origin,
                        "label": b.label,
                    })
                })
                .collect();
            out.insert("browsers".to_owned(), Value::Array(browsers));
        }
        Ok(Value::Object(out))
    }
}

/// Per-connection authentication/pairing attempt returned by [`Pairing::respond`].
///
/// Must be `Send`; releases any claimed pairing slot automatically on drop.
pub struct Attempt {
    inner: Arc<PairingInner>,
    mode: AttemptMode,
    finished: bool,
    terminal_err: Option<&'static str>,
}

impl fmt::Debug for Attempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attempt")
            .field("finished", &self.finished)
            .field(
                "is_pairing",
                &matches!(self.mode, AttemptMode::Pairing { .. }),
            )
            .finish()
    }
}

enum AttemptMode {
    Known {
        public_key: [u8; KEY_LEN],
        device_id: String,
        was_removed: bool,
        hello_deadline: i64,
    },
    Pairing {
        code_id: u64,
        attempt_id: String,
        public_key: [u8; KEY_LEN],
        handshake_hash: [u8; HANDSHAKE_HASH_LEN],
        hello_deadline: i64,
        phase: PairingAttemptPhase,
    },
}

enum PairingAttemptPhase {
    AwaitingHello,
    WaitingOwner {
        raw_hello: Value,
        parsed: ParsedHello,
        device_name: String,
        device_model: String,
        protocol: u32,
    },
}

enum PairingStep {
    AwaitingHello {
        code_id: u64,
        attempt_id: String,
        public_key: [u8; KEY_LEN],
        handshake_hash: [u8; HANDSHAKE_HASH_LEN],
        hello_deadline: i64,
    },
    WaitingOwner {
        code_id: u64,
        attempt_id: String,
        public_key: [u8; KEY_LEN],
        same_raw_hello: bool,
        parsed: ParsedHello,
        device_name: String,
        device_model: String,
        protocol: u32,
    },
}

impl Attempt {
    /// Evaluates the peer's `hello` payload.
    ///
    /// - For a known paired device, validates protocol/role/account/device store immediately and
    ///   returns `Ok(Some(peer))` on success or `Err(closing_reason)` on refusal.
    /// - For a pairing device, registers the owner confirmation prompt on the first call and
    ///   returns `Ok(None)` while awaiting the local owner's answer (designed to be polled every
    ///   50ms with the same `raw_hello`), returning `Ok(Some(peer))` only once the owner approves
    ///   and the paired device is persisted to disk.
    pub fn hello(&mut self, raw_hello: &Value) -> Result<Option<Peer>, &'static str> {
        if self.finished {
            return Err(self.terminal_err.unwrap_or("invalid"));
        }
        let now = self.inner.now_ms();
        let is_known = matches!(self.mode, AttemptMode::Known { .. });
        if is_known {
            self.hello_known(raw_hello, now)
        } else {
            self.hello_pairing(raw_hello, now)
        }
    }

    fn finish_err(&mut self, err: &'static str) -> Result<Option<Peer>, &'static str> {
        self.finished = true;
        self.terminal_err = Some(err);
        Err(err)
    }

    fn hello_known(&mut self, raw_hello: &Value, now: i64) -> Result<Option<Peer>, &'static str> {
        let owner = self.inner.clone();
        let (public_key, device_id, was_removed, hello_deadline) = match &self.mode {
            AttemptMode::Known {
                public_key,
                device_id,
                was_removed,
                hello_deadline,
            } => (
                *public_key,
                device_id.clone(),
                *was_removed,
                *hello_deadline,
            ),
            AttemptMode::Pairing { .. } => unreachable!(),
        };

        if now > hello_deadline {
            return self.finish_err("unavailable");
        }
        let Some(hello) = parse_hello(raw_hello) else {
            return self.finish_err("invalid");
        };
        let protocol = match negotiate_protocol(hello.protocol_min, hello.protocol_max) {
            Ok(v) => v,
            Err(err) => return self.finish_err(err),
        };

        let _store_guard = owner
            .store_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let host_account = current_host_account(&self.inner.profile);
        if other_account(hello.account.as_deref(), host_account.as_deref()) {
            return self.finish_err("other_account");
        }

        let Ok(store) = load_device_store_strict(&self.inner.profile) else {
            return self.finish_err("unavailable");
        };
        if was_removed || store.find_removed_by_key(&public_key).is_some() {
            return self.finish_err("removed");
        }
        let Some((idx, stored)) = store.find_paired_by_key(&public_key) else {
            return self.finish_err("removed");
        };
        if stored.id != device_id || idx >= MAX_DEVICES_SHOWN || stored.hidden_or_revoked {
            return self.finish_err("removed");
        }
        if other_account(stored.account.as_deref(), host_account.as_deref()) {
            return self.finish_err("other_account");
        }

        if note_device_connected(
            &self.inner.profile,
            &stored.id,
            hello.account.as_deref(),
            &hello.client_platform,
            now,
        )
        .is_err()
        {
            return self.finish_err("unavailable");
        }

        let peer = Peer {
            id: stored.id.clone(),
            name: stored.name.clone(),
            public_key,
            kind: stored.kind.clone(),
            platform: hello.client_platform,
            model: stored.model.clone(),
            account: hello.account,
            protocol,
            data_role: hello.data_role,
            features: hello.features,
        };
        self.finished = true;
        Ok(Some(peer))
    }

    fn hello_pairing(&mut self, raw_hello: &Value, now: i64) -> Result<Option<Peer>, &'static str> {
        let owner = self.inner.clone();
        let step = match &self.mode {
            AttemptMode::Pairing {
                code_id,
                attempt_id,
                public_key,
                handshake_hash,
                hello_deadline,
                phase: PairingAttemptPhase::AwaitingHello,
            } => PairingStep::AwaitingHello {
                code_id: *code_id,
                attempt_id: attempt_id.clone(),
                public_key: *public_key,
                handshake_hash: *handshake_hash,
                hello_deadline: *hello_deadline,
            },
            AttemptMode::Pairing {
                code_id,
                attempt_id,
                public_key,
                phase:
                    PairingAttemptPhase::WaitingOwner {
                        raw_hello: cached_raw,
                        parsed,
                        device_name,
                        device_model,
                        protocol,
                    },
                ..
            } => PairingStep::WaitingOwner {
                code_id: *code_id,
                attempt_id: attempt_id.clone(),
                public_key: *public_key,
                same_raw_hello: raw_hello == cached_raw,
                parsed: parsed.clone(),
                device_name: device_name.clone(),
                device_model: device_model.clone(),
                protocol: *protocol,
            },
            AttemptMode::Known { .. } => unreachable!(),
        };

        match step {
            PairingStep::AwaitingHello {
                code_id,
                attempt_id,
                public_key,
                handshake_hash,
                hello_deadline,
            } => {
                if now > hello_deadline {
                    self.release_claim_now(false);
                    return self.finish_err("unavailable");
                }
                let Some(hello) = parse_hello(raw_hello) else {
                    self.release_claim_now(true);
                    return self.finish_err("invalid");
                };
                let protocol = match negotiate_protocol(hello.protocol_min, hello.protocol_max) {
                    Ok(v) => v,
                    Err(err) => {
                        self.release_claim_now(true);
                        return self.finish_err(err);
                    }
                };
                // Never accept `data` role on an unpaired/pairing connection.
                if hello.data_role {
                    self.release_claim_now(true);
                    return self.finish_err("invalid");
                }
                let Some((device_name, device_model)) = hello.device.clone() else {
                    self.release_claim_now(true);
                    return self.finish_err("invalid");
                };

                let host_account = current_host_account(&self.inner.profile);
                if other_account(hello.account.as_deref(), host_account.as_deref()) {
                    // Cross-account pairing attempt does not void or burn the open code.
                    self.release_claim_now(false);
                    return self.finish_err("other_account");
                }

                let known = load_device_store_strict(&self.inner.profile)
                    .ok()
                    .is_some_and(|store| store.find_paired_by_key(&public_key).is_some());
                let verification_code = pairing_verification_code(&handshake_hash);

                let transitioned = {
                    let mut state = owner.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.expire_if_needed(
                        now,
                        self.inner.static_key.public_key(),
                        &self.inner.profile,
                    );
                    state.begin_owner_confirmation(
                        code_id,
                        &attempt_id,
                        &device_name,
                        &device_model,
                        &hello.client_kind,
                        &hello.client_platform,
                        known,
                        verification_code,
                        now,
                    )
                };

                match transitioned {
                    Ok(()) => {
                        if let AttemptMode::Pairing { phase, .. } = &mut self.mode {
                            *phase = PairingAttemptPhase::WaitingOwner {
                                raw_hello: raw_hello.clone(),
                                parsed: hello,
                                device_name,
                                device_model,
                                protocol,
                            };
                        }
                        Ok(None)
                    }
                    Err(err) => {
                        self.clear_claim_field();
                        self.finish_err(err)
                    }
                }
            }
            PairingStep::WaitingOwner {
                code_id,
                attempt_id,
                public_key,
                same_raw_hello,
                parsed,
                device_name,
                device_model,
                protocol,
            } => {
                if !same_raw_hello {
                    self.release_claim_now(true);
                    return self.finish_err("invalid");
                }

                let poll_status = {
                    let mut state = owner.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.expire_if_needed(
                        now,
                        self.inner.static_key.public_key(),
                        &self.inner.profile,
                    );
                    state.poll_asking_attempt(code_id, &attempt_id)
                };

                match poll_status {
                    AskingStatus::Pending => Ok(None),
                    AskingStatus::Ended(reason) => {
                        self.clear_claim_field();
                        self.finish_err(reason)
                    }
                    AskingStatus::Approved { name } => {
                        // Enforce strict lock order: store_lock -> state.
                        let _store_guard = owner
                            .store_lock
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);

                        let host_account = current_host_account(&self.inner.profile);
                        if other_account(parsed.account.as_deref(), host_account.as_deref()) {
                            self.release_claim_now(false);
                            return self.finish_err("other_account");
                        }

                        // Keep cancellation and replacement serialized with the final write.
                        let mut state = owner.state.lock().unwrap_or_else(PoisonError::into_inner);
                        state.expire_if_needed(
                            now,
                            self.inner.static_key.public_key(),
                            &self.inner.profile,
                        );
                        match state.poll_asking_attempt(code_id, &attempt_id) {
                            AskingStatus::Approved { .. } => {}
                            AskingStatus::Pending => return Ok(None),
                            AskingStatus::Ended(reason) => {
                                self.clear_claim_field();
                                return self.finish_err(reason);
                            }
                        }

                        let final_name = normalize_device_name(&name).unwrap_or(device_name);
                        let new_device = NewPairedDevice {
                            public_key,
                            name: final_name,
                            kind: parsed.client_kind,
                            platform: parsed.client_platform,
                            model: device_model,
                            account: parsed.account,
                        };
                        let Ok(saved) =
                            persist_paired_device(&self.inner.profile, &new_device, now)
                        else {
                            drop(state);
                            self.release_claim_now(false);
                            return self.finish_err("unavailable");
                        };

                        state.complete_added(
                            code_id,
                            &attempt_id,
                            &saved.id,
                            &saved.name,
                            &saved.platform,
                        );

                        self.clear_claim_field();
                        self.finished = true;
                        Ok(Some(Peer {
                            id: saved.id,
                            name: saved.name,
                            public_key,
                            kind: saved.kind,
                            platform: saved.platform,
                            model: saved.model,
                            account: saved.account,
                            protocol,
                            data_role: false,
                            features: parsed.features,
                        }))
                    }
                }
            }
        }
    }

    fn clear_claim_field(&mut self) {
        if let AttemptMode::Pairing { attempt_id, .. } = &mut self.mode {
            attempt_id.clear();
        }
    }

    fn release_claim_now(&mut self, spend_attempt: bool) {
        if let AttemptMode::Pairing {
            code_id,
            ref mut attempt_id,
            ..
        } = self.mode
            && !attempt_id.is_empty()
        {
            let id = std::mem::take(attempt_id);
            let now = self.inner.now_ms();
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.release_claim(
                code_id,
                &id,
                now,
                spend_attempt,
                self.inner.static_key.public_key(),
                &self.inner.profile,
            );
        }
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.release_claim_now(false);
    }
}

struct ClaimReleaseGuard {
    inner: Arc<PairingInner>,
    claim: Option<(u64, String)>,
}

impl Drop for ClaimReleaseGuard {
    fn drop(&mut self) {
        if let Some((code_id, attempt_id)) = self.claim.take() {
            let now = self.inner.now_ms();
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.release_claim(
                code_id,
                &attempt_id,
                now,
                false,
                self.inner.static_key.public_key(),
                &self.inner.profile,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Internal pairing state machine
// ---------------------------------------------------------------------------

#[derive(Default)]
struct PairingStateMachine {
    next_code_id: u64,
    next_request_id: u64,
    link_revision: u64,
    active_code: Option<ActiveCode>,
    pending_link: Option<PendingInviteLink>,
    active_pairing: Option<PairingProjection>,
    attempt_outcomes: VecDeque<(u64, String, &'static str)>,
    dirty: bool,
}

struct ActiveCode {
    code_id: u64,
    secret: [u8; PSK_LEN],
    addresses: Vec<DirectAddress>,
    route: Option<Route>,
    expires_at: i64,
    attempts: u32,
    phase: CodePhase,
}

impl Drop for ActiveCode {
    fn drop(&mut self) {
        zero_bytes(&mut self.secret);
    }
}

enum CodePhase {
    Open,
    Claimed {
        attempt_id: String,
        hello_deadline: i64,
    },
    Asking {
        attempt_id: String,
        default_name: String,
        decision: Option<OwnerDecision>,
    },
}

enum OwnerDecision {
    Accept { name: String },
}

enum AskingStatus {
    Pending,
    Approved { name: String },
    Ended(&'static str),
}

struct PendingInviteLink {
    code_id: u64,
    link_revision: u64,
    link: String,
    expires_at: i64,
    browsers: Vec<DirectBrowserLink>,
}

impl Drop for PendingInviteLink {
    fn drop(&mut self) {
        zero_string(&mut self.link);
    }
}

enum PairingProjection {
    Waiting {
        code_id: u64,
        link_revision: u64,
        expires_at: i64,
    },
    Confirm {
        code_id: u64,
        request_id: u64,
        approved: bool,
        name: String,
        platform: String,
        kind: Option<String>,
        model: Option<String>,
        known: bool,
        code: Option<String>,
    },
    Added {
        code_id: u64,
        name: String,
        platform: String,
    },
    Void {
        code_id: u64,
        reason: &'static str,
    },
}

impl PairingProjection {
    fn code_id(&self) -> u64 {
        match self {
            Self::Waiting { code_id, .. }
            | Self::Confirm { code_id, .. }
            | Self::Added { code_id, .. }
            | Self::Void { code_id, .. } => *code_id,
        }
    }

    fn is_active(&self) -> bool {
        matches!(self, Self::Waiting { .. } | Self::Confirm { .. })
    }

    fn to_json(&self) -> Value {
        let mut obj = Map::new();
        match self {
            Self::Waiting {
                code_id,
                link_revision,
                expires_at,
            } => {
                obj.insert("codeId".to_owned(), Value::from(*code_id));
                obj.insert("state".to_owned(), Value::String("waiting".to_owned()));
                obj.insert("linkRevision".to_owned(), Value::from(*link_revision));
                obj.insert("expiresAt".to_owned(), Value::from(*expires_at));
            }
            Self::Confirm {
                code_id,
                request_id,
                approved,
                name,
                platform,
                kind,
                model,
                known,
                code,
            } => {
                obj.insert("codeId".to_owned(), Value::from(*code_id));
                obj.insert("requestId".to_owned(), Value::from(*request_id));
                obj.insert("state".to_owned(), Value::String("confirm".to_owned()));
                if *approved {
                    obj.insert("approved".to_owned(), Value::Bool(true));
                }
                obj.insert("name".to_owned(), Value::String(name.clone()));
                obj.insert("platform".to_owned(), Value::String(platform.clone()));
                if let Some(k) = kind {
                    obj.insert("kind".to_owned(), Value::String(k.clone()));
                }
                if let Some(m) = model {
                    obj.insert("model".to_owned(), Value::String(m.clone()));
                }
                obj.insert("known".to_owned(), Value::Bool(*known));
                if let Some(c) = code {
                    obj.insert("code".to_owned(), Value::String(c.clone()));
                }
            }
            Self::Added {
                code_id,
                name,
                platform,
            } => {
                obj.insert("codeId".to_owned(), Value::from(*code_id));
                obj.insert("state".to_owned(), Value::String("added".to_owned()));
                obj.insert("name".to_owned(), Value::String(name.clone()));
                obj.insert("platform".to_owned(), Value::String(platform.clone()));
            }
            Self::Void { code_id, reason } => {
                obj.insert("codeId".to_owned(), Value::from(*code_id));
                obj.insert("state".to_owned(), Value::String("void".to_owned()));
                obj.insert("reason".to_owned(), Value::String((*reason).to_owned()));
            }
        }
        Value::Object(obj)
    }
}

impl PairingStateMachine {
    fn snapshot_value(&self) -> Value {
        match &self.active_pairing {
            Some(proj) => proj.to_json(),
            None => Value::Null,
        }
    }

    fn record_attempt_outcome(&mut self, code_id: u64, attempt_id: String, reason: &'static str) {
        if self.attempt_outcomes.len() >= MAX_TERMINAL_OUTCOMES {
            self.attempt_outcomes.pop_front();
        }
        self.attempt_outcomes
            .push_back((code_id, attempt_id, reason));
    }

    fn take_attempt_outcome(&mut self, code_id: u64, attempt_id: &str) -> Option<&'static str> {
        let pos = self
            .attempt_outcomes
            .iter()
            .position(|(cid, aid, _)| *cid == code_id && aid == attempt_id)?;
        self.attempt_outcomes.remove(pos).map(|(_, _, r)| r)
    }

    fn open_new_code(
        &mut self,
        secret: [u8; PSK_LEN],
        addresses: Vec<DirectAddress>,
        route: Option<Route>,
        link: String,
        browsers: Vec<DirectBrowserLink>,
        now: i64,
        ttl_ms: i64,
    ) {
        if let Some(old) = self.active_code.take() {
            match &old.phase {
                CodePhase::Claimed { attempt_id, .. } | CodePhase::Asking { attempt_id, .. } => {
                    self.record_attempt_outcome(old.code_id, attempt_id.clone(), "invalid");
                }
                CodePhase::Open => {}
            }
        }
        self.next_code_id = self.next_code_id.saturating_add(1);
        self.link_revision = self.link_revision.saturating_add(1);
        let code_id = self.next_code_id;
        let link_revision = self.link_revision;
        let expires_at = now.saturating_add(ttl_ms);

        self.active_code = Some(ActiveCode {
            code_id,
            secret,
            addresses,
            route,
            expires_at,
            attempts: 0,
            phase: CodePhase::Open,
        });
        self.pending_link = Some(PendingInviteLink {
            code_id,
            link_revision,
            link,
            expires_at,
            browsers,
        });
        self.active_pairing = Some(PairingProjection::Waiting {
            code_id,
            link_revision,
            expires_at,
        });
        self.dirty = true;
    }

    fn open_code_secret(&self, now: i64) -> Option<(u64, Psk)> {
        let code = self.active_code.as_ref()?;
        if !matches!(code.phase, CodePhase::Open) || now >= code.expires_at {
            return None;
        }
        Some((code.code_id, Psk::new(code.secret)))
    }

    fn record_failed_attempt(&mut self, code_id: u64) {
        let exceeded = match self.active_code.as_mut() {
            Some(code) if code.code_id == code_id && matches!(code.phase, CodePhase::Open) => {
                code.attempts = code.attempts.saturating_add(1);
                code.attempts >= PAIRING_ATTEMPTS
            }
            _ => false,
        };
        if exceeded {
            self.end_active_code("attempts", "invalid");
        }
    }

    fn claim_open_code(
        &mut self,
        code_id: u64,
        attempt_id: String,
        hello_deadline: i64,
        now: i64,
    ) -> bool {
        let Some(code) = self.active_code.as_mut() else {
            return false;
        };
        if code.code_id != code_id
            || !matches!(code.phase, CodePhase::Open)
            || now >= code.expires_at
        {
            return false;
        }
        code.phase = CodePhase::Claimed {
            attempt_id,
            hello_deadline,
        };
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_owner_confirmation(
        &mut self,
        code_id: u64,
        attempt_id: &str,
        device_name: &str,
        device_model: &str,
        client_kind: &str,
        client_platform: &str,
        known: bool,
        verification_code: String,
        now: i64,
    ) -> Result<(), &'static str> {
        enum Check {
            Ready,
            Expired,
            Mismatch,
        }

        let check = match self.active_code.as_ref() {
            Some(code)
                if code.code_id == code_id
                    && matches!(
                        code.phase,
                        CodePhase::Claimed {
                            attempt_id: ref held,
                            ..
                        } if held == attempt_id
                    ) =>
            {
                if now >= code.expires_at {
                    Check::Expired
                } else {
                    Check::Ready
                }
            }
            _ => Check::Mismatch,
        };

        match check {
            Check::Mismatch => {
                return Err(self
                    .take_attempt_outcome(code_id, attempt_id)
                    .unwrap_or("invalid"));
            }
            Check::Expired => {
                self.end_active_code("expired", "invalid");
                return Err("invalid");
            }
            Check::Ready => {}
        }

        let default_name =
            normalize_device_name(device_name).unwrap_or_else(|| "Device".to_owned());
        if let Some(code) = self.active_code.as_mut() {
            code.phase = CodePhase::Asking {
                attempt_id: attempt_id.to_owned(),
                default_name,
                decision: None,
            };
        }

        self.pending_link = None;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let request_id = self.next_request_id;
        let shown_name =
            sanitize_str(device_name, MAX_LABEL_CHARS).unwrap_or_else(|| "Device".to_owned());
        let shown_platform = sanitize_str(client_platform, MAX_PLATFORM_CHARS)
            .unwrap_or_else(|| "unknown".to_owned());
        let shown_kind = sanitize_str(client_kind, MAX_PLATFORM_CHARS);
        let shown_model = sanitize_str(device_model, MAX_LABEL_CHARS);

        self.active_pairing = Some(PairingProjection::Confirm {
            code_id,
            request_id,
            approved: false,
            name: shown_name,
            platform: shown_platform,
            kind: shown_kind,
            model: shown_model,
            known,
            code: Some(verification_code),
        });
        self.dirty = true;
        Ok(())
    }

    fn poll_asking_attempt(&mut self, code_id: u64, attempt_id: &str) -> AskingStatus {
        let matched = self.active_code.as_ref().and_then(|code| {
            if code.code_id != code_id {
                return None;
            }
            match &code.phase {
                CodePhase::Asking {
                    attempt_id: held,
                    decision,
                    ..
                } if held == attempt_id => Some(match decision {
                    None => AskingStatus::Pending,
                    Some(OwnerDecision::Accept { name }) => {
                        AskingStatus::Approved { name: name.clone() }
                    }
                }),
                _ => None,
            }
        });
        if let Some(status) = matched {
            return status;
        }
        let reason = self
            .take_attempt_outcome(code_id, attempt_id)
            .unwrap_or("invalid");
        AskingStatus::Ended(reason)
    }

    fn complete_added(
        &mut self,
        code_id: u64,
        attempt_id: &str,
        device_id: &str,
        name: &str,
        platform: &str,
    ) {
        let matches = self.active_code.as_ref().is_some_and(|code| {
            code.code_id == code_id
                && matches!(
                    code.phase,
                    CodePhase::Asking {
                        attempt_id: ref held,
                        ..
                    } if held == attempt_id
                )
        });
        if !matches {
            return;
        }
        self.active_code = None;
        self.pending_link = None;
        self.active_pairing = Some(PairingProjection::Added {
            code_id,
            name: sanitize_str(name, MAX_LABEL_CHARS).unwrap_or_else(|| device_id.to_owned()),
            platform: sanitize_str(platform, MAX_PLATFORM_CHARS)
                .unwrap_or_else(|| "unknown".to_owned()),
        });
        self.dirty = true;
    }

    fn release_claim(
        &mut self,
        code_id: u64,
        attempt_id: &str,
        now: i64,
        spend_attempt: bool,
        host_key: &[u8; KEY_LEN],
        profile: &Path,
    ) {
        let matches = self.active_code.as_ref().is_some_and(|code| {
            code.code_id == code_id
                && match &code.phase {
                    CodePhase::Claimed {
                        attempt_id: held, ..
                    }
                    | CodePhase::Asking {
                        attempt_id: held, ..
                    } => held == attempt_id,
                    CodePhase::Open => false,
                }
        });
        if !matches {
            return;
        }

        let (too_many, expired) = {
            let Some(code) = self.active_code.as_mut() else {
                return;
            };
            if spend_attempt {
                code.attempts = code.attempts.saturating_add(1);
            }
            (code.attempts >= PAIRING_ATTEMPTS, now >= code.expires_at)
        };
        if too_many {
            self.end_active_code("attempts", "invalid");
            return;
        }
        if expired {
            self.end_active_code("expired", "invalid");
            return;
        }

        let (mut secret, addresses, expires_at) = {
            let Some(code) = self.active_code.as_mut() else {
                return;
            };
            code.phase = CodePhase::Open;
            (code.secret, code.addresses.clone(), code.expires_at)
        };

        let route = self
            .active_code
            .as_ref()
            .and_then(|code| code.route.as_ref());
        let link_res = pairing_link(host_key, &secret, &addresses, route);
        let direct_web = is_direct_web_enabled(profile);
        let browsers = direct_browser_links(host_key, &secret, &addresses, direct_web);
        zero_bytes(&mut secret);

        let Ok(link) = link_res else {
            self.end_active_code("stopped", "invalid");
            return;
        };

        self.link_revision = self.link_revision.saturating_add(1);
        let link_revision = self.link_revision;
        self.pending_link = Some(PendingInviteLink {
            code_id,
            link_revision,
            link,
            expires_at,
            browsers,
        });
        self.active_pairing = Some(PairingProjection::Waiting {
            code_id,
            link_revision,
            expires_at,
        });
        self.dirty = true;
    }

    fn expire_if_needed(&mut self, now: i64, host_key: &[u8; KEY_LEN], profile: &Path) {
        enum Action {
            None,
            ExpireCode,
            ReleaseTimedOutClaim { code_id: u64, attempt_id: String },
        }

        let action = match &self.active_code {
            None => Action::None,
            Some(code) => match &code.phase {
                CodePhase::Open => {
                    if now >= code.expires_at {
                        Action::ExpireCode
                    } else {
                        Action::None
                    }
                }
                CodePhase::Claimed {
                    attempt_id,
                    hello_deadline,
                } => {
                    if now >= code.expires_at {
                        Action::ExpireCode
                    } else if now >= *hello_deadline {
                        Action::ReleaseTimedOutClaim {
                            code_id: code.code_id,
                            attempt_id: attempt_id.clone(),
                        }
                    } else {
                        Action::None
                    }
                }
                CodePhase::Asking { decision, .. } => {
                    if decision.is_none() && now >= code.expires_at {
                        Action::ExpireCode
                    } else {
                        Action::None
                    }
                }
            },
        };

        match action {
            Action::None => {}
            Action::ExpireCode => {
                self.end_active_code("expired", "invalid");
            }
            Action::ReleaseTimedOutClaim {
                code_id,
                attempt_id,
            } => {
                self.record_attempt_outcome(code_id, attempt_id.clone(), "unavailable");
                self.release_claim(code_id, &attempt_id, now, false, host_key, profile);
            }
        }
    }

    fn end_active_code(&mut self, void_reason: &'static str, attempt_closing: &'static str) {
        let Some(old) = self.active_code.take() else {
            return;
        };
        match &old.phase {
            CodePhase::Claimed { attempt_id, .. } | CodePhase::Asking { attempt_id, .. } => {
                self.record_attempt_outcome(old.code_id, attempt_id.clone(), attempt_closing);
            }
            CodePhase::Open => {}
        }
        self.pending_link = None;
        self.active_pairing = Some(PairingProjection::Void {
            code_id: old.code_id,
            reason: void_reason,
        });
        self.dirty = true;
    }
}

// ---------------------------------------------------------------------------
// Strict hello parsing and helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ParsedHello {
    protocol_min: u64,
    protocol_max: u64,
    client_kind: String,
    client_platform: String,
    data_role: bool,
    device: Option<(String, String)>,
    features: Vec<String>,
    account: Option<String>,
}

fn is_client_field(value: &str) -> bool {
    !value.is_empty() && utf16_len(value) <= MAX_CLIENT_FIELD
}

fn parse_hello(value: &Value) -> Option<ParsedHello> {
    let obj = value.as_object()?;
    if obj.get("type")?.as_str()? != "hello" {
        return None;
    }

    let account = match obj.get("account") {
        None => None,
        Some(Value::String(s)) if is_account_id(s) => Some(s.clone()),
        Some(_) => return None,
    };

    let data_role = match obj.get("role") {
        None => false,
        Some(Value::String(r)) if r == "control" => false,
        Some(Value::String(r)) if r == "data" => true,
        Some(_) => return None,
    };

    let proto = obj.get("protocol")?.as_object()?;
    let protocol_min = json_safe_u64(proto.get("min")?)?;
    let protocol_max = json_safe_u64(proto.get("max")?)?;
    if protocol_min < 1 || protocol_max < 1 || protocol_min > protocol_max {
        return None;
    }

    let client = obj.get("client")?.as_object()?;
    let client_kind = client.get("kind")?.as_str()?;
    let client_version = client.get("version")?.as_str()?;
    let client_platform = client.get("platform")?.as_str()?;
    if !is_client_field(client_kind)
        || !is_client_field(client_version)
        || !is_client_field(client_platform)
    {
        return None;
    }

    let device = obj.get("device").and_then(parse_pairing_device);

    let mut features = Vec::new();
    if let Some(arr) = obj.get("features").and_then(Value::as_array) {
        for item in arr.iter().take(MAX_FEATURES) {
            if let Some(feat) = item.as_str()
                && is_client_field(feat)
                // Side browser is out of scope for native desktop; never forward browser capability.
                && feat != BROWSER_FEATURE
            {
                features.push(feat.to_owned());
            }
        }
    }

    Some(ParsedHello {
        protocol_min,
        protocol_max,
        client_kind: client_kind.to_owned(),
        client_platform: client_platform.to_owned(),
        data_role,
        device,
        features,
        account,
    })
}

fn parse_pairing_device(value: &Value) -> Option<(String, String)> {
    let obj = value.as_object()?;
    let raw_name = obj.get("name")?.as_str()?;
    let model = obj.get("model")?.as_str()?;
    let name = normalize_device_name(raw_name)?;
    is_device_model(model).then(|| (name, model.to_owned()))
}

fn negotiate_protocol(min: u64, max: u64) -> Result<u32, &'static str> {
    let ours_min = u64::from(MIN_PROTOCOL_VERSION);
    let ours_max = u64::from(PROTOCOL_VERSION);
    if max < ours_min {
        return Err("update_client");
    }
    if min > ours_max {
        return Err("update_host");
    }
    Ok(max.min(ours_max) as u32)
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn new_attempt_id() -> Result<String, &'static str> {
    let mut buf = [0u8; ATTEMPT_ID_BYTES];
    getrandom::fill(&mut buf).map_err(|_| REQUEST_FAILED)?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn is_discovery_prologue_message(static_key: &StaticKeypair, message: &[u8]) -> bool {
    let Ok(mut responder) = HandshakeResponder::new(
        ResponderConfig::paired(static_key).with_prologue(DISCOVER_PROLOGUE),
    ) else {
        return false;
    };
    let mut decrypted_static = false;
    let _ = responder.read_message_1(message, |_| {
        decrypted_static = true;
        false
    });
    decrypted_static
}

fn scrub_copy_result(value: &mut Value) {
    if let Some(obj) = value.as_object_mut()
        && let Some(Value::String(link)) = obj.get_mut("link")
    {
        zero_string(link);
    }
}

// Compile-time trait checks for required concurrency guarantees.
const _: fn() = || {
    fn assert_clone_send_sync<T: Clone + Send + Sync>() {}
    fn assert_send<T: Send>() {}
    assert_clone_send_sync::<Pairing>();
    assert_clone_send_sync::<Peer>();
    assert_send::<Attempt>();
};
