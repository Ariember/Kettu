//! Production broker adapter from validated `InboundRequest` deliveries to
//! authoritative `webhook_ack` decisions, durable keyed commits, and single-use
//! private-stdin handoffs for the live Node worker.
//!
//! Runs synchronously on the single background broker thread and delegates all
//! auth, rate limiting, replay dedup, and storage transactions to `InboundGate`
//! and `state::commit_accepted_delivery_at` without duplicating protocol logic.
//! Main/broker retains ownership of `WebhookConnector`, account tokens,
//! scheduling, and post-commit worker notifications.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jiff::tz::TimeZone;
use serde::Serialize;

use crate::desktop::account::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, zero_string,
};

use super::super::NEEDS_HOST;
use super::state::{
    self, CommitDelivery, CommitOutcome, CommittedDelivery, HandoffReason, ImportedSignedSeen,
    PersistedSignedSeen, RuntimeRevision, StateError,
};
use super::{
    Admission, DeliveryGate, DeliveryOutcome, InboundGate, InboundRequest, SettledDelivery,
    SignedDeliveryLease,
};

/// Single-thread mutable routing state owned by the background desktop broker.
pub struct RouteState {
    gate: InboundGate,
    runtime_revision: Option<RuntimeRevision>,
    native_dispatch: bool,
}

impl fmt::Debug for RouteState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RouteState")
            .field("enabled_entries", &self.gate.enabled_entry_ids().len())
            .field("in_flight", &self.gate.in_flight_count())
            .field("signed_seen", &self.gate.signed_seen_count())
            .field("has_runtime_revision", &self.runtime_revision.is_some())
            .finish()
    }
}

impl RouteState {
    /// Wraps an `InboundGate` produced by `inbound::preflight`.
    pub fn new(gate: InboundGate) -> Self {
        Self {
            gate,
            runtime_revision: None,
            native_dispatch: false,
        }
    }

    /// Wraps `gate` and imports unexpired persisted `webhookSignedSeen` markers
    /// from `<profile>/state/bots-runtime.json`.
    pub fn open(profile: &Path, mut gate: InboundGate, now_ms: i64) -> Result<Self, StateError> {
        let imported = state::import_gate_signed_seen(profile, &mut gate, now_ms)?;
        Ok(Self {
            gate,
            runtime_revision: Some(imported.revision),
            native_dispatch: false,
        })
    }

    /// Only the broker that owns a native queue consumer can accept one-shot calls.
    pub fn open_native(profile: &Path, gate: InboundGate, now_ms: i64) -> Result<Self, StateError> {
        let mut route = Self::open(profile, gate, now_ms)?;
        route.native_dispatch = true;
        Ok(route)
    }

    pub fn gate(&self) -> &InboundGate {
        &self.gate
    }

    pub fn gate_mut(&mut self) -> &mut InboundGate {
        &mut self.gate
    }

    pub fn runtime_revision(&self) -> Option<&RuntimeRevision> {
        self.runtime_revision.as_ref()
    }

    pub fn enabled_entry_ids(&self) -> Vec<&str> {
        self.gate.enabled_entry_ids()
    }

    pub fn in_flight_count(&self) -> usize {
        self.gate.in_flight_count()
    }

    pub fn signed_seen_count(&self) -> usize {
        self.gate.signed_seen_count()
    }

    /// Imports unexpired signed replay markers from `<profile>/state/bots-runtime.json`.
    pub fn sync_signed_seen(
        &mut self,
        profile: &Path,
        now_ms: i64,
    ) -> Result<ImportedSignedSeen, StateError> {
        let imported = state::import_gate_signed_seen(profile, &mut self.gate, now_ms)?;
        self.runtime_revision = Some(imported.revision.clone());
        Ok(imported)
    }

    /// Atomically persists in-memory signed replay markers to `<profile>/state/bots-runtime.json`.
    pub fn persist_signed_seen(
        &mut self,
        profile: &Path,
        now_ms: i64,
    ) -> Result<PersistedSignedSeen, StateError> {
        let persisted = state::persist_gate_signed_seen(
            profile,
            &mut self.gate,
            self.runtime_revision.as_ref(),
            now_ms,
        )?;
        self.runtime_revision = Some(persisted.revision.clone());
        Ok(persisted)
    }

    /// Routes one validated `InboundRequest` using the system cipher and local timezone.
    pub fn route(
        &mut self,
        profile: &Path,
        req: &InboundRequest,
        now_ms: i64,
    ) -> Result<RouteDecision, RouteError> {
        route(self, profile, req, now_ms)
    }

    /// Deterministic routing entry point with explicit `CredentialCipher` and `TimeZone`.
    pub fn route_with_cipher_at(
        &mut self,
        profile: &Path,
        req: &InboundRequest,
        now_ms: i64,
        cipher: &dyn CredentialCipher,
        tz: &TimeZone,
    ) -> Result<RouteDecision, RouteError> {
        route_with_cipher_at(self, profile, req, now_ms, cipher, tz)
    }

    /// Settles a handed-off delivery after the live worker reports its authoritative
    /// `DeliveryOutcome` (or `DeliveryOutcome::Failed` on worker/pipe failure).
    pub fn settle_handoff(
        &mut self,
        lease: HandoffLease,
        outcome: DeliveryOutcome,
        now_ms: i64,
    ) -> SettledHandoff {
        let HandoffLease { delivery_id, inner } = lease;
        if let Some(signed_lease) = inner {
            if let Some(settled) = self
                .gate
                .settle_delivery(signed_lease, outcome.clone(), now_ms)
            {
                let acks = acks_from_settled(&settled);
                let persisted_changed = settled.persisted_changed;
                return SettledHandoff {
                    delivery_id,
                    outcome,
                    acks,
                    settled: Some(settled),
                    persisted_changed,
                };
            }
            // Lease was already cleared or invalidated; never emit a stale ack.
            return SettledHandoff {
                delivery_id,
                outcome,
                acks: Vec::new(),
                settled: None,
                persisted_changed: false,
            };
        }
        let acks = ack_from_outcome(&delivery_id, &outcome)
            .into_iter()
            .collect();
        SettledHandoff {
            delivery_id,
            outcome,
            acks,
            settled: None,
            persisted_changed: false,
        }
    }

    /// Scrubs and drops an unsent `WorkerHandoff`, releasing any in-flight signed
    /// lease with `DeliveryOutcome::Failed` without poisoning replay dedup.
    pub fn cancel_handoff(&mut self, handoff: WorkerHandoff, now_ms: i64) -> SettledHandoff {
        let lease = handoff.cancel();
        self.settle_handoff(lease, DeliveryOutcome::Failed, now_ms)
    }
}

/// Authoritative `webhook_ack` JSON frame bound to a connector `delivery_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AckFrame {
    pub delivery_id: String,
    pub http_status: u16,
    pub frame: String,
}

/// Why the broker should wake or notify the live Node agent worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeReason {
    /// A keyed delivery was durably committed to on-disk queues and needs the
    /// live host to drain and execute its turn.
    DrainQueuedWebhook,
    /// An unsupported delivery could not be committed cold and requires an
    /// explicit single-use private-stdin handoff to the live host.
    LiveWebhookHandoff(NeedsHostReason),
}

/// Pure preflight reason a delivery requires the live Node service.
/// Every variant occurs strictly before any disk side effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeedsHostReason {
    /// `market-keys.json` was unavailable, encrypted with an unavailable cipher,
    /// or unreadable during cold auth preflight.
    SecretStoreUnavailable,
    /// `state/bots.db` has an incompatible schema, missing tables/columns,
    /// active rollback journal, corruption, or unreadable quarantine state.
    IncompatibleDbSchema,
    /// Legacy `bots-requests.json` or `bot.json` requires host migration first.
    RequiresHostMigration,
    /// Unkeyed webhook delivery or active running sessions require live agent
    /// continuation.
    RequiresAgentContinuation,
    /// On-disk runtime or bot JSON has a shape outside cold Rust's strict subset.
    IncompatibleRuntimeState,
    /// On-disk runtime state has a schema version newer than cold Rust supports.
    UnsupportedStateVersion,
}

impl From<HandoffReason> for NeedsHostReason {
    fn from(reason: HandoffReason) -> Self {
        match reason {
            HandoffReason::IncompatibleDbSchema => Self::IncompatibleDbSchema,
            HandoffReason::RequiresHostMigration => Self::RequiresHostMigration,
            HandoffReason::RequiresAgentContinuation => Self::RequiresAgentContinuation,
        }
    }
}

/// Which idempotency source matched an already accepted delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepeatSource {
    InMemorySignedReplay,
    PersistedSignedReplay {
        dedup_key: String,
    },
    DuplicateDelivery,
    DuplicateRepeat {
        repeat_id: String,
        existing_request_id: Option<String>,
    },
}

/// Authoritative denial reason corresponding to a `401`, `409`, or `429` ack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeniedOutcome {
    InvalidSignature,
    RateLimited {
        cause: Option<&'static str>,
    },
    Rejected {
        cause: Option<&'static str>,
        reason: String,
    },
}

/// Non-cloneable settlement handle for a delivery handed off to the live worker.
#[derive(Debug)]
pub struct HandoffLease {
    delivery_id: String,
    inner: Option<SignedDeliveryLease>,
}

impl HandoffLease {
    pub fn delivery_id(&self) -> &str {
        &self.delivery_id
    }

    pub fn has_signed_lease(&self) -> bool {
        self.inner.is_some()
    }

    pub fn dedup_key(&self) -> Option<&str> {
        self.inner.as_ref().map(SignedDeliveryLease::dedup_key)
    }
}

/// Error returned when writing a `WorkerHandoff` to private worker stdin fails.
/// Retains the `HandoffLease` so the caller can release any in-flight entry while
/// the raw payload has already been consumed and scrubbed.
pub struct HandoffWriteError {
    error: io::Error,
    lease: HandoffLease,
}

impl HandoffWriteError {
    pub fn io_error(&self) -> &io::Error {
        &self.error
    }

    pub fn into_lease(self) -> HandoffLease {
        self.lease
    }

    pub fn into_parts(self) -> (io::Error, HandoffLease) {
        (self.error, self.lease)
    }
}

impl fmt::Debug for HandoffWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandoffWriteError")
            .field("io_kind", &self.error.kind())
            .field("delivery_id", &self.lease.delivery_id())
            .field("has_signed_lease", &self.lease.has_signed_lease())
            .finish()
    }
}

impl fmt::Display for HandoffWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "failed to write webhook handoff to worker stdin ({:?})",
            self.error.kind()
        )
    }
}

impl std::error::Error for HandoffWriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// Settlement result returned by `RouteState::settle_handoff` / `cancel_handoff`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettledHandoff {
    pub delivery_id: String,
    pub outcome: DeliveryOutcome,
    pub acks: Vec<AckFrame>,
    pub settled: Option<SettledDelivery>,
    pub persisted_changed: bool,
}

/// Single-use validated webhook payload preserved for explicit handoff over the
/// private worker stdin pipe ONLY.
///
/// Security invariants:
/// - Non-`Clone`, non-`Serialize`, non-`Display`.
/// - `Debug` omits headers, query, body, and credentials.
/// - Encoded frame is stored in `SecretBytes` and scrubbed with volatile zero
///   writes on drop.
/// - Consuming methods move `self`, preventing accidental replay/double handoff.
pub struct WorkerHandoff {
    delivery_id: String,
    entry_id: String,
    bot_id: Option<String>,
    auth_kind: Option<&'static str>,
    method: &'static str,
    header_count: usize,
    has_query: bool,
    body_len: usize,
    received_at: i64,
    reason: NeedsHostReason,
    payload: SecretBytes,
    lease: HandoffLease,
}

impl fmt::Debug for WorkerHandoff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerHandoff")
            .field("delivery_id", &self.delivery_id)
            .field("entry_id", &self.entry_id)
            .field("bot_id", &self.bot_id)
            .field("auth_kind", &self.auth_kind)
            .field("method", &self.method)
            .field("header_count", &self.header_count)
            .field("has_query", &self.has_query)
            .field("body_len", &self.body_len)
            .field("received_at", &self.received_at)
            .field("reason", &self.reason)
            .field("has_signed_lease", &self.lease.has_signed_lease())
            .finish()
    }
}

impl WorkerHandoff {
    fn from_encoded(
        req: &InboundRequest,
        bot_id: Option<String>,
        auth_kind: Option<&'static str>,
        reason: NeedsHostReason,
        payload: SecretBytes,
        signed_lease: Option<SignedDeliveryLease>,
    ) -> Self {
        Self {
            delivery_id: req.delivery_id.clone(),
            entry_id: req.entry_id.clone(),
            bot_id,
            auth_kind,
            method: req.method,
            header_count: req.headers.len(),
            has_query: req.query.is_some(),
            body_len: req.body.len(),
            received_at: req.received_at,
            reason,
            payload,
            lease: HandoffLease {
                delivery_id: req.delivery_id.clone(),
                inner: signed_lease,
            },
        }
    }

    pub fn delivery_id(&self) -> &str {
        &self.delivery_id
    }

    pub fn entry_id(&self) -> &str {
        &self.entry_id
    }

    pub fn bot_id(&self) -> Option<&str> {
        self.bot_id.as_deref()
    }

    pub fn auth_kind(&self) -> Option<&'static str> {
        self.auth_kind
    }

    pub fn method(&self) -> &'static str {
        self.method
    }

    pub fn header_count(&self) -> usize {
        self.header_count
    }

    pub fn has_query(&self) -> bool {
        self.has_query
    }

    pub fn body_len(&self) -> usize {
        self.body_len
    }

    pub fn received_at(&self) -> i64 {
        self.received_at
    }

    pub fn reason(&self) -> NeedsHostReason {
        self.reason
    }

    pub fn wake_reason(&self) -> WakeReason {
        WakeReason::LiveWebhookHandoff(self.reason)
    }

    pub fn has_signed_lease(&self) -> bool {
        self.lease.has_signed_lease()
    }

    pub fn dedup_key(&self) -> Option<&str> {
        self.lease.dedup_key()
    }

    /// Writes the exact validated connector `"webhook"` frame as one NDJSON line
    /// to a private worker stdin stream, immediately scrubbing the buffered frame.
    pub fn write_private_stdin_line<W: io::Write>(
        self,
        writer: &mut W,
    ) -> Result<HandoffLease, HandoffWriteError> {
        let Self { payload, lease, .. } = self;
        let res = writer
            .write_all(payload.as_bytes())
            .and_then(|()| writer.write_all(b"\n"))
            .and_then(|()| writer.flush());
        drop(payload);
        match res {
            Ok(()) => Ok(lease),
            Err(error) => Err(HandoffWriteError { error, lease }),
        }
    }

    /// Consumes this handoff once, returning the scrubbed single-line JSON frame
    /// bytes for private worker stdin framing and its settlement lease.
    pub fn into_private_stdin_payload(self) -> (SecretBytes, HandoffLease) {
        (self.payload, self.lease)
    }

    /// Consumes and scrubs this handoff without writing it, returning its lease
    /// for failure settlement via `RouteState::settle_handoff`.
    pub fn cancel(self) -> HandoffLease {
        let Self { payload, lease, .. } = self;
        drop(payload);
        lease
    }
}

/// Authoritative broker routing decision for one validated `InboundRequest`.
#[derive(Debug)]
pub enum RouteDecision {
    /// Durably committed to on-disk Bot stores (`bots-runtime.json` and, when
    /// present, `bots.db`) and any signed lease has been settled as accepted.
    Committed {
        acks: Vec<AckFrame>,
        committed: CommittedDelivery,
        wake_reason: Option<WakeReason>,
    },
    /// Already accepted delivery matched by signed replay, delivery ID, or
    /// repeat ID. Zero disk writes occurred; no worker wake is needed.
    RepeatAccepted {
        acks: Vec<AckFrame>,
        delivery_id: String,
        bot_id: String,
        entry_id: String,
        auth_kind: &'static str,
        source: RepeatSource,
        settled: Option<SettledDelivery>,
    },
    /// Authoritatively denied (`invalid_signature`, `rate_limited`, or `rejected`)
    /// without mutating disk or waking the live host.
    Denied {
        acks: Vec<AckFrame>,
        delivery_id: String,
        bot_id: Option<String>,
        entry_id: String,
        outcome: DeniedOutcome,
        settled: Option<SettledDelivery>,
    },
    /// Concurrent duplicate of an already in-flight signed delivery. Do not send
    /// an ack frame yet; its ack will be emitted when the primary settles.
    InFlight {
        delivery_id: String,
        primary_delivery_id: String,
        bot_id: String,
        entry_id: String,
        auth_kind: &'static str,
        dedup_key: String,
    },
    /// Pure preflight handoff: zero disk side effects occurred and NO `accepted`
    /// ack frame may be sent until the live worker handles the delivery.
    NeedsHost(WorkerHandoff),
}

impl RouteDecision {
    /// Real `webhook_ack` frames ready to send immediately (empty for `InFlight`
    /// and `NeedsHost`).
    pub fn acks(&self) -> &[AckFrame] {
        match self {
            Self::Committed { acks, .. }
            | Self::RepeatAccepted { acks, .. }
            | Self::Denied { acks, .. } => acks,
            Self::InFlight { .. } | Self::NeedsHost(_) => &[],
        }
    }

    /// Worker wake reason when main should notify or start the live service.
    pub fn wake_reason(&self) -> Option<WakeReason> {
        match self {
            Self::Committed { wake_reason, .. } => *wake_reason,
            Self::NeedsHost(handoff) => Some(handoff.wake_reason()),
            Self::RepeatAccepted { .. } | Self::Denied { .. } | Self::InFlight { .. } => None,
        }
    }

    pub fn is_committed(&self) -> bool {
        matches!(self, Self::Committed { .. })
    }

    pub fn is_needs_host(&self) -> bool {
        matches!(self, Self::NeedsHost(_))
    }
}

/// Storage failure category isolated from pure preflight `needs_host`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageErrorKind {
    Io,
    Database,
    ConcurrentCommit,
}

/// Ambiguous storage/I/O or validation errors strictly isolated from
/// `RouteDecision::NeedsHost`.
///
/// Callers MUST NOT convert `RouteError` into a `needs_host` fallback (because
/// `AmbiguousStorage` can happen after `bots-runtime.json` was already written)
/// and MUST NOT emit an `accepted` ack frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    InvalidInput,
    InvalidLease,
    InvalidProfile,
    GateError(&'static str),
    AmbiguousStorage {
        kind: StorageErrorKind,
        delivery_id: String,
        settled: Option<SettledDelivery>,
    },
}

impl RouteError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::InvalidLease => "invalid_lease",
            Self::InvalidProfile => "invalid_profile",
            Self::GateError(code) => code,
            Self::AmbiguousStorage {
                kind: StorageErrorKind::Io,
                ..
            } => "ambiguous_io_error",
            Self::AmbiguousStorage {
                kind: StorageErrorKind::Database,
                ..
            } => "ambiguous_database_error",
            Self::AmbiguousStorage {
                kind: StorageErrorKind::ConcurrentCommit,
                ..
            } => "ambiguous_concurrent_commit",
        }
    }

    pub fn is_ambiguous_storage(&self) -> bool {
        matches!(self, Self::AmbiguousStorage { .. })
    }
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for RouteError {}

/// Routes one validated `InboundRequest` on the single background broker thread.
pub fn route(
    state: &mut RouteState,
    profile: &Path,
    req: &InboundRequest,
    now_ms: i64,
) -> Result<RouteDecision, RouteError> {
    let tz = TimeZone::system();
    route_with_cipher_at(state, profile, req, now_ms, &SystemCredentialCipher, &tz)
}

/// Deterministic routing adapter accepting an explicit `CredentialCipher` and `TimeZone`.
pub fn route_with_cipher_at(
    state: &mut RouteState,
    profile: &Path,
    req: &InboundRequest,
    now_ms: i64,
    cipher: &dyn CredentialCipher,
    tz: &TimeZone,
) -> Result<RouteDecision, RouteError> {
    if now_ms < 0 {
        return Err(RouteError::InvalidInput);
    }
    if profile
        .to_str()
        .is_none_or(|s| s.is_empty() || s.contains('\0'))
    {
        return Err(RouteError::InvalidProfile);
    }

    let gated = match state
        .gate
        .gate_delivery_with_cipher(profile, req, now_ms, cipher)
    {
        Ok(gated) => gated,
        // `InboundGate::gate_delivery_with_cipher` only fails before mutating
        // traffic or acquiring leases (secret store unavailable/unreadable).
        Err(err) if err == NEEDS_HOST => {
            let mut no_lease = None;
            return build_handoff(
                &mut state.gate,
                req,
                None,
                None,
                NeedsHostReason::SecretStoreUnavailable,
                &mut no_lease,
                now_ms,
            );
        }
        Err(err) => return Err(RouteError::GateError(err)),
    };

    let (webhook, mut lease) = match gated {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        DeliveryGate::RepeatAccepted {
            delivery_id,
            bot_id,
            entry_id,
            auth_kind,
        } => {
            let acks = ack_from_outcome(&delivery_id, &DeliveryOutcome::RepeatAccepted)
                .into_iter()
                .collect();
            return Ok(RouteDecision::RepeatAccepted {
                acks,
                delivery_id,
                bot_id,
                entry_id,
                auth_kind,
                source: RepeatSource::InMemorySignedReplay,
                settled: None,
            });
        }
        DeliveryGate::InFlight {
            delivery_id,
            primary_delivery_id,
            bot_id,
            entry_id,
            auth_kind,
            dedup_key,
        } => {
            return Ok(RouteDecision::InFlight {
                delivery_id,
                primary_delivery_id,
                bot_id,
                entry_id,
                auth_kind,
                dedup_key,
            });
        }
        DeliveryGate::Denied(admission) => {
            let ack = ack_from_admission(&req.delivery_id, &admission);
            let outcome = match admission {
                Admission::InvalidSignature => DeniedOutcome::InvalidSignature,
                Admission::RateLimited => DeniedOutcome::RateLimited {
                    cause: Some("too_many"),
                },
                Admission::Rejected { cause, reason } => DeniedOutcome::Rejected { cause, reason },
                Admission::Admitted(_) => {
                    return Err(RouteError::GateError("unexpected_admission"));
                }
            };
            return Ok(RouteDecision::Denied {
                acks: vec![ack],
                delivery_id: req.delivery_id.clone(),
                bot_id: None,
                entry_id: req.entry_id.clone(),
                outcome,
                settled: None,
            });
        }
    };

    let commit = CommitDelivery {
        webhook: &webhook,
        raw_body: req.body(),
        expected_revision: None,
    };

    match state::commit_delivery(
        profile,
        &mut state.gate,
        commit,
        &mut lease,
        now_ms,
        tz,
        state.native_dispatch,
    ) {
        Ok(CommitOutcome::Committed(committed)) => {
            state.runtime_revision = Some(committed.revision.clone());
            let acks = acks_for_outcome(
                &committed.delivery_id,
                &DeliveryOutcome::Accepted,
                committed.settled.as_ref(),
            );
            let wake_reason = committed
                .needs_agent_drain
                .then_some(WakeReason::DrainQueuedWebhook);
            Ok(RouteDecision::Committed {
                acks,
                committed,
                wake_reason,
            })
        }
        Ok(CommitOutcome::Handoff(reason)) => {
            // Zero disk side effects occurred; keep any signed lease alive in
            // `WorkerHandoff` so concurrent duplicates coalesce until settled.
            build_handoff(
                &mut state.gate,
                req,
                Some(webhook.bot_id),
                Some(webhook.auth_kind),
                reason.into(),
                &mut lease,
                now_ms,
            )
        }
        Ok(CommitOutcome::DuplicateSignedReplay { dedup_key }) => {
            let settled = settle_opt(
                &mut state.gate,
                &mut lease,
                DeliveryOutcome::RepeatAccepted,
                now_ms,
            );
            let acks = acks_for_outcome(
                &webhook.delivery_id,
                &DeliveryOutcome::RepeatAccepted,
                settled.as_ref(),
            );
            Ok(RouteDecision::RepeatAccepted {
                acks,
                delivery_id: webhook.delivery_id,
                bot_id: webhook.bot_id,
                entry_id: webhook.entry_id,
                auth_kind: webhook.auth_kind,
                source: RepeatSource::PersistedSignedReplay { dedup_key },
                settled,
            })
        }
        Ok(CommitOutcome::DuplicateDelivery { delivery_id }) => {
            let settled = settle_opt(
                &mut state.gate,
                &mut lease,
                DeliveryOutcome::RepeatAccepted,
                now_ms,
            );
            let acks = acks_for_outcome(
                &delivery_id,
                &DeliveryOutcome::RepeatAccepted,
                settled.as_ref(),
            );
            Ok(RouteDecision::RepeatAccepted {
                acks,
                delivery_id,
                bot_id: webhook.bot_id,
                entry_id: webhook.entry_id,
                auth_kind: webhook.auth_kind,
                source: RepeatSource::DuplicateDelivery,
                settled,
            })
        }
        Ok(CommitOutcome::DuplicateRepeat {
            repeat_id,
            existing_request_id,
        }) => {
            let settled = settle_opt(
                &mut state.gate,
                &mut lease,
                DeliveryOutcome::RepeatAccepted,
                now_ms,
            );
            let acks = acks_for_outcome(
                &webhook.delivery_id,
                &DeliveryOutcome::RepeatAccepted,
                settled.as_ref(),
            );
            Ok(RouteDecision::RepeatAccepted {
                acks,
                delivery_id: webhook.delivery_id,
                bot_id: webhook.bot_id,
                entry_id: webhook.entry_id,
                auth_kind: webhook.auth_kind,
                source: RepeatSource::DuplicateRepeat {
                    repeat_id,
                    existing_request_id,
                },
                settled,
            })
        }
        Ok(CommitOutcome::RateLimited { cause }) => {
            let settled = settle_opt(
                &mut state.gate,
                &mut lease,
                DeliveryOutcome::RateLimited,
                now_ms,
            );
            let acks = acks_for_outcome(
                &webhook.delivery_id,
                &DeliveryOutcome::RateLimited,
                settled.as_ref(),
            );
            Ok(RouteDecision::Denied {
                acks,
                delivery_id: webhook.delivery_id,
                bot_id: Some(webhook.bot_id),
                entry_id: webhook.entry_id,
                outcome: DeniedOutcome::RateLimited { cause: Some(cause) },
                settled,
            })
        }
        Ok(CommitOutcome::Rejected { cause, reason }) => {
            let delivery_outcome = DeliveryOutcome::Rejected {
                cause,
                reason: reason.clone(),
            };
            let settled = settle_opt(
                &mut state.gate,
                &mut lease,
                delivery_outcome.clone(),
                now_ms,
            );
            let acks = acks_for_outcome(&webhook.delivery_id, &delivery_outcome, settled.as_ref());
            Ok(RouteDecision::Denied {
                acks,
                delivery_id: webhook.delivery_id,
                bot_id: Some(webhook.bot_id),
                entry_id: webhook.entry_id,
                outcome: DeniedOutcome::Rejected { cause, reason },
                settled,
            })
        }
        Ok(CommitOutcome::ConcurrentUpdate) => {
            // Strictly pre-write conflict (`SQLITE_BUSY` on `BEGIN IMMEDIATE` or
            // runtime file changed before atomic swap): answer 429 so caller retries.
            let settled = settle_opt(
                &mut state.gate,
                &mut lease,
                DeliveryOutcome::RateLimited,
                now_ms,
            );
            let acks = acks_for_outcome(
                &webhook.delivery_id,
                &DeliveryOutcome::RateLimited,
                settled.as_ref(),
            );
            Ok(RouteDecision::Denied {
                acks,
                delivery_id: webhook.delivery_id,
                bot_id: Some(webhook.bot_id),
                entry_id: webhook.entry_id,
                outcome: DeniedOutcome::RateLimited {
                    cause: Some("concurrent_update"),
                },
                settled,
            })
        }
        Err(StateError::WrongShape) => {
            // `state.rs` only returns `WrongShape` strictly before any write.
            build_handoff(
                &mut state.gate,
                req,
                Some(webhook.bot_id),
                Some(webhook.auth_kind),
                NeedsHostReason::IncompatibleRuntimeState,
                &mut lease,
                now_ms,
            )
        }
        Err(StateError::UnsupportedVersion) => {
            // `state.rs` only returns `UnsupportedVersion` strictly before any write.
            build_handoff(
                &mut state.gate,
                req,
                Some(webhook.bot_id),
                Some(webhook.auth_kind),
                NeedsHostReason::UnsupportedStateVersion,
                &mut lease,
                now_ms,
            )
        }
        Err(StateError::IoError) => {
            let settled = release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::AmbiguousStorage {
                kind: StorageErrorKind::Io,
                delivery_id: webhook.delivery_id,
                settled,
            })
        }
        Err(StateError::DatabaseError) => {
            let settled = release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::AmbiguousStorage {
                kind: StorageErrorKind::Database,
                delivery_id: webhook.delivery_id,
                settled,
            })
        }
        Err(StateError::ConcurrentUpdate) => {
            // `Err(StateError::ConcurrentUpdate)` comes from SQLite write/COMMIT
            // (possibly after `bots-runtime.json` was swapped): never hand off.
            let settled = release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::AmbiguousStorage {
                kind: StorageErrorKind::ConcurrentCommit,
                delivery_id: webhook.delivery_id,
                settled,
            })
        }
        Err(StateError::InvalidProfile) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::InvalidProfile)
        }
        Err(StateError::InvalidInput) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::InvalidInput)
        }
        Err(StateError::InvalidLease) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::InvalidLease)
        }
    }
}

#[derive(Serialize)]
struct WireWebhookFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(rename = "deliveryId")]
    delivery_id: &'a str,
    #[serde(rename = "entryId")]
    entry_id: &'a str,
    method: &'static str,
    headers: &'a BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<&'a str>,
    #[serde(rename = "bodyBase64")]
    body_base64: &'a str,
    #[serde(rename = "receivedAt")]
    received_at: i64,
}

fn build_handoff(
    gate: &mut InboundGate,
    req: &InboundRequest,
    bot_id: Option<String>,
    auth_kind: Option<&'static str>,
    reason: NeedsHostReason,
    lease: &mut Option<SignedDeliveryLease>,
    now_ms: i64,
) -> Result<RouteDecision, RouteError> {
    let payload = match encode_validated_request_frame(req) {
        Ok(payload) => payload,
        Err(err) => {
            release_failed_lease(gate, lease, now_ms);
            return Err(err);
        }
    };
    Ok(RouteDecision::NeedsHost(WorkerHandoff::from_encoded(
        req,
        bot_id,
        auth_kind,
        reason,
        payload,
        lease.take(),
    )))
}

fn encode_validated_request_frame(req: &InboundRequest) -> Result<SecretBytes, RouteError> {
    let mut body_base64 = STANDARD.encode(&req.body);
    let wire = WireWebhookFrame {
        kind: "webhook",
        delivery_id: &req.delivery_id,
        entry_id: &req.entry_id,
        method: req.method,
        headers: &req.headers,
        query: req.query.as_deref(),
        body_base64: &body_base64,
        received_at: req.received_at,
    };
    let encoded = serde_json::to_vec(&wire);
    zero_string(&mut body_base64);
    encoded
        .map(SecretBytes::new)
        .map_err(|_| RouteError::InvalidInput)
}

fn settle_opt(
    gate: &mut InboundGate,
    lease: &mut Option<SignedDeliveryLease>,
    outcome: DeliveryOutcome,
    now_ms: i64,
) -> Option<SettledDelivery> {
    lease
        .take()
        .and_then(|owned| gate.settle_delivery(owned, outcome, now_ms))
}

fn release_failed_lease(
    gate: &mut InboundGate,
    lease: &mut Option<SignedDeliveryLease>,
    now_ms: i64,
) -> Option<SettledDelivery> {
    settle_opt(gate, lease, DeliveryOutcome::Failed, now_ms)
}

fn ack_from_admission(delivery_id: &str, admission: &Admission) -> AckFrame {
    AckFrame {
        delivery_id: delivery_id.to_owned(),
        http_status: admission.http_status(),
        frame: admission.ack_frame(delivery_id),
    }
}

fn ack_from_outcome(delivery_id: &str, outcome: &DeliveryOutcome) -> Option<AckFrame> {
    Some(AckFrame {
        delivery_id: delivery_id.to_owned(),
        http_status: outcome.http_status()?,
        frame: outcome.ack_frame(delivery_id)?,
    })
}

fn acks_from_settled(settled: &SettledDelivery) -> Vec<AckFrame> {
    let mut acks = Vec::with_capacity(1 + settled.waiter_delivery_ids.len());
    if let Some(primary) = ack_from_outcome(&settled.primary_delivery_id, &settled.outcome) {
        acks.push(primary);
    }
    for waiter_id in &settled.waiter_delivery_ids {
        if let Some(waiter_ack) = ack_from_outcome(waiter_id, &settled.waiter_outcome) {
            acks.push(waiter_ack);
        }
    }
    acks
}

fn acks_for_outcome(
    delivery_id: &str,
    outcome: &DeliveryOutcome,
    settled: Option<&SettledDelivery>,
) -> Vec<AckFrame> {
    if let Some(settled) = settled {
        acks_from_settled(settled)
    } else {
        ack_from_outcome(delivery_id, outcome).into_iter().collect()
    }
}
