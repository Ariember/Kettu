//! Manual common-preference sync state machine and wire contract under service `account`.
//! Uses an independent request token, blocks stale or cross-account replies, never triggers
//! sync or clipboard actions automatically, and never logs or retains recovery codes.

use crate::{Workbench, account_live::Account, settings::SubPage, ui::Theme};
use gpui::{AppContext as _, Context, Entity, Focusable as _, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_RECOVERY_CODE_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncAction {
    Status,
    Create,
    Copy,
    Restore,
    SyncNow,
}

impl SyncAction {
    pub(super) const fn wire_name(self) -> &'static str {
        match self {
            Self::Status => "syncStatus",
            Self::Create => "syncCreate",
            Self::Copy => "syncCopy",
            Self::Restore => "syncRestore",
            Self::SyncNow => "syncNow",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncConfirm {
    Create,
    Copy,
    SyncNow,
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
    Generation,
    Conflict,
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
    KeyRestored,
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
        !self.remote && self.cloud && self.account.is_signed_in()
    }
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
    problem: Option<SyncProblem>,
    #[serde(default)]
    copied: Option<bool>,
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
    pub(super) problem: Option<SyncProblem>,
    pub(super) copied: bool,
}

struct SyncPending {
    id: usize,
    project: String,
    token: u32,
    action: SyncAction,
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
    if wire.action != "sync" || wire.revision == 0 {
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
        problem: wire.problem,
        copied: wire.copied.unwrap_or(false),
    })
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
        SyncAction::Create | SyncAction::Copy | SyncAction::SyncNow => {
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
                            && !s.has_key
                            && matches!(s.state, SyncHealth::NoKey | SyncHealth::Error)
                    })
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
        self.confirm.is_some()
            || self.restore_open
            || self.restore_input.is_some()
            || self.draft_error.is_some()
            || self.copied_notice
    }

    pub(super) fn clear_transient_ui(&mut self) {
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
        self.confirm = None;
        self.restore_open = false;
        self.restore_input = None;
        self._restore_sub = None;
        self.draft_error = None;
        self.request_error = None;
        self.notice = None;
        self.copied_notice = false;
        self.pending = Some(SyncPending {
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
            let Some(snap) = result.ok().and_then(parse_sync_snapshot) else {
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
            self.snapshot = Some(snap);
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

        let value = match result {
            Ok(val) => val,
            Err(code) => {
                self.request_error = Some(SyncRequestError::from_code(&code));
                self.copied_notice = false;
                self.notice = None;
                return SyncReceiveOutcome::Updated { toast: None };
            }
        };

        let Some(mut snap) = parse_sync_snapshot(value) else {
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
            return SyncReceiveOutcome::Updated { toast: None };
        }

        self.request_error = None;
        self.copied_notice = false;
        self.notice = None;

        let mut toast = None;
        match pending.action {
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
            SyncAction::Create => {
                if snap.state == SyncHealth::Ready && snap.has_key && snap.problem.is_none() {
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
            SyncAction::SyncNow => {
                if snap.state == SyncHealth::Ready && snap.problem.is_none() {
                    let kind = SyncNoticeKind::Synced {
                        pulled: snap.pulled.unwrap_or(0),
                        pushed: snap.pushed.unwrap_or(0),
                    };
                    self.notice = Some(kind);
                    toast = Some(kind);
                }
            }
            SyncAction::Status => {}
        }

        self.snapshot = Some(snap);
        SyncReceiveOutcome::Updated { toast }
    }
}

pub(super) fn notice_message(t: Theme, kind: SyncNoticeKind) -> String {
    match kind {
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
    pub(super) fn live_sync_context(&self) -> SyncContext {
        let cloud = if self.live_settings.loaded() {
            self.settings.use_kettu_cloud
        } else {
            self.live_account.snapshot.as_ref().is_some_and(|s| s.cloud)
        };
        let account = match self.live_account.account() {
            Some(Account::SignedIn(profile)) => AccountScope::from_email(&profile.email),
            _ => AccountScope::None,
        };
        SyncContext {
            remote: self.is_remote_workspace(),
            cloud,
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
        if !cloud {
            return t.tr("Off", "已关闭");
        }
        if !self.live_account_signed_in() {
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
        let action = match confirm {
            SyncConfirm::Create => SyncAction::Create,
            SyncConfirm::Copy => SyncAction::Copy,
            SyncConfirm::SyncNow => SyncAction::SyncNow,
        };
        let ctx = self.live_sync_context();
        if !self.services_ready() || !self.live_account.sync.can_dispatch(action, ctx) {
            return;
        }
        self.clean_restore_input(Some(window), cx);
        self.live_account.sync.copied_notice = false;
        self.live_account.sync.confirm = Some(confirm);
        cx.notify();
    }

    pub(super) fn dismiss_live_sync_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clean_restore_input(Some(window), cx);
        self.live_account.sync.confirm = None;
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
        let action = match confirm {
            SyncConfirm::Create => SyncAction::Create,
            SyncConfirm::Copy => SyncAction::Copy,
            SyncConfirm::SyncNow => SyncAction::SyncNow,
        };
        self.dispatch_sync_action(action, None, cx);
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
        let ph = self.theme.tr(
            "Paste your recovery code (masked)",
            "请手动粘贴恢复码（已遮罩）",
        );
        let ent = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(ph));
        let sub = cx.subscribe_in(
            &ent,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.live_account.sync.draft_error.is_some() {
                        this.live_account.sync.draft_error = None;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    this.submit_live_sync_restore(window, cx);
                }
                _ => {}
            },
        );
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
            cx.notify();
            return;
        }
        let Some(input) = self.live_account.sync.restore_input.clone() else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let raw = input.read(cx).value().to_string();
        // Immediately clear the masked input so recovery codes never linger in UI state.
        input.update(cx, |state, cx| state.clean(window, cx));
        match validate_recovery_code(&raw) {
            Ok(code) => {
                self.clean_restore_input(Some(window), cx);
                self.dispatch_sync_action(SyncAction::Restore, Some(&code), cx);
            }
            Err(err) => {
                self.live_account.sync.draft_error = Some(err);
                cx.notify();
            }
        }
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
        let Some(payload) = build_request_payload(action, revision, recovery_code) else {
            self.live_account.sync.request_error = Some(SyncRequestError::InvalidRequest);
            cx.notify();
            return;
        };
        let id = self.active;
        if let Some(token) = self.send_service("account", id, payload, cx) {
            let project = self.sessions[id].project.clone();
            self.live_account
                .sync
                .begin(id, project, token, action, ctx);
        } else {
            self.live_account.sync.request_error = Some(SyncRequestError::RequestFailed);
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
    fn recovery_code_validation_rejects_empty_and_control_characters() {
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
}
