//! Production broker adapter from validated `InboundRequest` deliveries to
//! authoritative `webhook_ack` decisions and durable webhook commits.
//!
//! Runs synchronously on the single background broker thread and delegates all
//! auth, rate limiting, replay dedup, and storage transactions to `InboundGate`
//! and `state::commit_delivery` without duplicating protocol logic.
//! Main/broker retains ownership of `WebhookConnector`, account tokens,
//! scheduling, and queue execution.

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::Path;

use jiff::tz::TimeZone;

use crate::desktop::account::vault::{CredentialCipher, SystemCredentialCipher};

use super::state::{
    self, CommitDelivery, CommitOutcome, CommittedDelivery, ImportedSignedSeen,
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

    /// Opens routing state for the native broker queue consumer, initializing
    /// `<profile>/state/bots.db` on first commit when absent.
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
}

/// Authoritative `webhook_ack` JSON frame bound to a connector `delivery_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AckFrame {
    pub delivery_id: String,
    pub http_status: u16,
    pub frame: String,
}

/// Why the broker should drain queued webhook work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeReason {
    /// A delivery was durably committed to on-disk queues and is ready for execution.
    DrainQueuedWebhook,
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
    /// repeat ID. Zero disk writes occurred; no drain wake is needed.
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
    /// without mutating disk.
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
}

impl RouteDecision {
    /// Real `webhook_ack` frames ready to send immediately (empty for `InFlight`).
    pub fn acks(&self) -> &[AckFrame] {
        match self {
            Self::Committed { acks, .. }
            | Self::RepeatAccepted { acks, .. }
            | Self::Denied { acks, .. } => acks,
            Self::InFlight { .. } => &[],
        }
    }

    /// Wake reason when the broker should drain newly committed webhook work.
    pub fn wake_reason(&self) -> Option<WakeReason> {
        match self {
            Self::Committed { wake_reason, .. } => *wake_reason,
            Self::RepeatAccepted { .. } | Self::Denied { .. } | Self::InFlight { .. } => None,
        }
    }

    pub fn is_committed(&self) -> bool {
        matches!(self, Self::Committed { .. })
    }
}

/// Storage failure category when a commit error may have happened after a write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageErrorKind {
    Io,
    Database,
    ConcurrentCommit,
}

/// Validation, preflight unavailability, and storage errors returned by `route`.
///
/// Callers MUST NOT emit an `accepted` ack frame on any `RouteError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    InvalidInput,
    InvalidLease,
    InvalidProfile,
    SecretStoreUnavailable,
    IncompatibleSchema,
    MigrationRequired,
    SessionBusy,
    WrongShape,
    UnsupportedVersion,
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
            Self::SecretStoreUnavailable => "secret_store_unavailable",
            Self::IncompatibleSchema => "incompatible_schema",
            Self::MigrationRequired => "migration_required",
            Self::SessionBusy => "session_busy",
            Self::WrongShape => "wrong_shape",
            Self::UnsupportedVersion => "unsupported_version",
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
        Err("operation_restricted" | "request_failed" | "unsupported_version") => {
            return Err(RouteError::SecretStoreUnavailable);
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
        Err(StateError::IncompatibleSchema) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::IncompatibleSchema)
        }
        Err(StateError::MigrationRequired) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::MigrationRequired)
        }
        Err(StateError::SessionBusy) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::SessionBusy)
        }
        Err(StateError::WrongShape) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::WrongShape)
        }
        Err(StateError::UnsupportedVersion) => {
            release_failed_lease(&mut state.gate, &mut lease, now_ms);
            Err(RouteError::UnsupportedVersion)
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
