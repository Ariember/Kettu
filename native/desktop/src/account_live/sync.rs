//! Preference sync state machine and wire contract under service `account`.
//! Uses an independent request token, blocks stale or cross-account replies, never triggers
//! sync or clipboard actions automatically, and never logs or retains recovery codes.

mod dialog;
mod errors;
pub(super) use errors::{Choice, Target};
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Starter {
    pub(super) settings: bool,
    pub(super) client_prefs: bool,
    pub(super) themes: bool,
    #[serde(skip)]
    pub(super) offers_themes: bool,
}

impl Starter {
    pub(super) fn valid(self) -> bool {
        (self.settings || self.client_prefs || self.themes) && (!self.themes || self.offers_themes)
    }
}

use super::collections::{Choices, Decision, Summary};
use crate::{Workbench, account_live::Account, settings::SubPage, ui::Theme};
pub(super) use dialog::DialogKind;
use gpui::{AppContext as _, Context, Entity, Focusable as _, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_RECOVERY_CODE_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Transfer {
    Request,
    Approve,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum TransferStatus {
    Pending,
    Approved,
    Rejected,
    Expired,
    Completed,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Direction {
    Incoming,
    Outgoing,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Handoff {
    pub(super) direction: Direction,
    pub(super) name: String,
    pub(super) status: TransferStatus,
    pub(super) code: String,
    pub(super) via: String,
}

fn valid_peer(peer: &str) -> bool {
    !peer.trim().is_empty()
        && peer.chars().count() <= 96
        && !peer
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

impl Handoff {
    fn valid(&self, has_key: bool) -> bool {
        valid_peer(&self.name)
            && matches!(self.via.as_str(), "direct" | "relay" | "noise")
            && self.code.len() == 7
            && self.code.bytes().enumerate().all(|(i, b)| {
                if i == 3 {
                    b == b' '
                } else {
                    b.is_ascii_digit()
                }
            })
            && match self.direction {
                Direction::Incoming => {
                    has_key
                        && matches!(
                            self.status,
                            TransferStatus::Pending
                                | TransferStatus::Rejected
                                | TransferStatus::Approved
                                | TransferStatus::Expired
                        )
                }
                Direction::Outgoing => {
                    matches!(
                        self.status,
                        TransferStatus::Pending
                            | TransferStatus::Failed
                            | TransferStatus::Completed
                    ) && (self.status != TransferStatus::Completed || has_key)
                }
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncAction {
    Status,
    ResetReview,
    ResetVault,
    EnableFresh(Starter),
    Handoff(Transfer, usize),
    Create,
    Copy,
    Restore,
    Configure(SyncPreferences),
    Review(Decision, usize),
    Gate(Decision, u32),
    SyncNow,
    Rollback(usize),
}

impl SyncAction {
    pub(super) const fn wire_name(self) -> &'static str {
        match self {
            Self::Status => "syncStatus",
            Self::ResetReview => "syncResetReview",
            Self::ResetVault => "syncResetVault",
            Self::Handoff(..) => "syncHandoff",
            Self::EnableFresh(_) => "syncEnableFresh",
            Self::Create => "syncCreate",
            Self::Copy => "syncCopy",
            Self::Restore => "syncRestore",
            Self::Configure(_) => "syncConfigure",
            Self::Review(..) | Self::Gate(..) => "syncReview",
            Self::SyncNow => "syncNow",
            Self::Rollback(_) => "syncRollback",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncConfirm {
    EnableFresh(Starter),
    Create,
    Rollback(usize, SyncExtras),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SyncExtras {
    pub(super) layout: bool,
    pub(super) usage: bool,
    pub(super) terminal: bool,
    pub(super) client_prefs: bool,
    pub(super) client_only: bool,
    pub(super) collections: bool,
    pub(super) collections_only: bool,
    pub(super) decision: Option<ClientChoice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClientChoice {
    Local,
    Remote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SyncPreferences {
    pub(super) enabled: bool,
    pub(super) relay_push: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) auto_trust_handoff: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) executable_gate: Option<bool>,
    #[serde(default, skip_serializing_if = "Choices::empty")]
    pub(super) collections: Choices,
    pub(super) settings: bool,
    pub(super) client_prefs: bool,
    pub(super) layout: bool,
    pub(super) usage: bool,
    pub(super) terminal: bool,
}

impl SyncPreferences {
    fn valid(self) -> bool {
        self.settings || (!self.layout && !self.terminal && (self.client_prefs || !self.usage))
    }

    pub(super) fn extras(self) -> SyncExtras {
        SyncExtras {
            layout: self.layout,
            usage: self.usage,
            terminal: self.terminal,
            client_prefs: self.client_prefs,
            client_only: self.client_prefs && !self.settings,
            collections: !self.collections.empty(),
            collections_only: !self.collections.empty() && !self.settings && !self.client_prefs,
            decision: None,
        }
    }
}

impl SyncExtras {
    pub(super) fn append_to(self, is_sync_now: bool, payload: &mut Value) {
        let selected: Vec<_> = [
            self.layout.then_some("layout"),
            self.usage.then_some("usage"),
            self.terminal.then_some("terminal"),
            self.collections.then_some("collections"),
            (self.collections && (self.collections_only || (self.client_only && !is_sync_now)))
                .then_some("collectionsOnly"),
            (is_sync_now && self.client_prefs).then_some("clientPrefs"),
            (is_sync_now && self.client_prefs && self.client_only).then_some("clientOnly"),
            if is_sync_now && self.client_prefs {
                self.decision.map(|choice| match choice {
                    ClientChoice::Local => "clientLocal",
                    ClientChoice::Remote => "clientRemote",
                })
            } else {
                None
            },
        ]
        .into_iter()
        .flatten()
        .collect();
        if !selected.is_empty() {
            payload["extras"] = json!(selected);
        }
    }
}

impl SyncConfirm {
    const fn action(self) -> SyncAction {
        match self {
            Self::EnableFresh(starter) => SyncAction::EnableFresh(starter),
            Self::Create => SyncAction::Create,
            Self::Rollback(index, _) => SyncAction::Rollback(index),
        }
    }

    pub(super) fn extras_mut(&mut self) -> Option<&mut SyncExtras> {
        match self {
            Self::Rollback(_, extras) => Some(extras),
            Self::EnableFresh(_) | Self::Create => None,
        }
    }

    fn append_extras(self, payload: &mut Value) {
        if let Self::Rollback(_, extras) = self {
            extras.append_to(false, payload);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum SyncHealth {
    CloudOff,
    SignedOut,
    Unavailable,
    NoKey,
    Ready,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum SyncProblem {
    Network,
    Storage,
    Account,
    Key,
    VaultNotEmpty,
    ResetCancelled,
    ResetLocal,
    ResetUnknown,
    Generation,
    Conflict,
    Review,
    Clipboard,
    Sync,
    Permissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncRequestError {
    SessionBusy,
    OperationRestricted,
    AuthRequired,
    Conflict,
    InvalidRequest,
    Unsupported,
    RequestFailed,
    InvalidResponse,
}

impl SyncRequestError {
    pub(super) fn from_code(code: &str) -> Self {
        match code {
            "session_busy" => Self::SessionBusy,
            "operation_restricted" => Self::OperationRestricted,
            "auth_required" => Self::AuthRequired,
            "conflict" => Self::Conflict,
            "invalid_request" => Self::InvalidRequest,
            "unsupported_op" | "unsupported_version" => Self::Unsupported,
            _ => Self::RequestFailed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncDraftError {
    Empty,
    InvalidFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncNoticeKind {
    KeyCreated,
    VaultReset,
    KeyRestored,
    RolledBack,
    CopiedToClipboard,
    Synced { pulled: u64, pushed: u64 },
    Cancelled(SyncAction),
}

/// Non-PII in-memory fingerprint for cross-account reply isolation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum AccountScope {
    #[default]
    None,
    SignedIn(u64, u64),
    LocalVault,
}

impl AccountScope {
    pub(super) fn from_email(email: &str) -> Self {
        let normalized = email.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return Self::None;
        }
        Self::SignedIn(
            fnv1a_64(0xcbf2_9ce4_8422_2325, normalized.as_bytes()),
            fnv1a_64(0xaf63_dc4c_8601_ec8c, normalized.as_bytes()),
        )
    }

    pub(super) const fn is_signed_in(self) -> bool {
        matches!(self, Self::SignedIn(_, _))
    }
}

fn fnv1a_64(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = seed;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) struct SyncContext {
    pub(super) remote: bool,
    pub(super) cloud: bool,
    pub(super) account: AccountScope,
}

impl SyncContext {
    pub(super) const fn eligible_for_actions(self) -> bool {
        !self.remote
            && self.cloud
            && (self.account.is_signed_in() || matches!(self.account, AccountScope::LocalVault))
    }
}

pub(super) const MAX_BACKUPS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct BackupSummary {
    pub(super) created_at: i64,
    pub(super) size_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub(super) enum ClientField {
    #[serde(rename = "general.language")]
    Language,
    #[serde(rename = "general.defaultAgent")]
    DefaultAgent,
    #[serde(rename = "general.sendKey")]
    SendKey,
    #[serde(rename = "appearance.theme")]
    Theme,
    #[serde(rename = "appearance.colorTheme")]
    ColorTheme,
    #[serde(rename = "appearance.themeMix")]
    ThemeMix,
    #[serde(rename = "appearance.effortStyle")]
    EffortStyle,
    #[serde(rename = "appearance.effortGlow")]
    EffortGlow,
    #[serde(rename = "appearance.textSize")]
    TextSize,
    #[serde(rename = "appearance.codeSize")]
    CodeSize,
    #[serde(rename = "appearance.conversationWidth")]
    ConversationWidth,
    #[serde(rename = "appearance.zoom")]
    Zoom,
    #[serde(rename = "appearance.reduceMotion")]
    ReduceMotion,
    #[serde(rename = "usage.tokenUnit")]
    TokenUnit,
    #[serde(rename = "usage.indicators")]
    Indicators,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ClientConflict {
    pub(super) fields: Vec<ClientField>,
    #[serde(default, rename = "clientOnly")]
    pub(super) client_only: bool,
    pub(super) usage: bool,
}

impl ClientConflict {
    fn valid(&self) -> bool {
        !self.fields.is_empty()
            && self.fields.len() <= 15
            && self.fields.iter().enumerate().all(|(index, field)| {
                !self.fields[..index].contains(field)
                    && (self.usage
                        || !matches!(field, ClientField::Indicators | ClientField::TokenUnit))
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub(super) struct Statistics {
    pub(super) objects: u64,
    pub(super) domains: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSyncSnapshot {
    action: String,
    revision: u64,
    state: SyncHealth,
    has_key: bool,
    #[serde(default)]
    last_sync_at: Option<i64>,
    #[serde(default)]
    pulled: Option<u64>,
    #[serde(default)]
    pushed: Option<u64>,
    #[serde(default)]
    backup_count: Option<u64>,
    #[serde(default)]
    backups: Vec<BackupSummary>,
    used_bytes: Option<u64>,
    quota_bytes: Option<u64>,
    statistics: Option<Statistics>,
    #[serde(default)]
    rolled_back: bool,
    #[serde(default)]
    reset_review: bool,
    fresh_themes: Option<bool>,
    #[serde(default)]
    reset_completed: bool,
    #[serde(default)]
    problem: Option<SyncProblem>,
    #[serde(default)]
    copied: Option<bool>,
    client_conflict: Option<ClientConflict>,
    preferences: Option<SyncPreferences>,
    handoff: Option<Handoff>,
    handoff_peers: Option<Vec<String>>,
    workspace: Option<Summary>,
    #[serde(default)]
    relay_available: bool,
    #[serde(default)]
    relay_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SyncSnapshot {
    pub(super) revision: u64,
    pub(super) state: SyncHealth,
    pub(super) has_key: bool,
    pub(super) last_sync_at: Option<i64>,
    pub(super) pulled: Option<u64>,
    pub(super) pushed: Option<u64>,
    pub(super) backup_count: Option<u64>,
    pub(super) backups: Vec<BackupSummary>,
    pub(super) used_bytes: Option<u64>,
    pub(super) quota_bytes: Option<u64>,
    pub(super) statistics: Option<Statistics>,
    pub(super) rolled_back: bool,
    pub(super) reset_review: bool,
    pub(super) fresh_themes: Option<bool>,
    pub(super) reset_completed: bool,
    pub(super) problem: Option<SyncProblem>,
    pub(super) copied: bool,
    pub(super) client_conflict: Option<ClientConflict>,
    pub(super) preferences: Option<SyncPreferences>,
    pub(super) handoff: Option<Handoff>,
    pub(super) handoff_peers: Option<Vec<String>>,
    pub(super) workspace: Option<Summary>,
    pub(super) relay_available: bool,
    pub(super) relay_failed: bool,
}

struct SyncPending {
    id: usize,
    project: String,
    token: u32,
    action: SyncAction,
    target: Target,
    context: SyncContext,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncReceiveOutcome {
    Ignored,
    Updated { toast: Option<SyncNoticeKind> },
}

#[derive(Default)]
pub(super) struct SyncState {
    pub(super) dialog: Option<dialog::Dialog>,
    snapshot: Option<SyncSnapshot>,
    pending: Option<SyncPending>,
    generation: u64,
    last_context: Option<SyncContext>,
    confirm: Option<SyncConfirm>,
    restore_open: bool,
    restore_input: Option<Entity<InputState>>,
    _restore_sub: Option<Subscription>,
    draft_error: Option<SyncDraftError>,
    request_error: Option<SyncRequestError>,
    error_target: Target,
    notice: Option<SyncNoticeKind>,
    copied_notice: bool,
}

pub(super) fn is_sync_push(result: &Result<Value, String>) -> bool {
    result
        .as_ref()
        .ok()
        .and_then(|val| val.get("action"))
        .and_then(Value::as_str)
        == Some("sync")
}

pub(super) fn parse_sync_snapshot(data: Value) -> Option<SyncSnapshot> {
    let wire = serde_json::from_value::<WireSyncSnapshot>(data).ok()?;
    if wire.action != "sync"
        || wire.revision == 0
        || wire.statistics.is_some_and(|stats| {
            stats.domains > stats.objects || !wire.preferences.is_some_and(|p| p.enabled)
        })
        || (wire.fresh_themes.is_some() && (wire.has_key || wire.state != SyncHealth::NoKey))
        || (wire.reset_review
            && (wire.state != SyncHealth::Ready || !wire.has_key || wire.problem.is_some()))
        || (wire.reset_completed
            && (wire.state != SyncHealth::NoKey || wire.has_key || wire.problem.is_some()))
        || wire.handoff.as_ref().is_some_and(|h| {
            !h.valid(wire.has_key)
                || !matches!(
                    wire.state,
                    SyncHealth::Ready | SyncHealth::NoKey | SyncHealth::Error
                )
        })
        || wire.handoff_peers.as_ref().is_some_and(|peers| {
            (wire.has_key
                && !(wire.state == SyncHealth::Error
                    && matches!(
                        wire.problem,
                        Some(SyncProblem::Key | SyncProblem::Generation)
                    )))
                || !matches!(wire.state, SyncHealth::NoKey | SyncHealth::Error)
                || peers.len() > 128
                || !peers.iter().all(|p| valid_peer(p))
        })
        || wire.client_conflict.as_ref().is_some_and(|conflict| {
            !wire.has_key
                || wire.state != SyncHealth::Error
                || wire.problem != Some(SyncProblem::Conflict)
                || !conflict.valid()
        })
        || wire
            .preferences
            .is_some_and(|prefs| !wire.has_key || !prefs.valid())
        || wire
            .workspace
            .as_ref()
            .is_some_and(|s| !wire.has_key || !s.valid())
        || (wire.problem == Some(SyncProblem::Review)
            && !wire.workspace.as_ref().is_some_and(Summary::pending))
        || ((wire.relay_available || wire.relay_failed) && wire.preferences.is_none())
        || wire.backups.len() > MAX_BACKUPS
        || wire.backups.iter().any(|backup| backup.created_at < 0)
        || (!wire.backups.is_empty() && wire.backup_count != Some(wire.backups.len() as u64))
    {
        return None;
    }
    Some(SyncSnapshot {
        revision: wire.revision,
        state: wire.state,
        has_key: wire.has_key,
        last_sync_at: wire.last_sync_at.filter(|&ts| ts > 0),
        pulled: wire.pulled,
        pushed: wire.pushed,
        backup_count: wire.backup_count,
        backups: wire.backups,
        used_bytes: wire.used_bytes,
        quota_bytes: wire.quota_bytes,
        statistics: wire.statistics,
        rolled_back: wire.rolled_back,
        reset_review: wire.reset_review,
        fresh_themes: wire.fresh_themes,
        reset_completed: wire.reset_completed,
        problem: wire.problem,
        copied: wire.copied.unwrap_or(false),
        client_conflict: wire.client_conflict,
        preferences: wire.preferences,
        handoff: wire.handoff,
        handoff_peers: wire.handoff_peers,
        workspace: wire.workspace,
        relay_available: wire.relay_available,
        relay_failed: wire.relay_failed,
    })
}

/// Match the restore form in sync-dialogs.tsx. The host still validates
/// the complete recovery code before importing the protected key.
pub(super) fn restore_ready(raw: &str) -> bool {
    raw.trim().encode_utf16().take(16).count() == 16
}

fn validate_recovery_code(raw: &str) -> Result<String, SyncDraftError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SyncDraftError::Empty);
    }
    if trimmed.len() > MAX_RECOVERY_CODE_BYTES || trimmed.chars().any(char::is_control) {
        return Err(SyncDraftError::InvalidFormat);
    }
    Ok(trimmed.to_owned())
}

pub(super) fn build_request_payload(
    action: SyncAction,
    revision: Option<u64>,
    recovery_code: Option<&str>,
) -> Option<Value> {
    match action {
        SyncAction::Status => Some(json!({ "action": action.wire_name() })),
        SyncAction::Handoff(choice, index) => {
            let rev = revision
                .filter(|&r| r > 0 && index < 128 && (choice == Transfer::Request || index == 0))?;
            Some(
                json!({"action":action.wire_name(),"confirmed":true,"revision":rev,"choice":choice,"index":index}),
            )
        }
        SyncAction::Gate(choice, mask) => {
            let rev = revision.filter(|&r| {
                r > 0 && mask != 0 && matches!(choice, Decision::Approve | Decision::Reject)
            })?;
            let indices: Vec<usize> = (0..32).filter(|&i| mask & (1u32 << i) != 0).collect();
            Some(
                json!({"action":action.wire_name(),"confirmed":true,"revision":rev,"choice":choice,"index":indices}),
            )
        }
        SyncAction::Review(choice, index) => {
            let rev = revision.filter(|&r| r > 0 && choice.valid(index))?;
            Some(
                json!({"action":action.wire_name(),"confirmed":true,"revision":rev,"choice":choice,"index":index}),
            )
        }
        SyncAction::Rollback(backup) => {
            let rev = revision.filter(|&r| r > 0 && backup < MAX_BACKUPS)?;
            Some(json!({
                "action": action.wire_name(),
                "confirmed": true,
                "revision": rev,
                "backup": backup,
            }))
        }
        SyncAction::EnableFresh(starter) => {
            let rev = revision.filter(|&r| r > 0 && starter.valid())?;
            Some(
                json!({"action":action.wire_name(), "confirmed":true, "revision":rev, "starter":starter}),
            )
        }
        SyncAction::Configure(preferences) => {
            let rev = revision.filter(|&r| r > 0 && preferences.valid())?;
            Some(
                json!({"action": action.wire_name(), "confirmed":true, "revision":rev, "preferences":preferences}),
            )
        }
        SyncAction::Create
        | SyncAction::Copy
        | SyncAction::SyncNow
        | SyncAction::ResetReview
        | SyncAction::ResetVault => {
            let rev = revision.filter(|&r| r > 0)?;
            Some(json!({
                "action": action.wire_name(),
                "confirmed": true,
                "revision": rev,
            }))
        }
        SyncAction::Restore => {
            let rev = revision.filter(|&r| r > 0)?;
            let code = validate_recovery_code(recovery_code?).ok()?;
            Some(json!({
                "action": action.wire_name(),
                "confirmed": true,
                "revision": rev,
                "recoveryCode": code,
            }))
        }
    }
}

impl SyncState {
    pub(super) fn snapshot(&self) -> Option<&SyncSnapshot> {
        self.snapshot.as_ref()
    }

    pub(super) fn pending_action(&self) -> Option<SyncAction> {
        self.pending.as_ref().map(|p| p.action)
    }

    pub(super) fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn confirm(&self) -> Option<SyncConfirm> {
        self.confirm
    }

    pub(super) fn restore_open(&self) -> bool {
        self.restore_open
    }

    pub(super) fn restore_input(&self) -> Option<&Entity<InputState>> {
        self.restore_input.as_ref()
    }

    pub(super) fn draft_error(&self) -> Option<SyncDraftError> {
        self.draft_error
    }

    pub(super) fn request_error(&self) -> Option<SyncRequestError> {
        self.request_error
    }

    pub(super) fn notice(&self) -> Option<SyncNoticeKind> {
        self.notice
    }

    pub(super) fn copied_notice(&self) -> bool {
        self.copied_notice
    }

    pub(super) fn has_error(&self) -> bool {
        self.request_error.is_some()
            || self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.state == SyncHealth::Error || s.problem.is_some())
    }

    pub(super) fn matches_pending(&self, id: usize, token: u32) -> bool {
        token != 0
            && self
                .pending
                .as_ref()
                .is_some_and(|p| p.token == token && p.id == id)
    }

    pub(super) fn needs_load(&self, ctx: SyncContext) -> bool {
        ctx.eligible_for_actions()
            && self.pending.is_none()
            && self.snapshot.is_none()
            && self.request_error.is_none()
            && self.notice.is_none()
    }

    pub(super) fn can_dispatch(&self, action: SyncAction, ctx: SyncContext) -> bool {
        if ctx.remote || self.pending.is_some() {
            return false;
        }
        match action {
            SyncAction::Status => true,
            SyncAction::ResetReview | SyncAction::ResetVault => {
                self.can_dispatch(SyncAction::SyncNow, ctx)
                    && self
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| action == SyncAction::ResetReview || s.reset_review)
            }
            SyncAction::Handoff(choice, index) => {
                ctx.eligible_for_actions()
                    && self.snapshot.as_ref().is_some_and(|s| match choice {
                        Transfer::Request => {
                            (!s.has_key
                                || matches!(
                                    s.problem,
                                    Some(SyncProblem::Key | SyncProblem::Generation)
                                ))
                                && s.handoff_peers
                                    .as_ref()
                                    .is_some_and(|peers| index < peers.len())
                                && s.handoff
                                    .as_ref()
                                    .is_none_or(|h| h.status != TransferStatus::Pending)
                        }
                        Transfer::Approve | Transfer::Reject => {
                            s.has_key
                                && index == 0
                                && s.handoff.as_ref().is_some_and(|h| {
                                    h.direction == Direction::Incoming
                                        && h.status == TransferStatus::Pending
                                })
                        }
                    })
            }
            SyncAction::EnableFresh(starter) => {
                starter.valid()
                    && self.can_dispatch(SyncAction::Create, ctx)
                    && self
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| s.fresh_themes == Some(starter.offers_themes))
            }
            SyncAction::Create => {
                ctx.eligible_for_actions()
                    && self.snapshot.as_ref().is_some_and(|s| {
                        s.revision > 0
                            && !s.has_key
                            && matches!(s.state, SyncHealth::NoKey | SyncHealth::Error)
                            && s.problem != Some(SyncProblem::VaultNotEmpty)
                    })
            }
            SyncAction::Restore => {
                ctx.eligible_for_actions()
                    && self.snapshot.as_ref().is_some_and(|s| {
                        s.revision > 0
                            && (!s.has_key
                                || matches!(
                                    s.problem,
                                    Some(SyncProblem::Key | SyncProblem::Generation)
                                ))
                            && matches!(s.state, SyncHealth::NoKey | SyncHealth::Error)
                    })
            }
            SyncAction::Configure(prefs) => {
                prefs.valid()
                    && self.can_dispatch(SyncAction::SyncNow, ctx)
                    && self.snapshot.as_ref().is_some_and(|s| {
                        s.preferences.is_some_and(|previous| {
                            previous != prefs
                                && previous
                                    .collections
                                    .allows(prefs.collections, s.workspace.as_ref())
                                && (!prefs.relay_push || previous.relay_push || s.relay_available)
                        })
                    })
            }
            SyncAction::Gate(choice, selected) => {
                matches!(choice, Decision::Approve | Decision::Reject)
                    && selected != 0
                    && self.can_dispatch(SyncAction::SyncNow, ctx)
                    && self
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.workspace.as_ref())
                        .is_some_and(|w| selected & !dialog::mask(w.approvals.len()) == 0)
            }
            SyncAction::Review(choice, index) => {
                self.can_dispatch(SyncAction::SyncNow, ctx)
                    && self
                        .snapshot
                        .as_ref()
                        .and_then(|s| s.workspace.as_ref())
                        .is_some_and(|s| s.can_decide(choice, index))
            }
            SyncAction::Rollback(index) => {
                self.can_dispatch(SyncAction::SyncNow, ctx)
                    && self
                        .snapshot
                        .as_ref()
                        .is_some_and(|s| index < s.backups.len())
            }
            SyncAction::Copy | SyncAction::SyncNow => {
                ctx.eligible_for_actions()
                    && self.snapshot.as_ref().is_some_and(|s| {
                        s.revision > 0
                            && s.has_key
                            && matches!(s.state, SyncHealth::Ready | SyncHealth::Error)
                    })
            }
        }
    }

    pub(super) fn has_transient_ui(&self) -> bool {
        self.dialog.is_some()
            || self.confirm.is_some()
            || self.restore_open
            || self.restore_input.is_some()
            || self.draft_error.is_some()
            || self.copied_notice
    }

    pub(super) fn clear_transient_ui(&mut self) {
        self.dialog = None;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.reset_review = false;
        }
        self.confirm = None;
        self.restore_open = false;
        self.restore_input = None;
        self._restore_sub = None;
        self.draft_error = None;
        self.copied_notice = false;
        if matches!(self.notice, Some(SyncNoticeKind::CopiedToClipboard)) {
            self.notice = None;
        }
    }

    pub(super) fn reconcile_context(&mut self, next: SyncContext) -> bool {
        if self.last_context == Some(next) {
            return false;
        }
        let changed = self.last_context.is_some();
        self.last_context = Some(next);
        if changed {
            self.invalidate_inner();
        }
        changed
    }

    pub(super) fn invalidate_inner(&mut self) {
        self.pending = None;
        self.generation = self.generation.wrapping_add(1);
        self.snapshot = None;
        self.dialog = None;
        self.confirm = None;
        self.restore_open = false;
        self.restore_input = None;
        self._restore_sub = None;
        self.draft_error = None;
        self.request_error = None;
        self.notice = None;
        self.copied_notice = false;
    }

    pub(super) fn cancel_active(&mut self) -> bool {
        // Once submitted, the result must be delivered even after navigation.
        if self.pending_action() == Some(SyncAction::ResetVault) {
            return false;
        }
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.reset_review = false;
        }
        self.dialog = None;
        self.confirm = None;
        self.restore_open = false;
        self.restore_input = None;
        self._restore_sub = None;
        self.draft_error = None;
        self.copied_notice = false;
        if let Some(pending) = self.pending.take() {
            self.generation = self.generation.wrapping_add(1);
            self.request_error = None;
            self.notice = Some(SyncNoticeKind::Cancelled(pending.action));
            true
        } else {
            false
        }
    }

    fn begin(
        &mut self,
        id: usize,
        project: String,
        token: u32,
        action: SyncAction,
        context: SyncContext,
    ) {
        self.last_context = Some(context);
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.reset_review = false;
        }
        self.dialog = None;
        self.confirm = None;
        self.restore_open = false;
        self.restore_input = None;
        self._restore_sub = None;
        self.draft_error = None;
        self.request_error = None;
        self.notice = None;
        self.copied_notice = false;
        self.error_target = Target::Master;
        self.pending = Some(SyncPending {
            target: Target::for_action(action, self.snapshot.as_ref().and_then(|s| s.preferences)),
            id,
            project,
            token,
            action,
            context,
            generation: self.generation,
        });
    }

    pub(super) fn receive(
        &mut self,
        id: usize,
        token: u32,
        project: Option<&str>,
        current_ctx: SyncContext,
        result: Result<Value, String>,
    ) -> SyncReceiveOutcome {
        if token == 0 {
            if id != 0 || current_ctx.remote {
                return SyncReceiveOutcome::Ignored;
            }
            if self.last_context.is_some_and(|prev| prev != current_ctx) {
                self.reconcile_context(current_ctx);
                return SyncReceiveOutcome::Updated { toast: None };
            }
            if self.snapshot.is_none() && self.pending.is_none() {
                return SyncReceiveOutcome::Ignored;
            }
            let Some(snap) = result
                .ok()
                .and_then(parse_sync_snapshot)
                .filter(|s| !s.reset_review && !s.reset_completed)
            else {
                return SyncReceiveOutcome::Ignored;
            };
            if self
                .snapshot
                .as_ref()
                .is_some_and(|cur| snap.revision <= cur.revision)
            {
                return SyncReceiveOutcome::Ignored;
            }
            if matches!(snap.state, SyncHealth::CloudOff | SyncHealth::SignedOut) {
                self.pending = None;
                self.generation = self.generation.wrapping_add(1);
                self.confirm = None;
                self.restore_open = false;
                self.restore_input = None;
                self._restore_sub = None;
                self.draft_error = None;
                self.copied_notice = false;
                self.notice = None;
            }
            // A peer-triggered sync can supersede an open confirmation.
            // Requiring a fresh click prevents reusing an obsolete review.
            self.clear_transient_ui();
            self.snapshot = Some(snap);
            self.error_target = Target::Master;
            self.request_error = None;
            return SyncReceiveOutcome::Updated { toast: None };
        }

        let Some(pending) = self.pending.take_if(|p| p.token == token && p.id == id) else {
            return SyncReceiveOutcome::Ignored;
        };
        if pending.generation != self.generation {
            return SyncReceiveOutcome::Ignored;
        }
        if project != Some(pending.project.as_str()) || pending.context != current_ctx {
            self.invalidate_inner();
            self.last_context = Some(current_ctx);
            return SyncReceiveOutcome::Updated { toast: None };
        }

        self.error_target = pending.target;
        let value = match result {
            Ok(val) => val,
            Err(code) => {
                self.request_error = Some(SyncRequestError::from_code(&code));
                self.copied_notice = false;
                self.notice = None;
                return SyncReceiveOutcome::Updated { toast: None };
            }
        };

        let Some(mut snap) = parse_sync_snapshot(value).filter(|s| {
            (!s.reset_review || pending.action == SyncAction::ResetReview)
                && (!s.reset_completed || pending.action == SyncAction::ResetVault)
        }) else {
            self.request_error = Some(SyncRequestError::InvalidResponse);
            self.copied_notice = false;
            self.notice = None;
            return SyncReceiveOutcome::Updated { toast: None };
        };

        if self
            .snapshot
            .as_ref()
            .is_some_and(|cur| snap.revision < cur.revision)
        {
            self.error_target = Target::Master;
            return SyncReceiveOutcome::Updated { toast: None };
        }

        self.request_error = None;
        self.copied_notice = false;
        self.notice = None;

        let mut toast = None;
        match pending.action {
            SyncAction::ResetReview => {
                if snap.problem.is_none() && !snap.reset_review {
                    self.request_error = Some(SyncRequestError::InvalidResponse);
                }
            }
            SyncAction::ResetVault => {
                if snap.reset_completed {
                    toast = Some(SyncNoticeKind::VaultReset);
                } else if snap.problem.is_none() {
                    self.request_error = Some(SyncRequestError::InvalidResponse);
                }
            }
            SyncAction::Copy => {
                if snap.copied && snap.problem.is_none() && snap.state != SyncHealth::Error {
                    self.copied_notice = true;
                    self.notice = Some(SyncNoticeKind::CopiedToClipboard);
                    toast = Some(SyncNoticeKind::CopiedToClipboard);
                } else if snap.problem.is_none() {
                    // Never fake clipboard success when host did not confirm `copied: true`.
                    snap.problem = Some(SyncProblem::Clipboard);
                }
            }
            SyncAction::Create | SyncAction::EnableFresh(_) => {
                if snap.has_key
                    && ((snap.state == SyncHealth::Ready && snap.problem.is_none())
                        || (matches!(pending.action, SyncAction::EnableFresh(_))
                            && snap.problem == Some(SyncProblem::Review)))
                {
                    self.notice = Some(SyncNoticeKind::KeyCreated);
                    toast = Some(SyncNoticeKind::KeyCreated);
                }
            }
            SyncAction::Restore => {
                if snap.state == SyncHealth::Ready && snap.has_key && snap.problem.is_none() {
                    self.notice = Some(SyncNoticeKind::KeyRestored);
                    toast = Some(SyncNoticeKind::KeyRestored);
                }
            }
            SyncAction::Review(Decision::Apply, _)
                if snap.rolled_back && snap.problem.is_none() =>
            {
                self.notice = Some(SyncNoticeKind::RolledBack);
                toast = self.notice;
            }
            SyncAction::SyncNow | SyncAction::Review(Decision::Apply, _) => {
                if snap.state == SyncHealth::Ready && snap.problem.is_none() {
                    let kind = SyncNoticeKind::Synced {
                        pulled: snap.pulled.unwrap_or(0),
                        pushed: snap.pushed.unwrap_or(0),
                    };
                    self.notice = Some(kind);
                    toast = Some(kind);
                }
            }
            SyncAction::Rollback(_) => {
                if snap.state == SyncHealth::Ready && snap.has_key && snap.problem.is_none() {
                    if snap.rolled_back {
                        self.notice = Some(SyncNoticeKind::RolledBack);
                        toast = self.notice;
                    } else {
                        self.request_error = Some(SyncRequestError::InvalidResponse);
                    }
                }
            }
            SyncAction::Status
            | SyncAction::Handoff(..)
            | SyncAction::Configure(_)
            | SyncAction::Review(..)
            | SyncAction::Gate(..) => {}
        }

        if self.request_error.is_none() && snap.problem.is_none() {
            self.error_target = Target::Master;
        }
        self.snapshot = Some(snap);
        SyncReceiveOutcome::Updated { toast }
    }
}

pub(super) fn notice_message(t: Theme, kind: SyncNoticeKind) -> String {
    match kind {
        SyncNoticeKind::VaultReset => t
            .tr(
                "Cloud vault reset. Sync is off. Your local files and settings are unchanged.",
                "云端加密库已重置，同步已关闭。本机配置与文件已保留。",
            )
            .to_owned(),
        SyncNoticeKind::KeyCreated => t
            .tr(
                "Local sync key created. Copy and store your recovery code safely.",
                "已创建本机加密同步密钥，请及时复制并妥善保存恢复码。",
            )
            .to_owned(),
        SyncNoticeKind::KeyRestored => t
            .tr(
                "Sync key verified and restored on this computer.",
                "已验证并在本机恢复同步密钥。",
            )
            .to_owned(),
        SyncNoticeKind::RolledBack => t
            .tr("Preferences restored on this computer.", "已在本机恢复快照中的偏好。")
            .to_owned(),
        SyncNoticeKind::CopiedToClipboard => t
            .tr(
                "Recovery code copied to the system clipboard. Store it safely.",
                "恢复码已复制到系统剪贴板，请妥善保存。",
            )
            .to_owned(),
        SyncNoticeKind::Synced { pulled, pushed } => {
            if t.zh {
                format!("手动同步已完成：拉取 {pulled} 项，上传 {pushed} 项。")
            } else {
                format!("Manual sync completed: pulled {pulled}, pushed {pushed}.")
            }
        }
        SyncNoticeKind::Cancelled(_) => t
            .tr(
                "Stopped waiting locally. An in-flight host action is not aborted; refresh status to check the actual result.",
                "已停止本机等待（已发出的宿主操作不会被中断）；请点击「刷新状态」确认实际结果。",
            )
            .to_owned(),
    }
}

impl Workbench {
    // The capture fixture renders an offline snapshot only. Services remain
    // disconnected, so no action can contact an account, access a key or sync.
    #[cfg(feature = "visual-tests")]
    pub(crate) fn install_sync_capture(&mut self) -> crate::account_live::State {
        assert!(self.demo && self.live.is_none() && !self.services_ready());
        let previous = std::mem::take(&mut self.live_account);
        self.live_account.snapshot=Some(serde_json::from_value(json!({
         "revision":1,"cloud":true,"account":{"state":"signed-in","email":"desktop@example.invalid","plainText":false,"subscription":"pro"}
      })).expect("isolated account capture"));
        self.live_account.sync.snapshot=Some(parse_sync_snapshot(json!({
        "action":"sync","revision":1,"hasKey":true,"state":"error","problem":"review",
        "preferences":{"enabled":true,"relayPush":false,"settings":true,"clientPrefs":true,
           "terminal":false,"layout":false,"usage":false,
           "collections":{"themes":true,"mcp":true,"commandsRoles":true,"workflows":true,"botPersonas":true,"botPersonasBackupOnly":true}},
        "usedBytes":14680064,"quotaBytes":104857600,"statistics":{"objects":22,"domains":6},
        "backupCount":1,"backups":[{"createdAt":1767225600000_i64,"sizeBytes":4096}],
        "workspace":{"supported":["themes","skills","mcp","workflows","commandsRoles","plugins","memory",
           "secrets","hostsNetwork","tasksBoard","botPersonas","routines","sshBookmarks","modelProviders"],
          "approvals":[{"collection":"workflows","reference":"1b7c3d02","risks":[]},{"collection":"mcp","reference":"296f0e12","risks":[]}],
          "conflicts":[{"collection":"commandsRoles","reference":"a19cc432","risks":[],
          "documents":{"localLines":10,"localBytes":465,"remoteLines":12,"remoteBytes":576,"localAt":1767225600000_i64,"remoteAt":1767225700000_i64}}],
          "remoteBots":2,"botHandles":["example-a","example-b"]}
      })).expect("isolated sync capture"));
        previous
    }

    pub(super) fn live_sync_context(&self) -> SyncContext {
        let cloud = if self.live_settings.loaded() {
            self.settings.use_kettu_cloud
        } else {
            self.live_account.snapshot.as_ref().is_some_and(|s| s.cloud)
        };
        let account = match self.live_account.account() {
            _ if !cloud && self.live_account.backends.external() => AccountScope::LocalVault,
            Some(Account::SignedIn(profile)) => AccountScope::from_email(&profile.email),
            Some(Account::SignedOut { .. }) if self.live_account.backends.external() => {
                AccountScope::LocalVault
            }
            _ => AccountScope::None,
        };
        SyncContext {
            remote: self.is_remote_workspace(),
            cloud: cloud || self.live_account.backends.external(),
            account,
        }
    }

    pub(super) fn live_sync_summary_badge(&self, cloud: bool) -> &'static str {
        let t = self.theme;
        if self.is_remote_workspace() {
            return t.tr("Local only", "仅本机可用");
        }
        if !self.services_ready() {
            return t.tr("Offline", "未连接");
        }
        if !cloud && !self.live_account.backends.external() {
            return t.tr("Off", "已关闭");
        }
        if !self.live_account_signed_in() && !self.live_account.backends.external() {
            return t.tr("Not signed in", "未登录");
        }
        let sync = &self.live_account.sync;
        if sync.is_busy() {
            return t.tr("Working…", "处理中…");
        }
        if sync.has_error() {
            return t.tr("Error", "异常");
        }
        match sync.snapshot().map(|s| s.state) {
            Some(SyncHealth::CloudOff) => t.tr("Off", "已关闭"),
            Some(SyncHealth::SignedOut) => t.tr("Not signed in", "未登录"),
            Some(SyncHealth::Unavailable) => t.tr("Unavailable", "不可用"),
            Some(SyncHealth::NoKey) => t.tr("No key", "未设密钥"),
            Some(SyncHealth::Ready) => t.tr("Ready", "已就绪"),
            Some(SyncHealth::Error) => t.tr("Error", "异常"),
            None => t.tr("Manual", "手动同步"),
        }
    }

    fn clean_restore_input(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(input) = self.live_account.sync.restore_input.take()
            && let Some(window) = window
        {
            input.update(cx, |state, cx| state.clean(window, cx));
        }
        self.live_account.sync._restore_sub = None;
        self.live_account.sync.restore_open = false;
        self.live_account.sync.draft_error = None;
    }

    pub(crate) fn clear_live_sync_transient_ui(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.clean_restore_input(window, cx);
        self.live_account.sync.clear_transient_ui();
    }

    pub(crate) fn cancel_live_sync(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let had_transient = self.live_account.sync.has_transient_ui();
        self.clean_restore_input(window, cx);
        let cancelled = self.live_account.sync.cancel_active();
        if had_transient || cancelled {
            cx.notify();
        }
    }

    pub(crate) fn invalidate_live_sync(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.clean_restore_input(window, cx);
        self.live_account.sync.invalidate_inner();
        let ctx = self.live_sync_context();
        self.live_account.sync.last_context = Some(ctx);
        cx.notify();
    }

    pub(super) fn reconcile_live_sync_context(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_backend_owner();
        let next = self.live_sync_context();
        if self
            .live_account
            .sync
            .last_context
            .is_some_and(|c| c != next)
        {
            self.clean_restore_input(window, cx);
        }
        self.live_account.sync.reconcile_context(next);
    }

    pub(crate) fn leave_live_cloud_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clean_restore_input(Some(window), cx);
        self.live_account.sync.clear_transient_ui();
        if self.live_account.sync.is_busy() {
            self.live_account.sync.cancel_active();
        }
        self.settings.subpage = None;
        self.settings.scroll_epoch += 1;
        cx.notify();
    }

    pub(super) fn load_live_sync(&mut self, cx: &mut Context<Self>) {
        self.reconcile_live_sync_context(None, cx);
        if !self.services_ready() || self.live_account.snapshot.is_none() {
            return;
        }
        if self.live_account.backends.changing() {
            return;
        }
        let ctx = self.live_sync_context();
        if self.live_account.sync.needs_load(ctx) {
            self.dispatch_sync_action(SyncAction::Status, None, cx);
        }
    }

    pub(super) fn refresh_live_sync_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reconcile_live_sync_context(Some(window), cx);
        if !self.services_ready() || self.is_remote_workspace() {
            return;
        }
        self.clean_restore_input(Some(window), cx);
        self.dispatch_sync_action(SyncAction::Status, None, cx);
    }

    pub(super) fn stage_live_sync_confirm(
        &mut self,
        confirm: SyncConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_live_sync_context(Some(window), cx);
        let action = confirm.action();
        let ctx = self.live_sync_context();
        if !self.services_ready() || !self.live_account.sync.can_dispatch(action, ctx) {
            return;
        }
        self.clean_restore_input(Some(window), cx);
        self.live_account.sync.copied_notice = false;
        self.live_account.sync.confirm = Some(confirm);
        self.open_sync_prompt(DialogKind::Confirm, window, cx);
        cx.notify();
    }

    pub(super) fn stage_enable_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = match self
            .live_account
            .sync
            .snapshot()
            .and_then(|s| s.fresh_themes)
        {
            Some(offers_themes) => SyncConfirm::EnableFresh(Starter {
                settings: true,
                client_prefs: true,
                themes: offers_themes,
                offers_themes,
            }),
            None => SyncConfirm::Create,
        };
        self.stage_live_sync_confirm(choice, window, cx);
    }

    pub(super) fn edit_fresh_scope(
        &mut self,
        expected: Starter,
        next: Starter,
        cx: &mut Context<Self>,
    ) {
        if self.live_account.sync.confirm == Some(SyncConfirm::EnableFresh(expected))
            && self
                .live_account
                .sync
                .can_dispatch(SyncAction::EnableFresh(next), self.live_sync_context())
        {
            self.live_account.sync.confirm = Some(SyncConfirm::EnableFresh(next));
            cx.notify();
        }
    }

    pub(super) fn change_sync_extras(
        &mut self,
        expected: SyncConfirm,
        update: impl FnOnce(&mut SyncExtras),
        cx: &mut Context<Self>,
    ) {
        let Some(confirm) = self.live_account.sync.confirm.as_mut() else {
            return;
        };
        if *confirm == expected
            && let Some(extras) = confirm.extras_mut()
        {
            update(extras);
            cx.notify();
        }
    }

    pub(super) fn dismiss_live_sync_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clean_restore_input(Some(window), cx);
        self.live_account.sync.confirm = None;
        if let Some(kind) = self.live_account.sync.dialog.as_ref().map(|d| d.kind) {
            self.live_account.sync.clear_dialog_error(kind);
        }
        let resetting = self
            .live_account
            .sync
            .dialog
            .as_ref()
            .is_some_and(|d| d.kind == DialogKind::Reset);
        self.release_sync_prompt(window, cx);
        if resetting {
            self.live_account.sync.clear_transient_ui();
            self.refresh_live_sync_status(window, cx);
        }
        cx.notify();
    }

    pub(super) fn confirm_live_sync_action(
        &mut self,
        confirm: SyncConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_live_sync_context(Some(window), cx);
        if self.live_account.sync.confirm != Some(confirm) {
            return;
        }
        let action = confirm.action();
        self.release_sync_prompt(window, cx);
        self.dispatch_sync_action(action, None, cx);
        self.live_account.sync.confirm = None;
    }

    pub(super) fn open_live_sync_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reconcile_live_sync_context(Some(window), cx);
        let ctx = self.live_sync_context();
        if !self.services_ready()
            || !self
                .live_account
                .sync
                .can_dispatch(SyncAction::Restore, ctx)
        {
            return;
        }
        self.clean_restore_input(Some(window), cx);
        self.live_account.sync.confirm = None;
        self.live_account.sync.copied_notice = false;
        let ph = self.theme.setting("sync.dialogs.key.restorePlaceholder");
        let ent = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(ph));
        let sub = cx.subscribe_in(
            &ent,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.live_account.sync.draft_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_sync_restore(window, cx);
                }
                _ => {}
            },
        );
        self.open_sync_prompt(DialogKind::Restore, window, cx);
        ent.read(cx).focus_handle(cx).focus(window, cx);
        self.live_account.sync.restore_input = Some(ent);
        self.live_account.sync._restore_sub = Some(sub);
        self.live_account.sync.restore_open = true;
        self.live_account.sync.draft_error = None;
        cx.notify();
    }

    pub(super) fn submit_live_sync_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reconcile_live_sync_context(Some(window), cx);
        let ctx = self.live_sync_context();
        if !self.services_ready()
            || !self
                .live_account
                .sync
                .can_dispatch(SyncAction::Restore, ctx)
        {
            self.clean_restore_input(Some(window), cx);
            self.release_sync_prompt(window, cx);
            cx.notify();
            return;
        }
        let Some(input) = self.live_account.sync.restore_input.clone() else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let raw = input.read(cx).value();
        if !restore_ready(&raw) {
            return;
        }
        // Immediately clear the masked input so recovery codes never linger in UI state.
        input.update(cx, |state, cx| state.clean(window, cx));
        match validate_recovery_code(&raw) {
            Ok(code) => {
                self.clean_restore_input(Some(window), cx);
                self.release_sync_prompt(window, cx);
                self.dispatch_sync_action(SyncAction::Restore, Some(&code), cx);
            }
            Err(err) => {
                self.live_account.sync.draft_error = Some(err);
                cx.notify();
            }
        }
    }

    pub(super) fn dispatch_handoff(
        &mut self,
        revision: u64,
        choice: Transfer,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if self
            .live_account
            .sync
            .snapshot()
            .is_some_and(|s| s.revision == revision)
            && self.live_account.sync.confirm().is_none()
        {
            self.dispatch_sync_action(SyncAction::Handoff(choice, index), None, cx);
        }
    }

    pub(super) fn dispatch_sync_direct(
        &mut self,
        action: SyncAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_live_sync_context(Some(window), cx);
        let ctx = self.live_sync_context();
        if !self.services_ready() || !self.live_account.sync.can_dispatch(action, ctx) {
            return;
        }
        self.clean_restore_input(Some(window), cx);
        self.release_sync_prompt(window, cx);
        self.live_account.sync.confirm = None;
        self.dispatch_sync_action(action, None, cx);
    }

    pub(super) fn dispatch_sync_now(
        &mut self,
        extras: SyncExtras,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reconcile_live_sync_context(Some(window), cx);
        let ctx = self.live_sync_context();
        if !self.services_ready()
            || !self
                .live_account
                .sync
                .can_dispatch(SyncAction::SyncNow, ctx)
        {
            return;
        }
        let revision = self.live_account.sync.snapshot.as_ref().map(|s| s.revision);
        let Some(mut payload) = build_request_payload(SyncAction::SyncNow, revision, None) else {
            self.live_account
                .sync
                .local_error(SyncAction::SyncNow, SyncRequestError::InvalidRequest);
            cx.notify();
            return;
        };
        extras.append_to(true, &mut payload);
        self.clean_restore_input(Some(window), cx);
        self.release_sync_prompt(window, cx);
        self.live_account.sync.confirm = None;
        let id = self.active;
        if let Some(token) = self.send_service("account", id, payload, cx) {
            let project = self.sessions[id].project.clone();
            self.live_account
                .sync
                .begin(id, project, token, SyncAction::SyncNow, ctx);
        } else {
            self.live_account
                .sync
                .local_error(SyncAction::SyncNow, SyncRequestError::RequestFailed);
        }
        cx.notify();
    }

    fn dispatch_sync_action(
        &mut self,
        action: SyncAction,
        recovery_code: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let ctx = self.live_sync_context();
        if !self.services_ready() || !self.live_account.sync.can_dispatch(action, ctx) {
            return;
        }
        let revision = self.live_account.sync.snapshot.as_ref().map(|s| s.revision);
        let Some(mut payload) = build_request_payload(action, revision, recovery_code) else {
            self.live_account
                .sync
                .local_error(action, SyncRequestError::InvalidRequest);
            cx.notify();
            return;
        };
        if let Some(confirm) = self
            .live_account
            .sync
            .confirm
            .filter(|confirm| confirm.action() == action)
        {
            confirm.append_extras(&mut payload);
        }
        let id = self.active;
        if let Some(token) = self.send_service("account", id, payload, cx) {
            let project = self.sessions[id].project.clone();
            self.live_account
                .sync
                .begin(id, project, token, action, ctx);
        } else {
            self.live_account
                .sync
                .local_error(action, SyncRequestError::RequestFailed);
        }
        cx.notify();
    }

    pub(super) fn receive_live_sync(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self
            .sessions
            .get(id)
            .filter(|_| id == self.active)
            .map(|s| s.project.as_str());
        let ctx = self.live_sync_context();
        let sync = &self.live_account.sync;
        let request = sync
            .pending_action()
            .filter(|_| sync.matches_pending(id, token));
        let watching = sync.dialog.as_ref().map(|d| d.kind);
        match self
            .live_account
            .sync
            .receive(id, token, project, ctx, result)
        {
            SyncReceiveOutcome::Ignored => {}
            SyncReceiveOutcome::Updated { toast } => {
                if self.live_account.sync.restore_input.is_some()
                    && !self.live_account.sync.restore_open
                {
                    self.clean_restore_input(Some(window), cx);
                }
                if let Some(kind) = toast {
                    let msg = notice_message(self.theme, kind);
                    self.notice(msg, cx);
                }
                if self.settings.subpage == Some(SubPage::CloudSync) {
                    let failed_dialog =
                        request.and_then(|action| self.live_account.sync.failed_dialog(action));
                    if self.overlay == Some(crate::actions::Overlay::Settings)
                        && let Some(kind) = failed_dialog
                        && let Some(revision) =
                            self.live_account.sync.snapshot().map(|s| s.revision)
                    {
                        if kind == DialogKind::Restore {
                            self.open_live_sync_restore(window, cx);
                        } else {
                            self.open_sync_review(kind, revision, window, cx);
                        }
                        if let Some(SyncAction::Gate(_, selected)) = request
                            && let Some(d) = self.live_account.sync.dialog.as_mut()
                            && d.kind == DialogKind::Gate
                        {
                            d.selected &= selected;
                        }
                    } else if self.overlay == Some(crate::actions::Overlay::Settings)
                        && self
                            .live_account
                            .sync
                            .can_dispatch(SyncAction::ResetVault, ctx)
                        && self.live_account.sync.request_error().is_none()
                    {
                        self.open_sync_prompt(DialogKind::Reset, window, cx);
                    } else if self.overlay == Some(crate::actions::Overlay::Settings)
                        && self
                            .live_account
                            .sync
                            .snapshot()
                            .is_some_and(|s| s.handoff.is_some())
                    {
                        if watching == Some(DialogKind::Transfer) {
                            self.open_sync_prompt(DialogKind::Transfer, window, cx);
                        } else if watching == Some(DialogKind::Receive)
                            || matches!(request, Some(SyncAction::Handoff(Transfer::Request, _)))
                        {
                            self.open_sync_prompt(DialogKind::Receive, window, cx);
                        }
                    }
                    self.load_live_sync(cx);
                }
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(remote: bool, cloud: bool, email: Option<&str>) -> SyncContext {
        SyncContext {
            remote,
            cloud,
            account: email.map_or(AccountScope::None, AccountScope::from_email),
        }
    }

    fn sync_frame(
        revision: u64,
        state: &str,
        has_key: bool,
        problem: Option<&str>,
        copied: Option<bool>,
    ) -> Result<Value, String> {
        let mut obj = serde_json::Map::new();
        obj.insert("action".into(), json!("sync"));
        obj.insert("revision".into(), json!(revision));
        obj.insert("state".into(), json!(state));
        obj.insert("hasKey".into(), json!(has_key));
        if let Some(p) = problem {
            obj.insert("problem".into(), json!(p));
        }
        if let Some(c) = copied {
            obj.insert("copied".into(), json!(c));
        }
        Ok(Value::Object(obj))
    }

    #[test]
    fn onboarding_stages_only_the_available_ordinary_domains() {
        let local = ctx(false, true, Some("starter@example.invalid"));
        let mut state = SyncState {
            snapshot: parse_sync_snapshot(json!({"action":"sync","revision":1,
                "state":"no-key","hasKey":false,"freshThemes":false})),
            ..Default::default()
        };
        let grant = Starter {
            settings: true,
            client_prefs: true,
            themes: false,
            offers_themes: false,
        };
        assert!(state.can_dispatch(SyncAction::EnableFresh(grant), local));
        assert!(!state.can_dispatch(
            SyncAction::EnableFresh(Starter {
                themes: true,
                ..grant
            }),
            local
        ));
        assert!(!state.can_dispatch(
            SyncAction::EnableFresh(Starter {
                settings: false,
                client_prefs: false,
                ..grant
            }),
            local
        ));
        assert!(!state.can_dispatch(
            SyncAction::EnableFresh(grant),
            ctx(true, true, Some("starter@example.invalid"))
        ));
        assert_eq!(
            build_request_payload(SyncAction::EnableFresh(grant), Some(1), None),
            Some(
                json!({"action":"syncEnableFresh","revision":1,"confirmed":true,
                "starter":{"settings":true,"clientPrefs":true,"themes":false}})
            )
        );
        state.begin(1, "p".into(), 31, SyncAction::EnableFresh(grant), local);
        let accepted = state.receive(
            1,
            31,
            Some("p"),
            local,
            sync_frame(2, "ready", true, None, None),
        );
        assert_eq!(
            accepted,
            SyncReceiveOutcome::Updated {
                toast: Some(SyncNoticeKind::KeyCreated)
            }
        );
        assert!(!state.copied_notice());
        assert!(!state.can_dispatch(SyncAction::EnableFresh(grant), local));
        assert!(
            parse_sync_snapshot(json!({"action":"sync","revision":2,
            "state":"ready","hasKey":true,"freshThemes":true}))
            .is_none()
        );
    }

    #[test]
    fn vault_reset_needs_a_local_enabled_account_and_the_requested_review() {
        let local = ctx(false, true, Some("owner@example.invalid"));
        let mut active = json!({
            "action":"sync", "state":"ready", "hasKey":true, "revision":3,
            "preferences":{"enabled":true,"relayPush":false,"settings":true,
            "clientPrefs":false,"usage":false,"layout":false,"terminal":false}
        });
        let mut state = SyncState {
            snapshot: parse_sync_snapshot(active.clone()),
            ..Default::default()
        };
        assert!(state.can_dispatch(SyncAction::ResetReview, local));
        assert!(!state.can_dispatch(
            SyncAction::ResetReview,
            ctx(true, true, Some("owner@example.invalid"))
        ));
        assert!(!state.can_dispatch(
            SyncAction::ResetReview,
            ctx(false, false, Some("owner@example.invalid"))
        ));
        assert!(!state.can_dispatch(SyncAction::ResetVault, local));
        active["revision"] = json!(4);
        active["resetReview"] = json!(true);
        assert_eq!(
            state.receive(0, 0, None, local, Ok(active.clone())),
            SyncReceiveOutcome::Ignored
        );
        assert!(!state.can_dispatch(SyncAction::ResetVault, local));
        state.begin(1, "project".into(), 8, SyncAction::ResetReview, local);
        state.receive(1, 8, Some("project"), local, Ok(active.clone()));
        assert!(state.can_dispatch(SyncAction::ResetVault, local));
        state.clear_transient_ui();
        assert!(!state.can_dispatch(SyncAction::ResetVault, local));
        // Paused sync with a local key still permits reviewing and resetting the vault.
        active["preferences"]["enabled"] = json!(false);
        let paused_review = parse_sync_snapshot(active.clone()).expect("paused reset review");
        assert!(paused_review.reset_review);
        let mut paused_state = SyncState {
            snapshot: parse_sync_snapshot(json!({
                "action":"sync", "state":"ready", "hasKey":true, "revision":5,
                "preferences":{"enabled":false,"relayPush":false,"settings":true,
                "clientPrefs":false,"usage":false,"layout":false,"terminal":false}
            })),
            ..Default::default()
        };
        assert!(paused_state.can_dispatch(SyncAction::ResetReview, local));
        paused_state.begin(1, "project".into(), 11, SyncAction::ResetReview, local);
        active["revision"] = json!(6);
        paused_state.receive(1, 11, Some("project"), local, Ok(active.clone()));
        assert!(paused_state.can_dispatch(SyncAction::ResetVault, local));
        active["hasKey"] = json!(false);
        assert!(parse_sync_snapshot(active).is_none());
        for (action, name) in [
            (SyncAction::ResetReview, "syncResetReview"),
            (SyncAction::ResetVault, "syncResetVault"),
        ] {
            assert_eq!(build_request_payload(action, None, None), None);
            assert_eq!(
                build_request_payload(action, Some(4), None),
                Some(json!({"action":name,"revision":4,"confirmed":true}))
            );
        }
    }

    #[test]
    fn generation_mismatch_with_local_key_allows_restore_and_peer_handoff() {
        let local = ctx(false, true, Some("owner@example.invalid"));
        let generation_err = json!({
            "action": "sync",
            "state": "error",
            "hasKey": true,
            "revision": 7,
            "problem": "generation",
            "handoffPeers": ["Workstation"],
            "preferences": {
                "enabled": true,
                "relayPush": false,
                "settings": true,
                "clientPrefs": false,
                "usage": false,
                "layout": false,
                "terminal": false
            }
        });
        let snapshot = parse_sync_snapshot(generation_err).expect("generation snapshot");
        assert_eq!(snapshot.problem, Some(SyncProblem::Generation));
        assert_eq!(
            snapshot.handoff_peers.as_deref(),
            Some(&["Workstation".to_string()][..])
        );
        let state = SyncState {
            snapshot: Some(snapshot),
            ..Default::default()
        };
        assert!(state.can_dispatch(SyncAction::Restore, local));
        assert!(state.can_dispatch(SyncAction::Handoff(Transfer::Request, 0), local));
        assert!(state.can_dispatch(SyncAction::ResetReview, local));
    }

    #[test]
    fn vault_reset_has_no_local_cancel_after_submission_and_requires_explicit_success() {
        let local = ctx(false, true, Some("owner@example.invalid"));
        let mut state = SyncState::default();
        state.begin(1, "project".into(), 9, SyncAction::ResetVault, local);
        assert!(!state.cancel_active());
        let no_key = json!({"action":"sync","state":"no-key","hasKey":false,"revision":5});
        let result = state.receive(1, 9, Some("project"), local, Ok(no_key.clone()));
        assert_eq!(result, SyncReceiveOutcome::Updated { toast: None });
        assert_eq!(
            state.request_error(),
            Some(SyncRequestError::InvalidResponse)
        );

        state.begin(1, "project".into(), 10, SyncAction::ResetVault, local);
        let mut completed = no_key;
        completed["revision"] = json!(6);
        completed["resetCompleted"] = json!(true);
        let result = state.receive(1, 10, Some("project"), local, Ok(completed.clone()));
        assert_eq!(
            result,
            SyncReceiveOutcome::Updated {
                toast: Some(SyncNoticeKind::VaultReset)
            }
        );
        completed["problem"] = json!("reset-local");
        assert!(parse_sync_snapshot(completed).is_none());
    }

    #[test]
    fn wire_request_payloads_enforce_confirmed_revision_and_status_shape() {
        assert_eq!(
            build_request_payload(SyncAction::Status, None, None),
            Some(json!({ "action": "syncStatus" }))
        );
        assert_eq!(build_request_payload(SyncAction::Create, None, None), None);
        assert_eq!(
            build_request_payload(SyncAction::Create, Some(0), None),
            None
        );
        assert_eq!(
            build_request_payload(SyncAction::Create, Some(3), None),
            Some(json!({ "action": "syncCreate", "confirmed": true, "revision": 3 }))
        );
        assert_eq!(
            build_request_payload(SyncAction::Copy, Some(4), None),
            Some(json!({ "action": "syncCopy", "confirmed": true, "revision": 4 }))
        );
        assert_eq!(
            build_request_payload(SyncAction::SyncNow, Some(5), None),
            Some(json!({ "action": "syncNow", "confirmed": true, "revision": 5 }))
        );
        assert_eq!(
            build_request_payload(SyncAction::Restore, Some(6), Some("   ")),
            None
        );
        assert_eq!(
            build_request_payload(SyncAction::Restore, Some(6), Some("  CODE-1234  ")),
            Some(json!({
                "action": "syncRestore",
                "confirmed": true,
                "revision": 6,
                "recoveryCode": "CODE-1234"
            }))
        );
    }

    #[test]
    fn handoff_is_limited_to_a_reviewed_peer_or_an_incoming_comparison_code() {
        let ctx = ctx(false, true, Some("local@example.invalid"));
        let mut state = SyncState {
            snapshot: parse_sync_snapshot(json!({"action":"sync","state":"no-key","revision":8,
                "hasKey":false,"handoffPeers":["Office"]})),
            ..Default::default()
        };
        let request = SyncAction::Handoff(Transfer::Request, 0);
        let approve = SyncAction::Handoff(Transfer::Approve, 0);
        assert!(state.can_dispatch(request, ctx));
        assert!(!state.can_dispatch(SyncAction::Handoff(Transfer::Request, 1), ctx));
        assert!(!state.can_dispatch(approve, ctx));
        assert_eq!(
            build_request_payload(request, Some(8), None),
            Some(json!({
                "action":"syncHandoff","choice":"request","index":0,"confirmed":true,"revision":8
            }))
        );
        let mut frame = json!({"action":"sync","state":"ready","revision":9,"hasKey":true,
            "handoff":{"direction":"incoming","status":"pending","name":"Work","code":"153 413","via":"direct"}});
        state.snapshot = parse_sync_snapshot(frame.clone());
        assert!(state.can_dispatch(approve, ctx));
        assert!(!state.can_dispatch(request, ctx));
        assert!(!state.can_dispatch(SyncAction::Handoff(Transfer::Reject, 3), ctx));
        frame["handoff"]["code"] = json!("153413");
        assert!(parse_sync_snapshot(frame.clone()).is_none());
        frame["handoff"]["code"] = json!("123 456");
        frame["handoff"]["name"] = json!("Work\nDevice");
        assert!(parse_sync_snapshot(frame).is_none());
    }

    #[test]
    fn peer_sync_grants_require_a_key_a_fresh_revision_and_selected_domains() {
        let grant = SyncPreferences {
            enabled: true,
            relay_push: true,
            auto_trust_handoff: None,
            executable_gate: None,
            collections: Default::default(),
            settings: false,
            client_prefs: true,
            usage: false,
            layout: false,
            terminal: false,
        };
        let payload = build_request_payload(SyncAction::Configure(grant), Some(8), None).unwrap();
        assert_eq!(
            payload,
            json!({
                "action":"syncConfigure","revision":8,"confirmed":true,
                "preferences":{"enabled":true,"relayPush":true,"settings":false,
                    "clientPrefs":true,"usage":false,"layout":false,"terminal":false}
            })
        );
        assert_eq!(
            build_request_payload(SyncAction::Configure(grant), None, None),
            None
        );
        let mut invalid = grant;
        invalid.terminal = true;
        assert_eq!(
            build_request_payload(SyncAction::Configure(invalid), Some(8), None),
            None
        );
        let mut projected = json!({
            "action":"sync","revision":8,"state":"ready","hasKey":true,
            "preferences":grant,"relayAvailable":true
        });
        let snap = parse_sync_snapshot(projected.clone()).unwrap();
        assert_eq!(snap.preferences, Some(grant));
        let mut request = json!({});
        grant.extras().append_to(true, &mut request);
        assert_eq!(request["extras"], json!(["clientPrefs", "clientOnly"]));
        let context = ctx(false, true, Some("owner@example.invalid"));
        let mut state = SyncState {
            snapshot: Some(snap),
            last_context: Some(context),
            confirm: Some(SyncConfirm::Create),
            ..Default::default()
        };
        projected["revision"] = json!(9);
        state.receive(0, 0, None, context, Ok(projected.clone()));
        assert_eq!(state.confirm(), None);
        assert_eq!(state.snapshot().unwrap().revision, 9);
        projected["hasKey"] = json!(false);
        assert_eq!(parse_sync_snapshot(projected.clone()), None);
        projected["hasKey"] = json!(true);
        projected["preferences"]["clientLocal"] = json!(true);
        assert_eq!(parse_sync_snapshot(projected), None);
    }

    #[test]
    fn cross_client_sync_requires_a_typed_conflict_and_a_specific_choice() {
        let snapshot = json!({
            "action": "sync", "revision": 5, "state": "error", "hasKey": true, "problem": "conflict",
            "clientConflict": {"fields": ["general.language", "appearance.zoom"], "usage": false}
        });
        let parsed = parse_sync_snapshot(snapshot.clone()).unwrap();
        assert_eq!(
            parsed.client_conflict.unwrap().fields,
            [ClientField::Language, ClientField::Zoom]
        );
        for invalid in [
            json!({"fields":["general.strictPermissions"],"usage":false}),
            json!({"fields":["usage.tokenUnit"],"usage":false}),
            json!({"fields":["appearance.zoom", "appearance.zoom"],"usage":false}),
            json!({"fields":["general.language"],"usage":false,"value":"unexpected"}),
            json!({"fields":[],"usage":false}),
        ] {
            let mut bad = snapshot.clone();
            bad["clientConflict"] = invalid;
            assert!(parse_sync_snapshot(bad).is_none());
        }
        for (choice, key) in [
            (ClientChoice::Local, "clientLocal"),
            (ClientChoice::Remote, "clientRemote"),
        ] {
            let extras = SyncExtras {
                client_prefs: true,
                terminal: true,
                decision: Some(choice),
                ..Default::default()
            };
            let mut request = json!({});
            extras.append_to(true, &mut request);
            assert_eq!(request["extras"], json!(["terminal", "clientPrefs", key]));
            SyncConfirm::Rollback(0, extras).append_extras(&mut request);
            assert_eq!(request["extras"], json!(["terminal"]));
        }
    }

    #[test]
    fn workspace_approvals_require_the_visible_revision_and_account() {
        let ctx = ctx(false, true, Some("fixture@example.test"));
        let mut sync = SyncState::default();
        let pending = json!({
          "action":"sync","revision":7,"hasKey":true,"state":"error","problem":"review",
          "preferences":{"enabled":true,"relayPush":false,"settings":false,"clientPrefs":false,
            "terminal":false,"layout":false,"usage":false,"collections":{"workflows":true}},
          "workspace":{"supported":["workflows"],"approvals":[{"collection":"workflows","reference":"c3b189e2","risks":[]}]}
        });
        sync.begin(0, "proj".into(), 3, SyncAction::Status, ctx);
        sync.receive(0, 3, Some("proj"), ctx, Ok(pending.clone()));
        let review_action = SyncAction::Review(Decision::Approve, 0);
        assert!(sync.can_dispatch(review_action, ctx));
        assert!(!sync.can_dispatch(SyncAction::Review(Decision::Approve, 1), ctx));
        assert!(sync.can_dispatch(SyncAction::Gate(Decision::Approve, 1), ctx));
        assert!(!sync.can_dispatch(SyncAction::Gate(Decision::Approve, 3), ctx));
        assert!(!sync.can_dispatch(SyncAction::Gate(Decision::Reject, 0), ctx));
        assert!(!sync.can_dispatch(SyncAction::Gate(Decision::Local, 1), ctx));
        assert_eq!(
            build_request_payload(
                SyncAction::Gate(Decision::Approve, 0x80000005),
                Some(7),
                None
            ),
            Some(
                json!({"action":"syncReview","choice":"approve","confirmed":true,"revision":7,"index":[0,2,31]})
            )
        );
        assert!(
            build_request_payload(SyncAction::Gate(Decision::Approve, 0), Some(7), None).is_none()
        );
        assert!(!sync.can_dispatch(SyncAction::Review(Decision::Apply, 0), ctx));
        assert!(!sync.can_dispatch(
            review_action,
            SyncContext {
                remote: true,
                ..ctx
            }
        ));
        assert_eq!(
            build_request_payload(review_action, Some(7), None),
            Some(
                json!({"action":"syncReview","choice":"approve","confirmed":true,"revision":7,"index":0})
            )
        );
        assert!(build_request_payload(review_action, None, None).is_none());
        let extras = sync.snapshot().unwrap().preferences.unwrap().extras();
        for is_sync_now in [true, false] {
            let mut payload = json!({});
            extras.append_to(is_sync_now, &mut payload);
            assert_eq!(payload["extras"], json!(["collections", "collectionsOnly"]));
        }
        for (field, value) in [
            ("reference", "bad"),
            ("command", "secret"),
            ("collection", "secrets"),
        ] {
            let mut bad = pending.clone();
            bad["workspace"]["approvals"][0][field] = json!(value);
            assert!(parse_sync_snapshot(bad).is_none());
        }
    }

    #[test]
    fn sync_extras_and_snapshots_are_scoped_to_a_confirmed_operation() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let bob = ctx(false, true, Some("bob@example.test"));
        let mut sync = SyncState::default();
        sync.begin(0, "proj".into(), 40, SyncAction::Status, alice);
        let ready = json!({
            "action":"sync", "revision": 9, "state":"ready", "hasKey": true, "usedBytes": 1200,
            "quotaBytes": 4096, "backupCount": 1, "backups": [{"createdAt": 1000, "sizeBytes": 81}]
        });
        sync.receive(0, 40, Some("proj"), alice, Ok(ready.clone()));
        let action = SyncAction::Rollback(0);
        assert!(sync.can_dispatch(action, alice));
        assert!(!sync.can_dispatch(SyncAction::Rollback(1), alice));
        assert!(!sync.can_dispatch(action, ctx(true, true, Some("alice@example.test"))));
        let mut invalid = ready.clone();
        invalid["backups"][0]["id"] = json!("must stay local");
        assert_eq!(parse_sync_snapshot(invalid), None);
        let confirm = SyncConfirm::Rollback(
            0,
            SyncExtras {
                usage: true,
                ..Default::default()
            },
        );
        let mut payload = build_request_payload(confirm.action(), Some(9), None).unwrap();
        confirm.append_extras(&mut payload);
        assert_eq!(
            payload,
            json!({
                "action":"syncRollback", "confirmed":true, "revision":9, "backup":0, "extras":["usage"]
            })
        );
        assert_eq!(
            build_request_payload(SyncAction::Rollback(MAX_BACKUPS), Some(9), None),
            None
        );
        sync.confirm = Some(confirm);
        sync.begin(0, "proj".into(), 41, action, alice);
        assert_eq!(sync.confirm(), None);
        sync.receive(0, 41, Some("proj"), alice, Ok(ready.clone()));
        assert_eq!(
            sync.request_error(),
            Some(SyncRequestError::InvalidResponse)
        );
        assert_eq!(sync.notice(), None);
        sync.begin(0, "proj".into(), 42, action, alice);
        let mut restored = ready;
        restored["revision"] = json!(10);
        restored["rolledBack"] = json!(true);
        sync.receive(0, 42, Some("proj"), alice, Ok(restored));
        assert_eq!(sync.notice(), Some(SyncNoticeKind::RolledBack));
        sync.confirm = Some(confirm);
        sync.reconcile_context(bob);
        assert_eq!(sync.confirm(), None);
        assert!(!sync.can_dispatch(action, bob));
    }

    #[test]
    fn recovery_code_validation_rejects_empty_and_control_characters() {
        assert!(!restore_ready(""));
        assert!(!restore_ready("   short example   "));
        assert!(!restore_ready("    123456789012345   "));
        assert!(restore_ready("  1234567890123456  "));
        assert_eq!(validate_recovery_code("   "), Err(SyncDraftError::Empty));
        assert_eq!(
            validate_recovery_code("abc\ndef"),
            Err(SyncDraftError::InvalidFormat)
        );
        assert_eq!(
            validate_recovery_code(&"a".repeat(MAX_RECOVERY_CODE_BYTES + 1)),
            Err(SyncDraftError::InvalidFormat)
        );
        assert_eq!(
            validate_recovery_code("  ABCD-1234-EFGH  "),
            Ok("ABCD-1234-EFGH".into())
        );
    }

    #[test]
    fn cross_account_or_cloud_off_cancels_and_blocks_late_reply() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let bob = ctx(false, true, Some("bob@example.test"));
        let cloud_off = ctx(false, false, Some("alice@example.test"));

        let mut sync = SyncState::default();
        sync.reconcile_context(alice);
        sync.begin(0, "proj".into(), 11, SyncAction::Status, alice);
        let outcome = sync.receive(
            0,
            11,
            Some("proj"),
            alice,
            sync_frame(1, "ready", true, None, None),
        );
        assert_eq!(outcome, SyncReceiveOutcome::Updated { toast: None });
        assert_eq!(sync.snapshot().unwrap().revision, 1);

        // Start syncNow for Alice, then switch account to Bob before reply arrives.
        sync.begin(0, "proj".into(), 12, SyncAction::SyncNow, alice);
        assert!(sync.reconcile_context(bob));
        assert!(!sync.is_busy());
        assert!(sync.snapshot().is_none());
        // Late reply for Alice's token is completely ignored and never pollutes Bob.
        assert_eq!(
            sync.receive(
                0,
                12,
                Some("proj"),
                bob,
                sync_frame(2, "ready", true, None, None)
            ),
            SyncReceiveOutcome::Ignored
        );
        assert!(sync.snapshot().is_none());

        // Even if reconcile wasn't called yet, receive itself drops a context-mismatched reply.
        sync.begin(0, "proj".into(), 13, SyncAction::SyncNow, alice);
        let dropped = sync.receive(
            0,
            13,
            Some("proj"),
            cloud_off,
            sync_frame(3, "ready", true, None, None),
        );
        assert_eq!(dropped, SyncReceiveOutcome::Updated { toast: None });
        assert!(sync.snapshot().is_none());
    }

    #[test]
    fn user_cancel_blocks_late_reply_and_prevents_auto_reload() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let mut sync = SyncState::default();
        sync.reconcile_context(alice);
        sync.begin(0, "proj".into(), 21, SyncAction::Status, alice);
        assert!(sync.cancel_active());
        assert_eq!(
            sync.notice(),
            Some(SyncNoticeKind::Cancelled(SyncAction::Status))
        );
        assert!(!sync.needs_load(alice));
        assert_eq!(
            sync.receive(
                0,
                21,
                Some("proj"),
                alice,
                sync_frame(1, "ready", true, None, None)
            ),
            SyncReceiveOutcome::Ignored
        );
        assert!(sync.snapshot().is_none());
    }

    #[test]
    fn copy_only_shows_success_when_copied_is_true_and_surfaces_silent_failure() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let mut sync = SyncState::default();
        sync.reconcile_context(alice);
        sync.begin(0, "proj".into(), 30, SyncAction::Status, alice);
        sync.receive(
            0,
            30,
            Some("proj"),
            alice,
            sync_frame(1, "ready", true, None, None),
        );

        // Host returns copied: false without a problem -> must surface clipboard error, never success.
        sync.begin(0, "proj".into(), 31, SyncAction::Copy, alice);
        let fail = sync.receive(
            0,
            31,
            Some("proj"),
            alice,
            sync_frame(1, "ready", true, None, Some(false)),
        );
        assert_eq!(fail, SyncReceiveOutcome::Updated { toast: None });
        assert!(!sync.copied_notice());
        assert_eq!(
            sync.snapshot().unwrap().problem,
            Some(SyncProblem::Clipboard)
        );

        // Explicit success with copied: true shows copied notice.
        sync.begin(0, "proj".into(), 32, SyncAction::Copy, alice);
        let ok = sync.receive(
            0,
            32,
            Some("proj"),
            alice,
            sync_frame(2, "ready", true, None, Some(true)),
        );
        assert_eq!(
            ok,
            SyncReceiveOutcome::Updated {
                toast: Some(SyncNoticeKind::CopiedToClipboard)
            }
        );
        assert!(sync.copied_notice());
    }

    #[test]
    fn stale_revision_and_remote_workspace_are_strictly_blocked() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let remote = ctx(true, true, Some("alice@example.test"));
        let mut sync = SyncState::default();
        assert!(!sync.needs_load(remote));
        assert!(!sync.can_dispatch(SyncAction::Status, remote));

        sync.reconcile_context(alice);
        sync.begin(0, "proj".into(), 40, SyncAction::Status, alice);
        sync.receive(
            0,
            40,
            Some("proj"),
            alice,
            sync_frame(5, "ready", true, None, None),
        );
        assert_eq!(sync.snapshot().unwrap().revision, 5);

        // Older push revision is ignored.
        assert_eq!(
            sync.receive(
                0,
                0,
                None,
                alice,
                sync_frame(4, "no-key", false, None, None)
            ),
            SyncReceiveOutcome::Ignored
        );
        assert_eq!(sync.snapshot().unwrap().revision, 5);

        // Newer push revision updates state.
        assert_eq!(
            sync.receive(
                0,
                0,
                None,
                alice,
                sync_frame(6, "cloud-off", true, None, None)
            ),
            SyncReceiveOutcome::Updated { toast: None }
        );
        assert_eq!(sync.snapshot().unwrap().state, SyncHealth::CloudOff);
    }

    #[test]
    fn sync_now_reports_pulled_pushed_and_backup_counts_without_exposing_raw_errors() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let mut sync = SyncState::default();
        sync.reconcile_context(alice);
        sync.begin(0, "proj".into(), 50, SyncAction::Status, alice);
        sync.receive(
            0,
            50,
            Some("proj"),
            alice,
            sync_frame(1, "ready", true, None, None),
        );

        sync.begin(0, "proj".into(), 51, SyncAction::SyncNow, alice);
        let outcome = sync.receive(
            0,
            51,
            Some("proj"),
            alice,
            Ok(json!({
                "action": "sync",
                "revision": 2,
                "state": "ready",
                "hasKey": true,
                "lastSyncAt": 1734567890000i64,
                "pulled": 3,
                "pushed": 2,
                "backupCount": 4
            })),
        );
        assert_eq!(
            outcome,
            SyncReceiveOutcome::Updated {
                toast: Some(SyncNoticeKind::Synced {
                    pulled: 3,
                    pushed: 2
                })
            }
        );
        let snap = sync.snapshot().unwrap();
        assert_eq!(snap.last_sync_at, Some(1734567890000));
        assert_eq!(snap.pulled, Some(3));
        assert_eq!(snap.pushed, Some(2));
        assert_eq!(snap.backup_count, Some(4));

        // Raw host error strings map strictly to safe fixed error categories.
        sync.begin(0, "proj".into(), 52, SyncAction::SyncNow, alice);
        sync.receive(
            0,
            52,
            Some("proj"),
            alice,
            Err("EACCES /Users/secret/recovery.key".into()),
        );
        assert_eq!(sync.request_error(), Some(SyncRequestError::RequestFailed));
        assert_eq!(
            SyncRequestError::from_code("conflict"),
            SyncRequestError::Conflict
        );
    }

    #[test]
    fn vault_not_empty_blocks_create_and_allows_restore() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let mut sync = SyncState::default();
        sync.reconcile_context(alice);
        sync.begin(0, "proj".into(), 60, SyncAction::Status, alice);
        sync.receive(
            0,
            60,
            Some("proj"),
            alice,
            sync_frame(2, "error", false, Some("vault-not-empty"), None),
        );
        assert!(!sync.can_dispatch(SyncAction::Create, alice));
        assert!(sync.can_dispatch(SyncAction::Restore, alice));
        assert!(!sync.can_dispatch(SyncAction::SyncNow, alice));
        assert!(!sync.can_dispatch(SyncAction::Copy, alice));
    }

    #[test]
    fn key_mismatch_with_existing_key_allows_restore_and_peer_handoff() {
        let alice = ctx(false, true, Some("alice@example.test"));
        let mut sync = SyncState::default();
        sync.reconcile_context(alice);
        sync.begin(0, "proj".into(), 70, SyncAction::Status, alice);
        sync.receive(
            0,
            70,
            Some("proj"),
            alice,
            Ok(json!({
                "action": "sync",
                "revision": 3,
                "state": "error",
                "hasKey": true,
                "problem": "key",
                "handoffPeers": ["Office Mac"]
            })),
        );
        assert!(sync.can_dispatch(SyncAction::Restore, alice));
        assert!(sync.can_dispatch(SyncAction::Handoff(Transfer::Request, 0), alice));
        assert!(!sync.can_dispatch(SyncAction::Handoff(Transfer::Request, 1), alice));

        // Once healthy again, existing key cannot be overwritten by restore or peer request.
        sync.begin(0, "proj".into(), 71, SyncAction::Status, alice);
        sync.receive(
            0,
            71,
            Some("proj"),
            alice,
            sync_frame(4, "ready", true, None, None),
        );
        assert!(!sync.can_dispatch(SyncAction::Restore, alice));
        assert!(!sync.can_dispatch(SyncAction::Handoff(Transfer::Request, 0), alice));
    }
}
