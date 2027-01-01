//! Cold inbound webhook config, preflight, auth, rate-limit, and sanitized
//! routing gate for the dormant Rust desktop broker.
//!
//! Current Oinas has no direct local HTTP endpoint for Bot webhooks: calls
//! arrive over the outbound connector WebSocket (`/v1/host`) as JSON `webhook`
//! frames (`src/agent-host/bots/webhooks.ts`). Evaluates registered non-script
//! Bot webhooks only; secrets are loaded ephemerally per call and scrubbed.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::{fmt, sync::LazyLock};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub mod connector;
pub mod route;
pub mod state;
pub mod target;

#[cfg(test)]
mod tests;

use crate::desktop::account::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, zero_string,
};

use super::project::{StoredBot, StoredBotGrant, parse_stored_bot};
use super::storage::{MAX_SMALL_JSON_BYTES, load_bot_dirs, read_safe_json, validate_profile_root};

pub const WEBHOOK_SIGNATURE_WINDOW_MS: i64 = 5 * 60_000;
pub const WEBHOOK_SEEN_MS: i64 = 10 * 60_000;
pub const GITHUB_WEBHOOK_SEEN_MS: i64 = 30 * 24 * 60 * 60_000;
pub const MAX_SIGNED_WEBHOOK_SEEN: usize = 4096;
pub const MAX_BODY_BYTES: usize = 64 * 1024;

static SENSITIVE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(?:^|[-_])(token|secret|signature|sig|api[-_]?key|",
        r"auth|authorization|passwd|password|credential)(?:$|[-_\d])"
    ))
    .expect("sensitive-name regex")
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookAuthMode {
    Signature,
    Token,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookIngress {
    None,
    OfficialConnectors,
    OwnRelay,
    OfficialOrOwnRelay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InboundConfig {
    pub direct_http_supported: bool,
    pub ingress: WebhookIngress,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InboundPreflight {
    DormantNoWebhooks(InboundConfig),
    DormantDisabled(InboundConfig),
    DormantNoRoute(InboundConfig),
    Ready(InboundGate),
    Unsupported(&'static str),
}

/// Validated inbound webhook request. `Debug` omits headers, query, and body.
#[derive(Clone, PartialEq, Eq)]
pub struct InboundRequest {
    delivery_id: String,
    entry_id: String,
    method: &'static str,
    headers: BTreeMap<String, String>,
    query: Option<String>,
    body: Vec<u8>,
    received_at: i64,
}

impl fmt::Debug for InboundRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InboundRequest")
            .field("delivery_id", &self.delivery_id)
            .field("entry_id", &self.entry_id)
            .field("method", &self.method)
            .field("headers", &self.headers.len())
            .field("body_len", &self.body.len())
            .finish()
    }
}

impl InboundRequest {
    pub fn from_parts(
        delivery_id: String,
        entry_id: String,
        method: &str,
        headers: BTreeMap<String, String>,
        query: Option<String>,
        body: Vec<u8>,
        received_at: i64,
    ) -> Result<Self, &'static str> {
        let e = "invalid_webhook_request";
        let method = match method {
            "POST" => "POST",
            "PUT" => "PUT",
            "PATCH" => "PATCH",
            _ => return Err(e),
        };
        let d_ok = delivery_id
            .strip_prefix("wh_")
            .is_some_and(|r| is_id(r, 1, 64, false));
        if !d_ok
            || !is_id(&entry_id, 16, 64, true)
            || body.len() > MAX_BODY_BYTES
            || headers.len() > 64
        {
            return Err(e);
        }
        let (mut lowered, mut chars) = (BTreeMap::new(), 0usize);
        for (k, v) in headers {
            chars += k.encode_utf16().count() + v.encode_utf16().count();
            if chars > 8192 {
                return Err(e);
            }
            lowered.insert(k.to_ascii_lowercase(), v);
        }
        let query = match query {
            Some(q) if q.encode_utf16().count() > 4096 => return Err(e),
            Some(q) => {
                let s = q.strip_prefix('?').unwrap_or(&q);
                (!s.is_empty()).then(|| s.to_owned())
            }
            None => None,
        };
        let received_at = received_at.max(0);
        Ok(Self {
            delivery_id,
            entry_id,
            method,
            headers: lowered,
            query,
            body,
            received_at,
        })
    }

    pub fn parse_connector_frame(text: &str) -> Result<Option<Self>, &'static str> {
        let v: Value = serde_json::from_str(text).map_err(|_| "invalid_connector_frame")?;
        if v["type"].as_str().ok_or("invalid_connector_frame")? != "webhook" {
            return Ok(None);
        }
        let e = "invalid_webhook_frame";
        let b64 = v["bodyBase64"]
            .as_str()
            .filter(|s| s.len() <= 96 * 1024)
            .ok_or(e)?;
        let body = STANDARD.decode(b64).map_err(|_| e)?;
        let query = match v.get("query") {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err(e),
        };
        let raw_h = v["headers"]
            .as_object()
            .filter(|m| m.len() <= 64)
            .ok_or(e)?;
        let mut headers = BTreeMap::new();
        for (k, val) in raw_h {
            headers.insert(k.clone(), val.as_str().ok_or(e)?.to_owned());
        }
        let (d, id, m) = (
            v["deliveryId"].as_str().ok_or(e)?,
            v["entryId"].as_str().ok_or(e)?,
            v["method"].as_str().ok_or(e)?,
        );
        let ts = v["receivedAt"].as_i64().unwrap_or(0);
        Self::from_parts(d.into(), id.into(), m, headers, query, body, ts)
            .map(Some)
            .map_err(|_| e)
    }

    pub fn delivery_id(&self) -> &str {
        &self.delivery_id
    }
    pub fn entry_id(&self) -> &str {
        &self.entry_id
    }
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AdmittedWebhook {
    pub delivery_id: String,
    pub bot_id: String,
    pub entry_id: String,
    pub method: &'static str,
    pub auth_kind: &'static str,
    pub session_key: Option<String>,
    pub session_reset: bool,
    pub repeat_id: Option<String>,
    pub sanitized_headers: BTreeMap<String, String>,
    pub sanitized_query: BTreeMap<String, Vec<String>>,
    pub received_at: i64,
}

impl fmt::Debug for AdmittedWebhook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdmittedWebhook")
            .field("method", &self.method)
            .field("auth_kind", &self.auth_kind)
            .field("received_at", &self.received_at)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    Admitted(AdmittedWebhook),
    InvalidSignature,
    RateLimited,
    Rejected {
        cause: Option<&'static str>,
        reason: String,
    },
}

impl Admission {
    pub fn http_status(&self) -> u16 {
        match self {
            Self::Admitted(_) => 202,
            Self::InvalidSignature => 401,
            Self::RateLimited => 429,
            Self::Rejected { .. } => 409,
        }
    }

    pub fn ack_frame(&self, id: &str) -> String {
        match self {
            Self::Admitted(_) => format_ack_frame(id, "accepted", ""),
            Self::InvalidSignature => format_ack_frame(id, "invalid_signature", ""),
            Self::RateLimited => format_ack_frame(id, "rate_limited", ""),
            Self::Rejected { reason, .. } => format_ack_frame(id, "rejected", reason),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedWebhookDedupSpec {
    pub key: String,
    pub ttl_ms: i64,
}

/// Non-cloneable ownership lease for an in-flight signed delivery.
/// Settle once via `InboundGate::settle_delivery`.
#[derive(Debug, PartialEq, Eq)]
pub struct SignedDeliveryLease {
    key: String,
    token: u64,
}

impl SignedDeliveryLease {
    pub fn dedup_key(&self) -> &str {
        &self.key
    }
}

/// Outcome of routing an admitted webhook delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Accepted,
    RepeatAccepted,
    RateLimited,
    Rejected {
        cause: Option<&'static str>,
        reason: String,
    },
    Failed,
}

impl DeliveryOutcome {
    pub fn is_accepted(&self) -> bool {
        matches!(self, Self::Accepted | Self::RepeatAccepted)
    }

    pub fn http_status(&self) -> Option<u16> {
        match self {
            Self::Accepted | Self::RepeatAccepted => Some(202),
            Self::RateLimited => Some(429),
            Self::Rejected { .. } => Some(409),
            Self::Failed => None,
        }
    }

    pub fn ack_frame(&self, id: &str) -> Option<String> {
        match self {
            Self::Accepted | Self::RepeatAccepted => Some(format_ack_frame(id, "accepted", "")),
            Self::RateLimited => Some(format_ack_frame(id, "rate_limited", "")),
            Self::Rejected { reason, .. } => Some(format_ack_frame(id, "rejected", reason)),
            Self::Failed => None,
        }
    }
}

/// Settlement result returned to the broker for a primary delivery and any coalesced waiters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettledDelivery {
    pub primary_delivery_id: String,
    pub outcome: DeliveryOutcome,
    pub waiter_delivery_ids: Vec<String>,
    pub waiter_outcome: DeliveryOutcome,
    pub persisted_changed: bool,
}

/// Broker gate decision with signed-delivery idempotency and in-flight coalescing.
#[derive(Debug, PartialEq, Eq)]
pub enum DeliveryGate {
    Execute {
        webhook: AdmittedWebhook,
        lease: Option<SignedDeliveryLease>,
    },
    RepeatAccepted {
        delivery_id: String,
        bot_id: String,
        entry_id: String,
        auth_kind: &'static str,
    },
    InFlight {
        delivery_id: String,
        primary_delivery_id: String,
        bot_id: String,
        entry_id: String,
        auth_kind: &'static str,
        dedup_key: String,
    },
    Denied(Admission),
}

impl DeliveryGate {
    pub fn ack_frame(&self, delivery_id: &str) -> Option<String> {
        match self {
            Self::RepeatAccepted { .. } => DeliveryOutcome::RepeatAccepted.ack_frame(delivery_id),
            Self::Denied(admission) => Some(admission.ack_frame(delivery_id)),
            Self::Execute { .. } | Self::InFlight { .. } => None,
        }
    }
}

/// Derives the signed-delivery replay dedup key and retention TTL matching
/// `signedWebhookDedupFor` in `src/agent-host/bots/webhook-dedup.ts`.
pub fn signed_webhook_dedup_for(
    entry_id: &str,
    auth_kind: &str,
    req: &InboundRequest,
) -> Option<SignedWebhookDedupSpec> {
    if !is_signed_hook_id(entry_id) {
        return None;
    }
    match auth_kind {
        "kettu" => {
            let sig = req
                .headers
                .get("x-kettu-signature")?
                .trim()
                .to_ascii_lowercase();
            if sig.is_empty() {
                return None;
            }
            Some(SignedWebhookDedupSpec {
                key: format!("kettu:{entry_id}:{}", sha256_hex(&[sig.as_bytes()])),
                ttl_ms: WEBHOOK_SEEN_MS,
            })
        }
        "github" => {
            let sig = req
                .headers
                .get("x-hub-signature-256")?
                .trim()
                .to_ascii_lowercase();
            if sig.is_empty() {
                return None;
            }
            Some(SignedWebhookDedupSpec {
                key: format!(
                    "github:{entry_id}:{}",
                    sha256_hex(&[sig.as_bytes(), b"\0", &req.body])
                ),
                ttl_ms: GITHUB_WEBHOOK_SEEN_MS,
            })
        }
        "gitee" => {
            let stamp = req.headers.get("x-gitee-timestamp")?.trim();
            let token = req.headers.get("x-gitee-token")?.trim();
            if stamp.is_empty() || token.is_empty() {
                return None;
            }
            Some(SignedWebhookDedupSpec {
                key: format!(
                    "gitee:{entry_id}:{}",
                    sha256_hex(&[stamp.as_bytes(), b"\n", token.as_bytes(), b"\0", &req.body])
                ),
                ttl_ms: WEBHOOK_SEEN_MS,
            })
        }
        _ => None,
    }
}

/// Validates persisted `webhookSignedSeen` replay markers matching
/// `parseSignedWebhookSeen` in `src/agent-host/bots/webhook-dedup.ts`.
pub fn parse_signed_webhook_seen(raw: &Value) -> BTreeMap<String, i64> {
    let Some(obj) = raw.as_object() else {
        return BTreeMap::new();
    };
    let mut entries: Vec<(String, i64)> = Vec::new();
    for (key, value) in obj {
        if signed_key_hook_id(key).is_none() {
            continue;
        }
        let Some(until) = parse_seen_until(value) else {
            continue;
        };
        entries.push((key.clone(), until));
    }
    if entries.len() > MAX_SIGNED_WEBHOOK_SEEN {
        entries.sort_unstable_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let drop = entries.len() - MAX_SIGNED_WEBHOOK_SEEN;
        entries.drain(..drop);
    }
    entries.into_iter().collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InFlightEntry {
    token: u64,
    primary_delivery_id: String,
    ttl_ms: i64,
    waiters: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SignedDedupState {
    seen: HashMap<String, i64>,
    in_flight: HashMap<String, InFlightEntry>,
    next_token: u64,
    max_entries: usize,
}

impl Default for SignedDedupState {
    fn default() -> Self {
        Self {
            seen: HashMap::new(),
            in_flight: HashMap::new(),
            next_token: 0,
            max_entries: MAX_SIGNED_WEBHOOK_SEEN,
        }
    }
}

impl SignedDedupState {
    fn prune(&mut self, now_ms: i64) {
        self.seen.retain(|_, until| *until > now_ms);
    }

    fn trim(&mut self) {
        if self.seen.len() <= self.max_entries {
            return;
        }
        let mut by_expiry: Vec<(i64, String)> = self
            .seen
            .iter()
            .map(|(k, &until)| (until, k.clone()))
            .collect();
        by_expiry.sort_unstable();
        let drop = self.seen.len() - self.max_entries;
        for (_, key) in by_expiry.into_iter().take(drop) {
            self.seen.remove(&key);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HookEntry {
    bot_id: String,
    enabled: bool,
    auth_mode: WebhookAuthMode,
    auth_header: Option<String>,
    calls_per_minute: Option<u32>,
    blocked_cause: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundGate {
    config: InboundConfig,
    entries: HashMap<String, HookEntry>,
    traffic: HashMap<String, VecDeque<(i64, u32)>>,
    dedup: SignedDedupState,
}

impl InboundGate {
    /// External configuration changes must not let a formerly unauthenticated
    /// entry keep accepting calls after the owner enables authentication.
    pub fn current(&self, profile: &Path, raw: &Value, access: &target::Grant) -> bool {
        if !access.current(profile, raw) {
            return false;
        }
        matches!(preflight(profile,raw), Ok(InboundPreflight::Ready(now))
            if self.entries == now.entries && self.config == now.config)
    }

    pub fn config(&self) -> InboundConfig {
        self.config
    }

    pub fn enabled_entry_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self
            .entries
            .iter()
            .filter(|(_, e)| e.enabled)
            .map(|(k, _)| k.as_str())
            .collect();
        ids.sort_unstable();
        ids
    }

    pub fn in_flight_count(&self) -> usize {
        self.dedup.in_flight.len()
    }

    pub fn signed_seen_count(&self) -> usize {
        self.dedup.seen.len()
    }

    pub fn admit(
        &mut self,
        profile: &Path,
        req: &InboundRequest,
        now_ms: i64,
    ) -> Result<Admission, &'static str> {
        self.admit_with_cipher(profile, req, now_ms, &SystemCredentialCipher)
    }

    pub fn admit_with_cipher(
        &mut self,
        profile: &Path,
        req: &InboundRequest,
        now_ms: i64,
        cipher: &dyn CredentialCipher,
    ) -> Result<Admission, &'static str> {
        let (entry, auth_kind, secret) =
            match self.authenticate_and_charge(profile, req, now_ms, cipher)? {
                Ok(ok) => ok,
                Err(denied) => return Ok(denied),
            };
        match build_admitted(req, entry, auth_kind, secret) {
            Ok(webhook) => Ok(Admission::Admitted(webhook)),
            Err(denied) => Ok(denied),
        }
    }

    pub fn gate_delivery(
        &mut self,
        profile: &Path,
        req: &InboundRequest,
        now_ms: i64,
    ) -> Result<DeliveryGate, &'static str> {
        self.gate_delivery_with_cipher(profile, req, now_ms, &SystemCredentialCipher)
    }

    pub fn gate_delivery_with_cipher(
        &mut self,
        profile: &Path,
        req: &InboundRequest,
        now_ms: i64,
        cipher: &dyn CredentialCipher,
    ) -> Result<DeliveryGate, &'static str> {
        let (entry, auth_kind, secret) =
            match self.authenticate_and_charge(profile, req, now_ms, cipher)? {
                Ok(ok) => ok,
                Err(denied) => return Ok(DeliveryGate::Denied(denied)),
            };
        let Some(spec) = signed_webhook_dedup_for(&req.entry_id, auth_kind, req) else {
            return Ok(match build_admitted(req, entry, auth_kind, secret) {
                Ok(webhook) => DeliveryGate::Execute {
                    webhook,
                    lease: None,
                },
                Err(denied) => DeliveryGate::Denied(denied),
            });
        };
        self.dedup.prune(now_ms);
        if self.dedup.seen.contains_key(&spec.key) {
            drop(secret);
            return Ok(DeliveryGate::RepeatAccepted {
                delivery_id: req.delivery_id.clone(),
                bot_id: entry.bot_id,
                entry_id: req.entry_id.clone(),
                auth_kind,
            });
        }
        if let Some(flight) = self.dedup.in_flight.get_mut(&spec.key) {
            if flight.primary_delivery_id != req.delivery_id
                && !flight.waiters.iter().any(|id| id == &req.delivery_id)
            {
                flight.waiters.push(req.delivery_id.clone());
            }
            let primary_delivery_id = flight.primary_delivery_id.clone();
            drop(secret);
            return Ok(DeliveryGate::InFlight {
                delivery_id: req.delivery_id.clone(),
                primary_delivery_id,
                bot_id: entry.bot_id,
                entry_id: req.entry_id.clone(),
                auth_kind,
                dedup_key: spec.key,
            });
        }
        let webhook = match build_admitted(req, entry, auth_kind, secret) {
            Ok(w) => w,
            Err(denied) => return Ok(DeliveryGate::Denied(denied)),
        };
        self.dedup.next_token = self.dedup.next_token.wrapping_add(1).max(1);
        let token = self.dedup.next_token;
        self.dedup.in_flight.insert(
            spec.key.clone(),
            InFlightEntry {
                token,
                primary_delivery_id: req.delivery_id.clone(),
                ttl_ms: spec.ttl_ms,
                waiters: Vec::new(),
            },
        );
        Ok(DeliveryGate::Execute {
            webhook,
            lease: Some(SignedDeliveryLease {
                key: spec.key,
                token,
            }),
        })
    }

    /// Settles an in-flight signed delivery lease. Only accepted outcomes record a
    /// replay marker; failed or rejected attempts clear in-flight state without
    /// poisoning dedup so retries can execute fresh.
    pub fn settle_delivery(
        &mut self,
        lease: SignedDeliveryLease,
        outcome: DeliveryOutcome,
        now_ms: i64,
    ) -> Option<SettledDelivery> {
        let matches = self
            .dedup
            .in_flight
            .get(&lease.key)
            .is_some_and(|flight| flight.token == lease.token);
        if !matches {
            return None;
        }
        let flight = self.dedup.in_flight.remove(&lease.key)?;
        let mut persisted_changed = false;
        if outcome.is_accepted() {
            self.dedup.prune(now_ms);
            self.dedup
                .seen
                .insert(lease.key, now_ms.saturating_add(flight.ttl_ms));
            self.dedup.trim();
            persisted_changed = true;
        }
        let waiter_outcome = if outcome.is_accepted() {
            DeliveryOutcome::RepeatAccepted
        } else {
            outcome.clone()
        };
        Some(SettledDelivery {
            primary_delivery_id: flight.primary_delivery_id,
            outcome,
            waiter_delivery_ids: flight.waiters,
            waiter_outcome,
            persisted_changed,
        })
    }

    /// Restores unexpired replay markers for still-registered webhooks.
    pub fn import_signed_seen(&mut self, saved: &BTreeMap<String, i64>, now_ms: i64) {
        self.dedup.seen.clear();
        for (key, &until) in saved {
            if until <= now_ms {
                continue;
            }
            let Some(hook_id) = signed_key_hook_id(key) else {
                continue;
            };
            if !self.entries.contains_key(hook_id) {
                continue;
            }
            self.dedup.seen.insert(key.clone(), until);
        }
        self.dedup.trim();
    }

    /// Validates and restores persisted `webhookSignedSeen` JSON matching TypeScript runtime state.
    pub fn import_signed_seen_json(&mut self, raw: &Value, now_ms: i64) {
        let parsed = parse_signed_webhook_seen(raw);
        self.import_signed_seen(&parsed, now_ms);
    }

    /// Prunes expired replay markers and returns the remaining entries for persistence.
    pub fn export_signed_seen(&mut self, now_ms: i64) -> BTreeMap<String, i64> {
        self.dedup.prune(now_ms);
        self.dedup
            .seen
            .iter()
            .map(|(k, &until)| (k.clone(), until))
            .collect()
    }

    /// Exports unexpired replay markers as a JSON object matching `BotRuntimeState.webhookSignedSeen`.
    pub fn export_signed_seen_json(&mut self, now_ms: i64) -> Value {
        let mut map = Map::new();
        for (k, until) in self.export_signed_seen(now_ms) {
            map.insert(k, Value::from(until));
        }
        Value::Object(map)
    }

    /// Drops stored replay markers for a removed or secret-rotated webhook entry.
    pub fn remove_hook_signed_seen(&mut self, entry_id: &str) -> bool {
        let before = self.dedup.seen.len();
        self.dedup
            .seen
            .retain(|key, _| signed_key_hook_id(key) != Some(entry_id));
        self.dedup.seen.len() != before
    }

    /// Clears all in-memory replay markers and in-flight entries.
    pub fn clear_signed_seen(&mut self) {
        self.dedup.seen.clear();
        self.dedup.in_flight.clear();
    }

    fn authenticate_and_charge(
        &mut self,
        profile: &Path,
        req: &InboundRequest,
        now_ms: i64,
        cipher: &dyn CredentialCipher,
    ) -> Result<Result<(HookEntry, &'static str, Option<SecretBytes>), Admission>, &'static str>
    {
        let rej = |cause, msg: &str| {
            Ok(Err(Admission::Rejected {
                cause,
                reason: msg.into(),
            }))
        };
        let Some(entry) = self.entries.get(&req.entry_id).cloned() else {
            return rej(None, "No webhook entry has this address.");
        };
        // Read secret ephemerally before mutating rate limits; fail closed on store error.
        let secret = match entry.auth_mode {
            WebhookAuthMode::None => None,
            _ => match read_secret(profile, &req.entry_id, cipher)? {
                Some(s) => Some(s),
                None => return rej(Some("no_secret"), "This entry has no secret."),
            },
        };
        let Some(auth_kind) = check_auth(req, secret.as_ref(), now_ms, &entry) else {
            return Ok(Err(Admission::InvalidSignature));
        };
        if let Some(cause) = entry.blocked_cause {
            return rej(Some(cause), "This webhook is not taking calls.");
        }
        let sec = now_ms.div_euclid(1000);
        let ring = self.traffic.entry(req.entry_id.clone()).or_default();
        ring.retain(|&(at, _)| at > sec - 60 && at <= sec);
        let used: u64 = ring.iter().map(|&(_, c)| u64::from(c)).sum();
        if entry.calls_per_minute.is_some_and(|m| used >= u64::from(m)) {
            return Ok(Err(Admission::RateLimited));
        }
        match ring.back_mut() {
            Some(last) if last.0 == sec => last.1 = last.1.saturating_add(1),
            _ => ring.push_back((sec, 1)),
        }
        Ok(Ok((entry, auth_kind, secret)))
    }
}

fn format_ack_frame(id: &str, status: &str, reason: &str) -> String {
    let s = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let clipped: String = s.chars().take(200).collect();
    if clipped.is_empty() {
        json!({"type":"webhook_ack","deliveryId":id,"status":status}).to_string()
    } else {
        json!({"type":"webhook_ack","deliveryId":id,"status":status,"reason":clipped}).to_string()
    }
}

fn build_admitted(
    req: &InboundRequest,
    entry: HookEntry,
    auth_kind: &'static str,
    secret: Option<SecretBytes>,
) -> Result<AdmittedWebhook, Admission> {
    let Some((session_key, session_reset)) = resolve_session_key(req) else {
        drop(secret);
        return Err(Admission::Rejected {
            cause: Some("bad_key"),
            reason: "Invalid sessionKey.".into(),
        });
    };
    let repeat_id = htok(req.headers.get("x-github-delivery"))
        .or_else(|| htok(req.headers.get("x-kettu-delivery")));
    let (sanitized_headers, sanitized_query) =
        sanitize_payload(req, entry.auth_header.as_deref(), secret.as_ref());
    drop(secret);
    Ok(AdmittedWebhook {
        delivery_id: req.delivery_id.clone(),
        bot_id: entry.bot_id,
        entry_id: req.entry_id.clone(),
        method: req.method,
        auth_kind,
        session_key,
        session_reset,
        repeat_id,
        sanitized_headers,
        sanitized_query,
        received_at: req.received_at,
    })
}

impl InboundConfig {
    pub fn parse(profile: &Path, raw: &Value) -> Result<Self, &'static str> {
        let exists = validate_profile_root(profile)?;
        if !raw.is_null() && !raw.is_object() {
            return Err("invalid_request");
        }
        if !raw["version"].is_null() && raw["version"] != 1 {
            return Err(if raw["version"].is_i64() || raw["version"].is_u64() {
                "unsupported_version"
            } else {
                "invalid_request"
            });
        }
        let bad = raw["unread"] == true
            || ["onboarding", "cloud", "remote", "hosting"]
                .iter()
                .any(|k| !raw[k].is_null() && !raw[k].is_object());
        if bad {
            return Err("invalid_request");
        }
        let ob = &raw["onboarding"];
        let step = match &ob["step"] {
            Value::Null => "",
            Value::String(s) => s,
            _ => return Err("invalid_request"),
        };
        let onboard =
            ob.is_null() || jbool(&ob["done"], false)? || matches!(step, "sign-in" | "agents");
        let cloud_eff = onboard && jbool(&raw["cloud"]["enabled"], true)?;
        let r = raw
            .get("hosting")
            .filter(|v| !v.is_null())
            .unwrap_or(&raw["remote"]);
        let official = jbool(&r["officialRelay"], true)?;
        let relay_id = match &r["webhookRelayId"] {
            Value::Null => None,
            Value::String(s) if is_relay_id(s) => Some(s.as_str()),
            _ => return Err("invalid_request"),
        };
        let (mut own_ids, mut saw) = (Vec::new(), false);
        if !r["ownRelays"].is_null() {
            let arr = r["ownRelays"].as_array().ok_or("invalid_request")?;
            saw = !arr.is_empty();
            for item in arr {
                if !item.is_object() {
                    return Err("invalid_request");
                }
                let id = item["id"]
                    .as_str()
                    .filter(|i| *i == "default" || is_relay_id(i));
                if jbool(&item["enabled"], false)?
                    && let Some(id) = id
                    && item["url"].as_str().is_some_and(valid_origin)
                {
                    own_ids.push(id);
                }
            }
        }
        if !saw
            && (jbool(&r["ownRelayEnabled"], r["relay"] == "own")?
                || jbool(&r["ownRelay"]["enabled"], false)?)
            && r["ownRelay"]["url"].as_str().is_some_and(valid_origin)
        {
            own_ids.push("default");
        }
        let signed_in = exists && has_signed_in_account(profile)?;
        let scoped = relay_id.map_or(!own_ids.is_empty(), |b| own_ids.contains(&b));
        let ingress = match (scoped, cloud_eff && signed_in, official) {
            (true, true, true) => WebhookIngress::OfficialOrOwnRelay,
            (true, _, _) => WebhookIngress::OwnRelay,
            (false, true, _) => WebhookIngress::OfficialConnectors,
            (false, false, _) => WebhookIngress::None,
        };
        Ok(Self {
            direct_http_supported: false,
            ingress,
        })
    }
}

pub fn preflight(profile: &Path, raw: &Value) -> Result<InboundPreflight, &'static str> {
    preflight_with_cipher(profile, raw, &SystemCredentialCipher)
}

/// A single connector owns all entries for this host. Leave the entire
/// registration with the live service if any entry needs its policy engine.
pub fn native_supported(profile: &Path, raw: &Value) -> bool {
    matches!(preflight(profile, raw), Ok(InboundPreflight::Ready(_)))
        && state::work::supported(profile).is_ok()
}

pub fn preflight_with_cipher(
    profile: &Path,
    raw: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<InboundPreflight, &'static str> {
    use InboundPreflight::*;
    let config = InboundConfig::parse(profile, raw)?;
    if !validate_profile_root(profile)? {
        return Ok(DormantNoWebhooks(config));
    }
    let mut entries = HashMap::new();
    for dir in &load_bot_dirs(profile)? {
        let bot = parse_stored_bot(&dir.raw_json, &dir.id, &[])?;
        let bad = bot.is_external
            || bot.legacy_topics
            || bot.legacy_limits
            || bot.legacy_grants
            || bot.relocated_leaving;
        if bad {
            return Ok(Unsupported("bot_requires_migration"));
        }
        for (id, hook) in parse_bot_webhooks(&dir.raw_json, &bot) {
            if entries.insert(id, hook).is_some() {
                return Ok(Unsupported("duplicate_entry_id"));
            }
        }
    }
    if entries.is_empty() {
        return Ok(DormantNoWebhooks(config));
    }
    if !entries.values().any(|e| e.enabled) {
        return Ok(DormantDisabled(config));
    }
    if config.ingress == WebhookIngress::None {
        return Ok(DormantNoRoute(config));
    }
    if config.ingress != WebhookIngress::OfficialConnectors
        && !target::can_probe(profile, raw, cipher)
    {
        return Ok(Unsupported("own_relay_capability_unprobed"));
    }
    let need_sec = entries
        .values()
        .any(|e| e.enabled && e.auth_mode != WebhookAuthMode::None);
    if need_sec && read_secret(profile, "", cipher).is_err() {
        return Ok(Unsupported("secret_store_unavailable"));
    }
    Ok(Ready(InboundGate {
        config,
        entries,
        traffic: HashMap::new(),
        dedup: SignedDedupState::default(),
    }))
}

fn has_signed_in_account(profile: &Path) -> Result<bool, &'static str> {
    let Some(v) = read_safe_json(profile, &["remote", "account.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(false);
    };
    let ok = |x: &Value, m| {
        x.as_str()
            .is_some_and(|s| (1..=m).contains(&s.trim().len()) && !s.contains(['\r', '\n', '\0']))
    };
    Ok(v["version"] == 1
        && ok(&v["token"], 8192)
        && ok(&v["subscription"], 64)
        && v["encrypted"].is_boolean()
        && v["plainText"].is_boolean()
        && ok(&v["profile"]["id"], 1024)
        && ok(&v["profile"]["email"], 1024))
}

fn parse_bot_webhooks(raw_bot: &Value, bot: &StoredBot) -> Vec<(String, HookEntry)> {
    let Some(items) = raw_bot["webhooks"].as_array() else {
        return Vec::new();
    };
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for item in items.iter().filter(|v| v.is_object()) {
        let id = item["id"].as_str().unwrap_or("");
        let has = |k| item[k].as_str().is_some_and(|s| !s.trim().is_empty());
        if !is_id(id, 16, 64, true)
            || !has("name")
            || !has("instruction")
            || !seen.insert(id.to_owned())
        {
            continue;
        }
        let p = &item["project"];
        let grant_ok = !p.is_object()
            || match (
                p["path"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= 4096),
                &p["hostId"],
            ) {
                (Some(path), Value::Null) => grant_covers(&bot.grants, None, path),
                (Some(path), Value::String(h)) if (1..=128).contains(&h.len()) => {
                    grant_covers(&bot.grants, Some(h), path)
                }
                _ => true,
            };
        let enabled = item["enabled"].as_bool() != Some(false);
        let blocked_cause = (!enabled)
            .then_some("off")
            .or(bot.paused.then_some("paused"))
            .or(bot.collab.private.then_some("private"))
            .or((!grant_ok).then_some("grant_gone"));
        let auth_header = item["authHeader"]
            .as_str()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|l| is_id(l, 1, 64, false));
        let calls_per_minute = item["callsPerMinute"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| (1..=10_000).contains(&n));
        let auth_mode = match item["authMode"].as_str() {
            Some("token") => WebhookAuthMode::Token,
            Some("none") => WebhookAuthMode::None,
            _ => WebhookAuthMode::Signature,
        };
        let entry = HookEntry {
            bot_id: bot.id.clone(),
            enabled,
            auth_mode,
            auth_header,
            calls_per_minute,
            blocked_cause,
        };
        out.push((id.to_owned(), entry));
    }
    out
}

fn grant_covers(grants: &[StoredBotGrant], host: Option<&str>, target: &str) -> bool {
    let inside = |cand: &str, root: &str, w: bool| {
        let (sep, min) = if w { ('\\', 3) } else { ('/', 1) };
        let norm = |s: &str| {
            let mut s = if w {
                s.trim().replace('/', "\\").to_ascii_lowercase()
            } else {
                s.trim().into()
            };
            while s.len() > min && s.ends_with(sep) {
                s.pop();
            }
            s
        };
        let (c, r) = (norm(cand), norm(root));
        c == r
            || (r.ends_with(sep) && c.starts_with(&r))
            || c.strip_prefix(&r).is_some_and(|t| t.starts_with(sep))
    };
    let (win, posix) = (
        host.is_some() || cfg!(windows),
        host.is_some() || !cfg!(windows),
    );
    grants.iter().any(|g| match g {
        StoredBotGrant::Computer { host_id, .. } => host_id.as_deref() == host,
        StoredBotGrant::Project { host_id, path, .. }
        | StoredBotGrant::Folder { host_id, path, .. }
            if host_id.as_deref() == host =>
        {
            (win && inside(target, path, true)) || (posix && inside(target, path, false))
        }
        _ => false,
    })
}

fn read_secret(
    profile: &Path,
    entry_id: &str,
    cipher: &dyn CredentialCipher,
) -> Result<Option<SecretBytes>, &'static str> {
    let Some(raw) = read_safe_json(profile, &["market-keys.json"], MAX_SMALL_JSON_BYTES * 8)?
    else {
        return Ok(None);
    };
    let (ver, enc) = (
        raw["version"].as_i64().ok_or("request_failed")?,
        raw["encrypted"].as_bool().ok_or("request_failed")?,
    );
    if !(1..=3).contains(&ver) {
        return Err("unsupported_version");
    }
    if enc && !cipher.available() {
        return Err("operation_restricted");
    }
    if ver == 1 {
        return Ok(None);
    }
    let decoded: Value = if !enc {
        if !raw["contents"].is_object() {
            return Err("request_failed");
        }
        raw["contents"].clone()
    } else {
        let sealed = raw["contents"]
            .as_str()
            .filter(|s| s.len() <= 64 * 1024 * 1024)
            .ok_or("request_failed")?;
        let ct = STANDARD.decode(sealed).map_err(|_| "request_failed")?;
        let plain = SecretBytes::new(cipher.decrypt(&ct).map_err(|_| "request_failed")?);
        serde_json::from_slice(plain.as_bytes()).map_err(|_| "request_failed")?
    };
    if !decoded.is_object() {
        return Err("request_failed");
    }
    if decoded["botWebhookSecrets"].is_null() {
        return Ok(None);
    }
    let mut map: HashMap<String, String> =
        serde_json::from_value(decoded["botWebhookSecrets"].clone())
            .map_err(|_| "request_failed")?;
    let bad = map.len() > 2000
        || map
            .iter()
            .any(|(k, v)| !is_id(k, 16, 64, true) || v.is_empty() || v.len() > 8192);
    let matched = (!bad && !entry_id.is_empty())
        .then(|| {
            map.remove(entry_id)
                .map(|s| SecretBytes::new(s.into_bytes()))
        })
        .flatten();
    for (_, mut v) in map.drain() {
        zero_string(&mut v);
    }
    if bad {
        Err("request_failed")
    } else {
        Ok(matched)
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    bool::from(a.ct_eq(b))
}

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

fn strip_bearer(t: &str) -> Option<&str> {
    (t.len() >= 7
        && t.as_bytes()[..6].eq_ignore_ascii_case(b"bearer")
        && t[6..].starts_with(char::is_whitespace))
    .then(|| t[6..].trim())
    .filter(|s| !s.is_empty())
}

fn check_auth(
    req: &InboundRequest,
    sec: Option<&SecretBytes>,
    now_ms: i64,
    entry: &HookEntry,
) -> Option<&'static str> {
    if entry.auth_mode == WebhookAuthMode::None {
        return Some("none");
    }
    let (sec, h) = (sec?.as_bytes(), &req.headers);
    let same = |g: &str, e: &[u8]| !g.trim().is_empty() && ct_eq(g.trim().as_bytes(), e);
    let hex = |parts: &[&[u8]]| -> String {
        hmac_sha256(sec, parts)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    // Calls with Kettu headers are strictly bound to them and cannot fall back.
    if h.contains_key("x-kettu-signature") || h.contains_key("x-kettu-timestamp") {
        let (sig, ts_s) = (
            h.get("x-kettu-signature")?.trim().to_ascii_lowercase(),
            h.get("x-kettu-timestamp")?.trim(),
        );
        let ts: i64 = ((1..=12).contains(&ts_s.len()) && ts_s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| ts_s.parse().ok())??;
        if now_ms.abs_diff(ts.checked_mul(1000)?) > WEBHOOK_SIGNATURE_WINDOW_MS as u64 {
            return None;
        }
        let exp = format!("sha256={}", hex(&[format!("{ts}.").as_bytes(), &req.body]));
        return ct_eq(sig.as_bytes(), exp.as_bytes()).then_some("kettu");
    }
    if let Some(gh) = h.get("x-hub-signature-256") {
        if ct_eq(
            gh.trim().to_ascii_lowercase().as_bytes(),
            format!("sha256={}", hex(&[&req.body])).as_bytes(),
        ) {
            return Some("github");
        }
    } else if let (Some(raw_ts), Some(tok)) = (h.get("x-gitee-timestamp"), h.get("x-gitee-token")) {
        let ts = raw_ts.trim();
        if (10..=15).contains(&ts.len())
            && ts.bytes().all(|b| b.is_ascii_digit())
            && let Ok(n) = ts.parse::<i64>()
            && let Some(ms) = if ts.len() <= 10 {
                n.checked_mul(1000)
            } else {
                Some(n)
            }
            && now_ms.abs_diff(ms) <= WEBHOOK_SIGNATURE_WINDOW_MS as u64
            && same(
                tok,
                STANDARD
                    .encode(hmac_sha256(sec, &[ts.as_bytes(), b"\n", sec]))
                    .as_bytes(),
            )
        {
            return Some("gitee");
        }
    }
    if entry.auth_mode != WebhookAuthMode::Token {
        return None;
    }
    let hdrs = "x-codeup-token,x-projex-signature,x-gitlab-token,x-gitee-token,x-kettu-token,x-webhook-secret,x-webhook-token,x-api-key,authorization".split(',');
    for name in entry.auth_header.as_deref().into_iter().chain(hdrs) {
        if let Some(raw) = h.get(name) {
            let t = raw.trim();
            if same(
                if name == "authorization" {
                    strip_bearer(t).unwrap_or(t)
                } else {
                    t
                },
                sec,
            ) {
                return Some("token_header");
            }
        }
    }
    let params = req.query.as_deref().map(parse_query).unwrap_or_default();
    ["token", "secret", "access_token", "kettu_token"]
        .iter()
        .any(|n| params.iter().any(|(k, v)| k == n && same(v, sec)))
        .then_some("token_query")
}

fn resolve_session_key(req: &InboundRequest) -> Option<(Option<String>, bool)> {
    let ext = htok(req.headers.get("x-kettu-key")).or_else(|| {
        parse_query(req.query.as_deref()?)
            .into_iter()
            .find(|(k, _)| k == "kettu_key")
            .and_then(|(_, v)| htok(Some(&v)))
    });
    let obj = std::str::from_utf8(&req.body).ok().and_then(|text| {
        let form = req
            .headers
            .get("content-type")
            .is_some_and(|c| c.to_ascii_lowercase().contains("x-www-form-urlencoded"));
        let src = if form {
            parse_query(text)
                .into_iter()
                .find(|(k, _)| k == "payload")?
                .1
        } else {
            text.to_owned()
        };
        serde_json::from_str::<Value>(&src)
            .ok()?
            .as_object()
            .cloned()
    });
    let body = match obj.as_ref().and_then(|o| o.get("sessionKey")) {
        None | Some(Value::Null) => Some((None, false)),
        Some(Value::String(k))
            if (1..=128).contains(&k.len()) && k.bytes().all(|b| (0x21..=0x7e).contains(&b)) =>
        {
            Some((
                Some(k.clone()),
                obj.as_ref().and_then(|o| o.get("sessionReset")) == Some(&Value::Bool(true)),
            ))
        }
        _ => None,
    };
    match ext {
        Some(key) => Some((Some(key), matches!(body, Some((Some(_), true))))),
        None => body,
    }
}

fn sanitize_payload(
    req: &InboundRequest,
    auth_header: Option<&str>,
    sec: Option<&SecretBytes>,
) -> (BTreeMap<String, String>, BTreeMap<String, Vec<String>>) {
    let is_sec = |val: &str| {
        sec.is_some_and(|s| {
            let t = val.trim();
            (!t.is_empty() && ct_eq(t.as_bytes(), s.as_bytes()))
                || strip_bearer(t).is_some_and(|tok| ct_eq(tok.as_bytes(), s.as_bytes()))
        })
    };
    let headers = req
        .headers
        .iter()
        .filter(|(k, v)| {
            !matches!(
                k.as_str(),
                "x-kettu-key" | "cookie" | "x-kettu-timestamp" | "x-gitee-timestamp"
            ) && auth_header != Some(k.as_str())
                && !SENSITIVE_RE.is_match(k)
                && !is_sec(v)
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut query: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (k, v) in req.query.as_deref().map(parse_query).unwrap_or_default() {
        let low = k.to_ascii_lowercase();
        if !k.is_empty()
            && !matches!(low.as_str(), "kettu_key" | "sign")
            && !SENSITIVE_RE.is_match(&low)
            && !is_sec(&v)
        {
            query.entry(k).or_default().push(v);
        }
    }
    (headers, query)
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

fn jbool(v: &Value, d: bool) -> Result<bool, &'static str> {
    match v {
        Value::Null => Ok(d),
        Value::Bool(b) => Ok(*b),
        _ => Err("invalid_request"),
    }
}
fn is_id(s: &str, min: usize, max: usize, underscore: bool) -> bool {
    (min..=max).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || (underscore && b == b'_'))
}
fn is_relay_id(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=32).contains(&b.len())
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}
fn valid_origin(raw: &str) -> bool {
    let t = raw.trim().trim_end_matches('/');
    t.strip_prefix("https://")
        .or_else(|| t.strip_prefix("http://"))
        .and_then(|r| r.split('/').next())
        .is_some_and(|a| {
            !a.is_empty()
                && !a.contains('@')
                && t.len() <= 2048
                && !t.chars().any(|c| c.is_whitespace() || c.is_control())
        })
}
fn htok(value: Option<&String>) -> Option<String> {
    let t = value?.trim();
    (1..=200)
        .contains(&t.encode_utf16().count())
        .then(|| t.to_owned())
}

fn sha256_hex(parts: &[&[u8]]) -> String {
    use std::fmt::Write as _;
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn is_js_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn is_signed_hook_id(hook_id: &str) -> bool {
    (1..=64).contains(&hook_id.encode_utf16().count())
        && hook_id.chars().all(|c| c != ':' && !is_js_whitespace(c))
}

fn signed_key_hook_id(key: &str) -> Option<&str> {
    let rest = key
        .strip_prefix("kettu:")
        .or_else(|| key.strip_prefix("github:"))
        .or_else(|| key.strip_prefix("gitee:"))?;
    let (hook_id, digest) = rest.split_once(':')?;
    if !is_signed_hook_id(hook_id)
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    Some(hook_id)
}

fn parse_seen_until(value: &Value) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        return (i > 0).then_some(i);
    }
    if let Some(u) = value.as_u64() {
        return (u > 0).then(|| i64::try_from(u).ok()).flatten();
    }
    let f = value.as_f64()?;
    if !f.is_finite() || f <= 0.0 || f >= i64::MAX as f64 {
        return None;
    }
    Some(f.floor() as i64)
}
