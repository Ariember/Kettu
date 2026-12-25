//! Live session runtime & management controls for GPUI `--live` mode:
//! covers all 17 upstream `sessions.*` management RPCs, restart pre-flight
//! inspection, live control-state updates, and upstream-aligned banners/cards.
mod first_send;
mod lifecycle;
mod lifecycle_view;
mod view;

use std::collections::{BTreeMap, BTreeSet};

use gpui::{Context, Window};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Workbench, host::live};

pub(crate) use self::lifecycle::{
    ClosePrompt, DispatchPermissionMode, DispatchRemoteModal, DispatchRemoteOutcome,
    LifecycleState, PreparedPhase,
};
use self::lifecycle::{
    WireAttachEarlyReply, WireDispatchRemoteReply, WireInspectCloseReply,
    WireListDispatchTargetsReply, WirePrepareReply,
};

pub(crate) const IDLE_ARCHIVE_DAYS: [u16; 4] = [7, 14, 30, 90];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdleArchiveAsk {
    Always,
    IfAny,
    No,
}

/// Effective idle-archive threshold in days (`None` while disabled or waiting
/// for local confirmation on this computer), matching `src/shared/idle-archive.ts`.
pub(crate) fn effective_idle_archive_days(
    days: Option<u16>,
    confirmed: Option<u16>,
) -> Option<u16> {
    let d = days.filter(|v| IDLE_ARCHIVE_DAYS.contains(v))?;
    let c = confirmed.filter(|v| IDLE_ARCHIVE_DAYS.contains(v))?;
    (d >= c).then_some(d)
}

/// Whether the user must preview the affected session count before applying
/// `choice`, matching upstream `asksBeforeIdleArchive`:
/// - turning on from off/unconfirmed => `Always`
/// - shortening an active threshold => `IfAny` (save directly if count == 0)
/// - relaxing or keeping the active threshold => `No` (save directly)
pub(crate) fn asks_before_idle_archive(
    days: Option<u16>,
    confirmed: Option<u16>,
    choice: u16,
) -> IdleArchiveAsk {
    let Some(effective) = effective_idle_archive_days(days, confirmed) else {
        return IdleArchiveAsk::Always;
    };
    if choice < effective {
        IdleArchiveAsk::IfAny
    } else {
        IdleArchiveAsk::No
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IdleArchiveChoice {
    pub(crate) days: Option<u16>,
    pub(crate) confirmed: Option<u16>,
    pub(crate) counting_days: Option<u16>,
    pub(crate) error: Option<String>,
}

impl IdleArchiveChoice {
    pub(crate) fn waiting(&self) -> bool {
        self.days.is_some() && effective_idle_archive_days(self.days, self.confirmed).is_none()
    }

    pub(crate) fn sync_from_settings(&mut self, days: Option<u16>, confirmed: Option<u16>) {
        self.days = days.filter(|v| IDLE_ARCHIVE_DAYS.contains(v));
        self.confirmed = confirmed.filter(|v| IDLE_ARCHIVE_DAYS.contains(v));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RestartState {
    Waiting,
    Running,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum RestartWhen {
    #[serde(rename = "now")]
    Now,
    #[serde(rename = "afterTurn")]
    AfterTurn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProjectHooksDecision {
    Use,
    All,
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionProvider {
    pub(crate) provider_id: String,
    pub(crate) model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) protocol: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingProvider {
    pub(crate) provider: Option<SessionProvider>,
    #[serde(default)]
    pub(crate) same_protocol: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectConfigSkipped {
    #[serde(default)]
    pub(crate) settings: bool,
    #[serde(default)]
    pub(crate) mcp_count: u32,
    #[serde(default)]
    pub(crate) instructions: bool,
    #[serde(default)]
    pub(crate) files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HookItem {
    pub(crate) event: String,
    #[serde(default)]
    pub(crate) target: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingHooks {
    pub(crate) entry_id: String,
    #[serde(default)]
    pub(crate) hooks: Vec<HookItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DismissibleNotice {
    pub(crate) entry_id: String,
    pub(crate) title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReferenceItem {
    pub(crate) url: String,
    pub(crate) label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GeminiTrustPrompt {
    pub(crate) option_id: Option<String>,
    pub(crate) value: Option<Value>,
    pub(crate) mode_label: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionRowControls {
    pub(crate) handle: String,
    pub(crate) restart: Option<RestartState>,
    pub(crate) restart_hint: bool,
    pub(crate) mcp_changed: Vec<String>,
    pub(crate) project_config_skipped: Option<ProjectConfigSkipped>,
    pub(crate) config_banner_dismissed: bool,
    pub(crate) provider: Option<SessionProvider>,
    pub(crate) pending_provider: Option<PendingProvider>,
    pub(crate) continue_at: Option<i64>,
    pub(crate) pending_hooks: Vec<PendingHooks>,
    pub(crate) notices: Vec<DismissibleNotice>,
    pub(crate) references: Vec<ReferenceItem>,
    pub(crate) gemini_trust: Option<GeminiTrustPrompt>,
    pub(crate) stale: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RestartPrompt {
    pub(crate) session_id: usize,
    pub(crate) handle: String,
    pub(crate) turn: bool,
    pub(crate) waiting: u32,
    pub(crate) tasks: u32,
    pub(crate) unverified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdleArchivePrompt {
    pub(crate) days: u16,
    pub(crate) count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingOp {
    ReadControlState {
        id: usize,
        handle: String,
    },
    InspectRestart {
        id: usize,
        handle: String,
    },
    Restart {
        id: usize,
        handle: String,
        when: RestartWhen,
    },
    CancelRestart {
        id: usize,
        handle: String,
    },
    DismissRestartHint {
        id: usize,
        handle: String,
    },
    RefreshModels {
        id: usize,
    },
    ApplyMcp {
        id: usize,
        handle: String,
    },
    SetProvider {
        id: usize,
        handle: String,
    },
    AnswerProjectHooks {
        id: usize,
        handle: String,
        entry_id: String,
        decision: ProjectHooksDecision,
    },
    AllowProjectConfig {
        id: usize,
        handle: String,
    },
    TrustGeminiFolder {
        id: usize,
        handle: String,
        mode_label: Option<String>,
    },
    ArchiveCompletedSubsessions {
        id: usize,
    },
    DismissReference {
        id: usize,
        handle: String,
        url: String,
    },
    CancelContinue {
        id: usize,
        handle: String,
    },
    DismissNotice {
        id: usize,
        handle: String,
        entry_id: String,
    },
    ReportDrafts,
    CountInactive {
        days: u16,
        ask: IdleArchiveAsk,
    },
    RemoveEmpty,
    TakeReturned {
        id: Option<usize>,
    },
    Prepare {
        agent_id: String,
        project_path: Option<String>,
    },
    DiscardPrepared,
    AttachEarly {
        id: usize,
        explicit: bool,
    },
    #[allow(dead_code)]
    ListDispatchTargets {
        id: usize,
    },
    DispatchRemote {
        origin_id: usize,
        target_host_label: String,
    },
    #[allow(dead_code)]
    InspectClose {
        id: usize,
        handle: String,
    },
    CloseSession {
        id: usize,
    },
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) rows: BTreeMap<usize, SessionRowControls>,
    pending: BTreeMap<u32, PendingOp>,
    pub(super) busy_sessions: BTreeSet<usize>,
    pub(super) restart_prompt: Option<RestartPrompt>,
    pub(super) idle_archive_prompt: Option<IdleArchivePrompt>,
    pub(crate) idle_archive: IdleArchiveChoice,
    pub(super) lifecycle: LifecycleState,
}

impl State {
    pub(crate) fn disconnect(&mut self) {
        self.rows.clear();
        self.pending.clear();
        self.busy_sessions.clear();
        self.restart_prompt = None;
        self.idle_archive_prompt = None;
        self.idle_archive.counting_days = None;
        self.idle_archive.error = None;
        self.lifecycle.disconnect();
    }

    pub(crate) fn drop_session(&mut self, id: usize) {
        self.rows.remove(&id);
        self.busy_sessions.remove(&id);
        if self
            .restart_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.session_id == id)
        {
            self.restart_prompt = None;
        }
        self.lifecycle.drop_session(id);
    }

    pub(crate) fn row(&self, id: usize) -> Option<&SessionRowControls> {
        self.rows.get(&id)
    }

    pub(crate) fn is_busy(&self, id: usize) -> bool {
        self.busy_sessions.contains(&id)
    }

    pub(crate) fn is_new_session_visible(&self) -> bool {
        self.lifecycle.new_session_visible
    }

    pub(crate) fn dismiss_top_dialog(&mut self) -> bool {
        if self.lifecycle.dismiss_top_dialog() {
            return true;
        }
        if self.restart_prompt.take().is_some() {
            return true;
        }
        self.idle_archive_prompt.take().is_some()
    }

    fn entry_mut(&mut self, id: usize, handle: &str) -> &mut SessionRowControls {
        let row = self.rows.entry(id).or_default();
        if row.handle != handle {
            *row = SessionRowControls {
                handle: handle.to_owned(),
                ..Default::default()
            };
        }
        row
    }

    fn recompute_busy(&mut self) {
        self.busy_sessions.clear();
        for op in self.pending.values() {
            if let Some(id) = op.session_id() {
                self.busy_sessions.insert(id);
            }
        }
    }

    fn track(&mut self, token: u32, op: PendingOp) {
        if let Some(id) = op.session_id() {
            self.busy_sessions.insert(id);
        }
        self.pending.insert(token, op);
    }

    fn take(&mut self, token: u32) -> Option<PendingOp> {
        let op = self.pending.remove(&token)?;
        self.recompute_busy();
        Some(op)
    }
}

impl PendingOp {
    fn session_id(&self) -> Option<usize> {
        match self {
            Self::ReadControlState { id, .. }
            | Self::InspectRestart { id, .. }
            | Self::Restart { id, .. }
            | Self::CancelRestart { id, .. }
            | Self::DismissRestartHint { id, .. }
            | Self::RefreshModels { id, .. }
            | Self::ApplyMcp { id, .. }
            | Self::SetProvider { id, .. }
            | Self::AnswerProjectHooks { id, .. }
            | Self::AllowProjectConfig { id, .. }
            | Self::TrustGeminiFolder { id, .. }
            | Self::ArchiveCompletedSubsessions { id, .. }
            | Self::DismissReference { id, .. }
            | Self::CancelContinue { id, .. }
            | Self::DismissNotice { id, .. }
            | Self::InspectClose { id, .. }
            | Self::CloseSession { id, .. } => Some(*id),
            Self::DispatchRemote { origin_id, .. } => Some(*origin_id),
            Self::TakeReturned { id, .. } => *id,
            Self::ReportDrafts
            | Self::CountInactive { .. }
            | Self::RemoveEmpty
            | Self::Prepare { .. }
            | Self::DiscardPrepared
            | Self::AttachEarly { .. }
            | Self::ListDispatchTargets { .. } => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireReadControlState {
    action: String,
    state: WireControlSnapshot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireControlSnapshot {
    handle: String,
    #[serde(default)]
    restart: Option<RestartState>,
    #[serde(default)]
    restart_hint: bool,
    #[serde(default)]
    mcp_changed: Vec<String>,
    #[serde(default)]
    project_config_skipped: Option<ProjectConfigSkipped>,
    #[serde(default)]
    provider: Option<SessionProvider>,
    #[serde(default)]
    pending_provider: Option<PendingProvider>,
    #[serde(default)]
    continue_at: Option<i64>,
    #[serde(default)]
    pending_hooks: Vec<PendingHooks>,
    #[serde(default)]
    notices: Vec<DismissibleNotice>,
    #[serde(default)]
    references: Vec<ReferenceItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireInspectRestart {
    action: String,
    handle: String,
    #[serde(default)]
    turn: bool,
    #[serde(default)]
    waiting: u32,
    #[serde(default)]
    tasks: u32,
    #[serde(default)]
    unverified: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireArchiveCompletedReply {
    action: String,
    #[serde(default)]
    archived: Vec<Value>,
    #[serde(default)]
    skipped: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCountInactiveReply {
    action: String,
    days: u16,
    count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTakeReturnedReply {
    action: String,
    #[serde(default)]
    messages: Vec<WireTakenMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTakenMessage {
    handle: Option<String>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    has_attachments: bool,
    #[serde(default)]
    attachments: Vec<crate::composer::attachments::WireHostAttachment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSetProviderReply {
    action: String,
    applied: String,
    #[serde(default)]
    pending: bool,
    #[serde(default)]
    provider: Option<SessionProvider>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAllowConfigReply {
    action: String,
    #[serde(default)]
    reloaded: bool,
    #[serde(default)]
    pending: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTrustGeminiReply {
    action: String,
    #[serde(default)]
    reloaded: bool,
    #[serde(default)]
    pending: bool,
    #[serde(default)]
    mode_applied: bool,
}

fn apply_control_patch(row: &mut SessionRowControls, data: &Value) {
    let Some(obj) = data.as_object() else {
        return;
    };
    if let Some(val) = obj.get("restart") {
        row.restart = serde_json::from_value(val.clone()).ok().flatten();
    }
    if let Some(val) = obj.get("restartHint").and_then(Value::as_bool) {
        row.restart_hint = val;
    }
    if let Some(val) = obj.get("mcpChanged")
        && let Ok(list) = serde_json::from_value::<Vec<String>>(val.clone())
    {
        row.mcp_changed = list;
    }
    if let Some(val) = obj.get("projectConfigSkipped") {
        if val.is_null() {
            row.project_config_skipped = None;
            row.config_banner_dismissed = false;
        } else if let Ok(skipped) = serde_json::from_value::<ProjectConfigSkipped>(val.clone()) {
            row.project_config_skipped = Some(skipped);
            row.config_banner_dismissed = false;
        }
    }
    if let Some(val) = obj.get("provider") {
        row.provider = serde_json::from_value(val.clone()).ok().flatten();
    }
    if let Some(val) = obj.get("pendingProvider") {
        row.pending_provider = serde_json::from_value(val.clone()).ok().flatten();
    }
    if let Some(val) = obj.get("continueAt") {
        row.continue_at = val.as_i64().filter(|&v| v > 0);
    }
    if let Some(val) = obj.get("references")
        && let Ok(list) = serde_json::from_value::<Vec<ReferenceItem>>(val.clone())
    {
        row.references = list;
    }
    if obj.get("stale").and_then(Value::as_bool) == Some(true) {
        row.stale = true;
    }
}

fn apply_snapshot(row: &mut SessionRowControls, snap: WireControlSnapshot) {
    let keep_dismissed = row.config_banner_dismissed && snap.project_config_skipped.is_some();
    row.handle = snap.handle;
    row.restart = snap.restart;
    row.restart_hint = snap.restart_hint;
    row.mcp_changed = snap.mcp_changed;
    row.project_config_skipped = snap.project_config_skipped;
    row.config_banner_dismissed = keep_dismissed;
    row.provider = snap.provider;
    row.pending_provider = snap.pending_provider;
    row.continue_at = snap.continue_at;
    row.pending_hooks = snap.pending_hooks;
    row.notices = snap.notices;
    row.references = snap.references;
    row.stale = false;
}

impl Workbench {
    fn active_session_handle(&self, id: usize) -> Option<String> {
        let row = self.sessions.get(id)?;
        if !row.session_available() {
            return None;
        }
        row.live.live_handle().map(str::to_owned)
    }

    fn send_control(
        &mut self,
        id: usize,
        payload: Value,
        op: PendingOp,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.services_ready() {
            self.notice(
                self.theme
                    .tr("Connect to local services first.", "请先连接本机服务。"),
                cx,
            );
            return false;
        }
        let Some(token) = self.send_service("sessions", id, payload, cx) else {
            self.notice(
                self.theme
                    .tr("Could not send the session request.", "未能发送会话请求。"),
                cx,
            );
            return false;
        };
        self.session_controls.track(token, op);
        cx.notify();
        true
    }

    pub(crate) fn load_session_control_state(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "readControlState", "handle": handle }),
            PendingOp::ReadControlState { id, handle },
            cx,
        )
    }

    /// Upstream `askRestart`: inspects running work first; restarts immediately
    /// when idle, and opens a confirmation dialog only when work would stop.
    pub(crate) fn request_session_restart(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "inspectRestart", "handle": handle }),
            PendingOp::InspectRestart { id, handle },
            cx,
        )
    }

    pub(crate) fn confirm_session_restart(
        &mut self,
        id: usize,
        when: RestartWhen,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        if let Some(prompt) = self.session_controls.restart_prompt.take()
            && (prompt.session_id != id || prompt.handle != handle)
        {
            self.notice(live::label("conflict", self.theme), cx);
            cx.notify();
            return false;
        }
        let when_wire = match when {
            RestartWhen::Now => "now",
            RestartWhen::AfterTurn => "afterTurn",
        };
        self.send_control(
            id,
            json!({ "action": "restart", "handle": handle, "when": when_wire }),
            PendingOp::Restart { id, handle, when },
            cx,
        )
    }

    pub(crate) fn dismiss_restart_dialog(&mut self, cx: &mut Context<Self>) {
        self.session_controls.restart_prompt = None;
        cx.notify();
    }

    pub(crate) fn cancel_session_restart(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "cancelRestart", "handle": handle }),
            PendingOp::CancelRestart { id, handle },
            cx,
        )
    }

    pub(crate) fn dismiss_session_restart_hint(
        &mut self,
        id: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "dismissRestartHint", "handle": handle }),
            PendingOp::DismissRestartHint { id, handle },
            cx,
        )
    }

    /// Dismisses the topmost open session-controls modal dialog (for Escape key
    /// handling or backdrop clicks). Returns `true` when a dialog consumed the event.
    pub(crate) fn dismiss_session_controls_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.session_controls.dismiss_top_dialog() {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn refresh_session_models(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "refreshModels", "handle": handle }),
            PendingOp::RefreshModels { id },
            cx,
        )
    }

    pub(crate) fn apply_session_mcp(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "applyMcp", "handle": handle }),
            PendingOp::ApplyMcp { id, handle },
            cx,
        )
    }

    pub(crate) fn set_session_provider(
        &mut self,
        id: usize,
        provider: Option<SessionProvider>,
        same_protocol: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({
                "action": "setProvider",
                "handle": handle,
                "provider": provider,
                "sameProtocol": same_protocol,
            }),
            PendingOp::SetProvider { id, handle },
            cx,
        )
    }

    pub(crate) fn answer_project_hooks(
        &mut self,
        id: usize,
        entry_id: String,
        decision: ProjectHooksDecision,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        let decision_wire = match decision {
            ProjectHooksDecision::Use => "use",
            ProjectHooksDecision::All => "all",
            ProjectHooksDecision::Skip => "skip",
        };
        self.send_control(
            id,
            json!({
                "action": "answerProjectHooks",
                "handle": handle,
                "entryId": entry_id,
                "decision": decision_wire,
            }),
            PendingOp::AnswerProjectHooks {
                id,
                handle,
                entry_id,
                decision,
            },
            cx,
        )
    }

    pub(crate) fn allow_project_config(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "allowProjectConfig", "handle": handle }),
            PendingOp::AllowProjectConfig { id, handle },
            cx,
        )
    }

    pub(crate) fn dismiss_project_config_banner(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.session_controls.rows.get_mut(&id) {
            row.config_banner_dismissed = true;
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub(crate) fn prompt_gemini_folder_trust(
        &mut self,
        id: usize,
        option_id: Option<String>,
        value: Option<Value>,
        mode_label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = self.active_session_handle(id) else {
            return;
        };
        let row = self.session_controls.entry_mut(id, &handle);
        row.gemini_trust = Some(GeminiTrustPrompt {
            option_id,
            value,
            mode_label,
        });
        cx.notify();
    }

    pub(crate) fn dismiss_gemini_folder_trust(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.session_controls.rows.get_mut(&id) {
            row.gemini_trust = None;
            cx.notify();
        }
    }

    pub(crate) fn trust_gemini_folder(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        let prompt = self
            .session_controls
            .rows
            .get(&id)
            .and_then(|row| row.gemini_trust.clone());
        let mut payload = json!({ "action": "trustGeminiFolder", "handle": handle });
        let mut mode_label = None;
        if let Some(prompt) = prompt {
            mode_label = prompt.mode_label;
            if let (Some(option_id), Some(value)) = (prompt.option_id, prompt.value) {
                let obj = payload.as_object_mut().unwrap();
                obj.insert("optionId".into(), json!(option_id));
                obj.insert("value".into(), value);
            }
        }
        self.send_control(
            id,
            payload,
            PendingOp::TrustGeminiFolder {
                id,
                handle,
                mode_label,
            },
            cx,
        )
    }

    pub(crate) fn archive_completed_subsessions(
        &mut self,
        id: usize,
        include_failed: bool,
        exclude_handles: Vec<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        let mut payload = json!({
            "action": "archiveCompletedSubsessions",
            "handle": handle,
            "includeFailed": include_failed,
        });
        if !exclude_handles.is_empty() {
            payload
                .as_object_mut()
                .unwrap()
                .insert("excludeHandles".into(), json!(exclude_handles));
        }
        self.send_control(
            id,
            payload,
            PendingOp::ArchiveCompletedSubsessions { id },
            cx,
        )
    }

    pub(crate) fn dismiss_session_reference(
        &mut self,
        id: usize,
        url: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "dismissReference", "handle": handle, "url": url }),
            PendingOp::DismissReference { id, handle, url },
            cx,
        )
    }

    pub(crate) fn cancel_session_continue(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "cancelContinue", "handle": handle }),
            PendingOp::CancelContinue { id, handle },
            cx,
        )
    }

    pub(crate) fn dismiss_session_notice(
        &mut self,
        id: usize,
        entry_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(handle) = self.active_session_handle(id) else {
            return false;
        };
        self.send_control(
            id,
            json!({ "action": "dismissNotice", "handle": handle, "entryId": entry_id }),
            PendingOp::DismissNotice {
                id,
                handle,
                entry_id,
            },
            cx,
        )
    }

    #[allow(dead_code)]
    pub(crate) fn report_session_drafts(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.services_ready() {
            return false;
        }
        let handles = self.active_draft_handles();
        let Some(token) = self.send_service(
            "sessions",
            0,
            json!({ "action": "reportDrafts", "handles": handles }),
            cx,
        ) else {
            return false;
        };
        self.session_controls.track(token, PendingOp::ReportDrafts);
        true
    }

    /// Syncs the host's `general.archiveInactiveDays` and
    /// `general.archiveInactiveConfirmedDays` into local UI state.
    pub(crate) fn sync_idle_archive_from_settings(
        &mut self,
        days: Option<u16>,
        confirmed: Option<u16>,
    ) {
        self.session_controls
            .idle_archive
            .sync_from_settings(days, confirmed);
    }

    /// Opens Settings > Conversation so the user can configure or review
    /// automatic inactive-session archiving without a hardcoded threshold.
    #[allow(dead_code)]
    pub(crate) fn open_idle_archive_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings
            .open_section(crate::settings::SectionId::Conversation);
        self.navigate(crate::Page::Settings, window, cx);
    }

    /// Applies an idle-archive choice following upstream `IdleArchive` semantics:
    /// - Off (`None`) or `IdleArchiveAsk::No`: saves directly without extra confirmation.
    /// - `IdleArchiveAsk::IfAny`: counts inactive sessions first; saves directly if count == 0.
    /// - `IdleArchiveAsk::Always`: counts inactive sessions first and opens the preview dialog.
    pub(crate) fn choose_idle_archive_days(
        &mut self,
        choice: Option<u16>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.session_controls.idle_archive.error = None;
        self.session_controls.idle_archive_prompt = None;

        let Some(days) = choice else {
            return self.save_idle_archive_setting(None, cx);
        };
        if !IDLE_ARCHIVE_DAYS.contains(&days) {
            return false;
        }
        let ask = asks_before_idle_archive(
            self.session_controls.idle_archive.days,
            self.session_controls.idle_archive.confirmed,
            days,
        );
        if ask == IdleArchiveAsk::No {
            return self.save_idle_archive_setting(Some(days), cx);
        }
        self.session_controls.idle_archive.counting_days = Some(days);
        let sent = self.send_control(
            0,
            json!({ "action": "countInactive", "days": days }),
            PendingOp::CountInactive { days, ask },
            cx,
        );
        if !sent {
            self.session_controls.idle_archive.counting_days = None;
        }
        sent
    }

    fn save_idle_archive_setting(&mut self, days: Option<u16>, cx: &mut Context<Self>) -> bool {
        let patch = json!({
            "action": "patch",
            "patch": {
                "general": {
                    "archiveInactiveDays": days,
                    "archiveInactiveConfirmedDays": days,
                }
            }
        });
        let sent = self
            .send_service("settings", self.active, patch, cx)
            .is_some();
        if sent {
            self.sync_idle_archive_from_settings(days, days);
            self.session_controls.idle_archive.error = None;
        } else {
            let msg = self
                .theme
                .tr(
                    "Could not save idle archive setting.",
                    "未能保存自动归档设置。",
                )
                .to_owned();
            self.session_controls.idle_archive.error = Some(msg.clone());
            self.notice(msg, cx);
        }
        cx.notify();
        sent
    }

    pub(crate) fn dismiss_idle_archive_dialog(&mut self, cx: &mut Context<Self>) {
        self.session_controls.idle_archive_prompt = None;
        cx.notify();
    }

    pub(crate) fn confirm_idle_archive_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(prompt) = self.session_controls.idle_archive_prompt.take() else {
            return false;
        };
        self.save_idle_archive_setting(Some(prompt.days), cx)
    }

    pub(crate) fn remove_empty_sessions(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.services_ready() {
            return false;
        }
        let keep_handles = self.active_draft_handles();
        let Some(token) = self.send_service(
            "sessions",
            0,
            json!({ "action": "removeEmpty", "keepHandles": keep_handles }),
            cx,
        ) else {
            return false;
        };
        self.session_controls.track(token, PendingOp::RemoveEmpty);
        true
    }

    /// Consumes returned messages from the host (`sessions.takeReturned`) and
    /// merges them into the target session (`Some(id)`) or New-session draft (`None`),
    /// coexisting cleanly with the non-destructive `previewReturned`/`dismissReturned` tray.
    pub(crate) fn take_returned_messages(
        &mut self,
        id: Option<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        let (target_row, payload) = match id {
            None => (0, json!({ "action": "takeReturned", "scope": "draft" })),
            Some(row_id) => {
                let Some(handle) = self.active_session_handle(row_id) else {
                    return false;
                };
                (
                    row_id,
                    json!({ "action": "takeReturned", "scope": "session", "handle": handle }),
                )
            }
        };
        self.send_control(target_row, payload, PendingOp::TakeReturned { id }, cx)
    }

    /// Receives `Service::Sessions` control replies and live `controlPatch`
    /// events. Returns `true` if the frame was consumed by `session_controls`.
    pub(crate) fn receive_session_controls(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            if id == 0
                && let Ok(data) = result
            {
                if data["event"] == "removed"
                    && let Some(key) = data["key"].as_str()
                    && let Some(row_id) = self.session_index_by_key(key)
                {
                    self.session_controls.drop_session(row_id);
                    // Return false so `receive_sessions` also marks the row missing.
                    return false;
                }
                if data["event"] == "preparedChanged" {
                    self.handle_prepared_changed_event(data);
                    cx.notify();
                    return true;
                }
                if data["event"] == "controlPatch"
                    && let Some(handle) = data["handle"].as_str()
                    && let Some(row_id) = self.session_index_by_handle(handle)
                {
                    let row = self.session_controls.entry_mut(row_id, handle);
                    apply_control_patch(row, data);
                    let need_refresh = row.stale && row_id == self.active;
                    if need_refresh {
                        self.load_session_control_state(row_id, cx);
                    }
                    cx.notify();
                    return true;
                }
            }
            return false;
        }

        let Some(op) = self.session_controls.take(token) else {
            return false;
        };
        let t = self.theme;
        match result {
            Err(code) => {
                let msg = match op {
                    PendingOp::ReportDrafts
                    | PendingOp::RemoveEmpty
                    | PendingOp::ReadControlState { .. }
                    | PendingOp::DiscardPrepared => None,
                    PendingOp::Prepare {
                        agent_id,
                        project_path,
                    } => {
                        self.session_controls.lifecycle.prepared = PreparedPhase::Failed {
                            agent_id,
                            project_path,
                            error: code.clone(),
                        };
                        None
                    }
                    PendingOp::AttachEarly { explicit, .. } => {
                        if explicit {
                            Some(live::label(code, t))
                        } else {
                            None
                        }
                    }
                    PendingOp::ListDispatchTargets { .. } => {
                        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut()
                        {
                            modal.loading_targets = false;
                        }
                        None
                    }
                    PendingOp::DispatchRemote { .. } => {
                        let text = live::label(code, t);
                        if let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut()
                        {
                            modal.submitting = false;
                            modal.error = Some(text.to_owned());
                            None
                        } else {
                            Some(text)
                        }
                    }
                    PendingOp::TrustGeminiFolder { id, .. } => {
                        if let Some(row) = self.session_controls.rows.get_mut(&id) {
                            row.gemini_trust = None;
                        }
                        Some(live::label(code, t))
                    }
                    PendingOp::CountInactive { .. } => {
                        self.session_controls.idle_archive.counting_days = None;
                        let msg = live::label(code, t);
                        self.session_controls.idle_archive.error = Some(msg.to_owned());
                        Some(msg)
                    }
                    _ => Some(live::label(code, t)),
                };
                if let Some(text) = msg {
                    self.notice(text, cx);
                }
                cx.notify();
                true
            }
            Ok(value) => {
                self.handle_control_success(op, value, window, cx);
                cx.notify();
                true
            }
        }
    }

    fn handle_control_success(
        &mut self,
        op: PendingOp,
        value: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        match op {
            PendingOp::ReadControlState { id, handle } => {
                if let Ok(reply) = serde_json::from_value::<WireReadControlState>(value.clone())
                    && reply.action == "readControlState"
                    && reply.state.handle == handle
                {
                    let row = self.session_controls.entry_mut(id, &handle);
                    apply_snapshot(row, reply.state);
                }
            }
            PendingOp::InspectRestart { id, handle } => {
                let Ok(reply) = serde_json::from_value::<WireInspectRestart>(value.clone()) else {
                    self.notice(live::label("request_failed", t), cx);
                    return;
                };
                if reply.action != "inspectRestart" || reply.handle != handle {
                    return;
                }
                if !reply.turn && !reply.unverified && reply.tasks == 0 {
                    // Upstream behavior: restart immediately when nothing is running.
                    self.confirm_session_restart(id, RestartWhen::Now, cx);
                } else {
                    self.session_controls.restart_prompt = Some(RestartPrompt {
                        session_id: id,
                        handle,
                        turn: reply.turn,
                        waiting: reply.waiting,
                        tasks: reply.tasks,
                        unverified: reply.unverified,
                    });
                }
            }
            PendingOp::Restart { id, handle, when } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.restart = Some(match when {
                    RestartWhen::Now => RestartState::Running,
                    RestartWhen::AfterTurn => RestartState::Waiting,
                });
                row.restart_hint = false;
                self.notice(
                    match when {
                        RestartWhen::Now => t.tr("Restarting session…", "正在重启会话…"),
                        RestartWhen::AfterTurn => t.tr(
                            "Session will restart when the current turn ends.",
                            "当前回合结束后将自动重启会话。",
                        ),
                    },
                    cx,
                );
            }
            PendingOp::CancelRestart { id, handle } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.restart = None;
                self.notice(t.tr("Restart cancelled.", "已取消重启。"), cx);
            }
            PendingOp::DismissRestartHint { id, handle } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.restart_hint = false;
            }
            PendingOp::RefreshModels { .. } => {
                self.notice(t.tr("Models refreshed.", "已刷新模型列表。"), cx);
            }
            PendingOp::ApplyMcp { id, handle } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.mcp_changed.clear();
                self.notice(
                    t.tr(
                        "MCP changes will take effect on the next turn.",
                        "MCP 更改将在下一回合生效。",
                    ),
                    cx,
                );
            }
            PendingOp::SetProvider { id, handle } => {
                if let Ok(reply) = serde_json::from_value::<WireSetProviderReply>(value.clone())
                    && reply.action == "setProvider"
                {
                    let row = self.session_controls.entry_mut(id, &handle);
                    if reply.pending {
                        row.pending_provider = Some(PendingProvider {
                            provider: reply.provider,
                            same_protocol: reply.applied == "in-place",
                        });
                        self.notice(
                            t.tr(
                                "Provider switch queued for after the current turn.",
                                "已预约在当前回合结束后切换服务商。",
                            ),
                            cx,
                        );
                    } else {
                        row.provider = reply.provider;
                        row.pending_provider = None;
                        self.notice(t.tr("Session provider updated.", "已更新会话服务商。"), cx);
                    }
                }
            }
            PendingOp::AnswerProjectHooks {
                id,
                handle,
                entry_id,
                decision,
            } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.pending_hooks.retain(|item| item.entry_id != entry_id);
                let msg = match decision {
                    ProjectHooksDecision::Use => t.tr(
                        "Allowed project hooks for this session.",
                        "已允许本次会话运行项目钩子。",
                    ),
                    ProjectHooksDecision::All => t.tr(
                        "Always allowed project hooks in this folder.",
                        "已始终允许此目录的项目钩子。",
                    ),
                    ProjectHooksDecision::Skip => {
                        t.tr("Skipped project hooks.", "已跳过项目钩子。")
                    }
                };
                self.notice(msg, cx);
            }
            PendingOp::AllowProjectConfig { id, handle } => {
                if let Ok(reply) = serde_json::from_value::<WireAllowConfigReply>(value.clone())
                    && reply.action == "allowProjectConfig"
                {
                    let row = self.session_controls.entry_mut(id, &handle);
                    row.project_config_skipped = None;
                    row.config_banner_dismissed = false;
                    let msg = if reply.pending {
                        t.tr(
                            "Project config allowed. It will reload when the turn ends.",
                            "已允许项目配置，将在当前回合结束后重新加载。",
                        )
                    } else if reply.reloaded {
                        t.tr(
                            "Project config allowed and reloaded.",
                            "已允许并重新加载项目配置。",
                        )
                    } else {
                        t.tr("Project config allowed.", "已允许项目配置。")
                    };
                    self.notice(msg, cx);
                }
            }
            PendingOp::TrustGeminiFolder {
                id,
                handle,
                mode_label,
            } => {
                if let Ok(reply) = serde_json::from_value::<WireTrustGeminiReply>(value.clone())
                    && reply.action == "trustGeminiFolder"
                {
                    let row = self.session_controls.entry_mut(id, &handle);
                    row.gemini_trust = None;
                    let msg = if reply.pending {
                        t.tr(
                            "Folder trusted for Gemini CLI. Changes apply when the turn ends.",
                            "已信任 Gemini CLI 目录，将在当前回合结束后生效。",
                        )
                        .to_owned()
                    } else if reply.mode_applied {
                        if let Some(mode) = mode_label {
                            if t.zh {
                                format!("已信任目录并切换至 {mode}。")
                            } else {
                                format!("Folder trusted and switched to {mode}.")
                            }
                        } else {
                            t.tr("Folder trusted and mode updated.", "已信任目录并更新模式。")
                                .to_owned()
                        }
                    } else if reply.reloaded {
                        t.tr(
                            "Folder trusted and reloaded for Gemini CLI.",
                            "已信任并重新加载 Gemini CLI 目录。",
                        )
                        .to_owned()
                    } else {
                        t.tr("Folder trusted for Gemini CLI.", "已信任 Gemini CLI 目录。")
                            .to_owned()
                    };
                    self.notice(msg, cx);
                }
            }
            PendingOp::ArchiveCompletedSubsessions { .. } => {
                if let Ok(reply) =
                    serde_json::from_value::<WireArchiveCompletedReply>(value.clone())
                    && reply.action == "archiveCompletedSubsessions"
                {
                    let archived = reply.archived.len();
                    let skipped = reply.skipped.len();
                    let msg = if archived == 0 && skipped == 0 {
                        t.tr(
                            "No completed sub-sessions to archive.",
                            "没有可归档的已完成子会话。",
                        )
                        .to_owned()
                    } else if t.zh {
                        if skipped > 0 {
                            format!("已归档 {archived} 个已完成子会话（跳过 {skipped} 个）。")
                        } else {
                            format!("已归档 {archived} 个已完成子会话。")
                        }
                    } else if skipped > 0 {
                        format!("Archived {archived} completed sub-session(s) ({skipped} skipped).")
                    } else {
                        format!("Archived {archived} completed sub-session(s).")
                    };
                    self.notice(msg, cx);
                }
            }
            PendingOp::DismissReference { id, handle, url } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.references.retain(|item| item.url != url);
            }
            PendingOp::CancelContinue { id, handle } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.continue_at = None;
                self.notice(
                    t.tr(
                        "Cancelled scheduled continuation.",
                        "已取消计划中的自动继续。",
                    ),
                    cx,
                );
            }
            PendingOp::DismissNotice {
                id,
                handle,
                entry_id,
            } => {
                let row = self.session_controls.entry_mut(id, &handle);
                row.notices.retain(|item| item.entry_id != entry_id);
            }
            PendingOp::CountInactive { days, ask } => {
                self.session_controls.idle_archive.counting_days = None;
                if let Ok(reply) = serde_json::from_value::<WireCountInactiveReply>(value.clone())
                    && reply.action == "countInactive"
                    && reply.days == days
                {
                    if reply.count == 0 && ask == IdleArchiveAsk::IfAny {
                        self.save_idle_archive_setting(Some(days), cx);
                    } else {
                        self.session_controls.idle_archive_prompt = Some(IdleArchivePrompt {
                            days: reply.days,
                            count: reply.count,
                        });
                    }
                }
            }
            PendingOp::TakeReturned { id } => {
                if let Ok(reply) = serde_json::from_value::<WireTakeReturnedReply>(value.clone())
                    && reply.action == "takeReturned"
                {
                    let mut restored = 0usize;
                    let mut restored_attachments = 0usize;
                    let mut skipped_attachments = false;
                    for item in reply.messages {
                        let target = match item.handle.as_deref() {
                            Some(handle) => self.session_index_by_handle(handle).or(id),
                            None => None,
                        };
                        let resolved_idx = match target {
                            Some(index) if index < self.sessions.len() => Some(index),
                            None => self
                                .sessions
                                .iter()
                                .position(|row| row.session_available() && row.is_draft())
                                .or((self.active < self.sessions.len()).then_some(self.active)),
                            Some(_) => None,
                        };
                        let text_ok =
                            self.apply_taken_returned_text(target, &item.text, window, cx);
                        let att_count = if !item.attachments.is_empty()
                            && let Some(idx) = resolved_idx
                        {
                            self.restore_host_attachments(idx, item.attachments, cx)
                        } else {
                            0
                        };
                        if item.has_attachments && att_count == 0 {
                            skipped_attachments = true;
                        }
                        if text_ok || att_count > 0 {
                            restored += 1;
                            restored_attachments += att_count;
                        }
                    }
                    if restored > 0 {
                        let msg = if restored_attachments > 0 && !skipped_attachments {
                            t.tr(
                                "Restored returned message and attachments into your draft.",
                                "已将退回消息和附件恢复到草稿。",
                            )
                        } else if skipped_attachments {
                            t.tr(
                                "Restored returned text into your draft (some attachments could not be restored).",
                                "已将退回文本恢复到草稿（部分附件未能恢复）。",
                            )
                        } else {
                            t.tr(
                                "Restored returned message into your draft.",
                                "已将退回消息恢复到草稿。",
                            )
                        };
                        self.notice(msg, cx);
                        if self.active < self.sessions.len() {
                            self.ensure_returned_preview(self.active, true, cx);
                        }
                    }
                }
            }
            PendingOp::ReportDrafts | PendingOp::RemoveEmpty | PendingOp::DiscardPrepared => {}
            PendingOp::Prepare {
                agent_id,
                project_path,
            } => {
                if let Ok(reply) = serde_json::from_value::<WirePrepareReply>(value.clone())
                    && reply.action == "prepare"
                {
                    if let Some(prep) = reply.prepared {
                        self.session_controls.lifecycle.prepared = PreparedPhase::Ready(prep);
                    } else if reply.adopted
                        || self
                            .session_controls
                            .lifecycle
                            .prepared
                            .matches_target(&agent_id, project_path.as_deref())
                    {
                        self.session_controls.lifecycle.prepared = PreparedPhase::Idle;
                    }
                }
            }
            PendingOp::AttachEarly { id, explicit } => {
                if let Ok(reply) = serde_json::from_value::<WireAttachEarlyReply>(value.clone())
                    && reply.action == "attachEarly"
                {
                    let row = self
                        .session_controls
                        .lifecycle
                        .streaming_drafts
                        .entry(id)
                        .or_default();
                    if reply.attached {
                        row.attached_once = true;
                        if explicit {
                            self.notice(
                                t.tr(
                                    "Session agent warmed up and ready.",
                                    "会话智能体已提前唤醒就绪。",
                                ),
                                cx,
                            );
                        }
                    } else if reply.throttled && explicit {
                        self.notice(
                            t.tr(
                                "Session agent was just warmed up.",
                                "会话智能体刚刚已唤醒。",
                            ),
                            cx,
                        );
                    }
                }
            }
            PendingOp::ListDispatchTargets { id } => {
                if let Ok(reply) =
                    serde_json::from_value::<WireListDispatchTargetsReply>(value.clone())
                    && reply.action == "listDispatchTargets"
                    && let Some(modal) = self.session_controls.lifecycle.dispatch_modal.as_mut()
                    && modal.origin_id == id
                {
                    modal.loading_targets = false;
                    if !reply.projects.is_empty() {
                        modal.local_projects = reply.projects;
                        if modal
                            .target_project_path
                            .as_deref()
                            .is_some_and(|p| !modal.local_projects.iter().any(|x| x.path == p))
                        {
                            modal.target_project_path =
                                modal.local_projects.first().map(|x| x.path.clone());
                        }
                    }
                    if !reply.agents.is_empty() {
                        modal.local_agents = reply.agents;
                        if modal
                            .target_agent_id
                            .as_deref()
                            .is_none_or(|a| !modal.local_agents.iter().any(|x| x.id == a))
                        {
                            modal.target_agent_id = modal
                                .local_agents
                                .iter()
                                .find(|a| !a.needs_sign_in())
                                .or_else(|| modal.local_agents.first())
                                .map(|a| a.id.clone());
                        }
                    }
                }
            }
            PendingOp::DispatchRemote {
                origin_id,
                target_host_label,
            } => {
                if let Ok(reply) = serde_json::from_value::<WireDispatchRemoteReply>(value.clone())
                    && reply.action == "dispatchRemote"
                    && !reply.delegation_id.is_empty()
                {
                    let target_row_id = if reply.target_host_id.is_none()
                        && let Some(summary) = reply.session
                    {
                        self.register_dispatched_session(summary).ok()
                    } else {
                        None
                    };
                    self.session_controls.lifecycle.dispatch_modal = None;
                    self.session_controls.lifecycle.dispatch_outcome =
                        Some(DispatchRemoteOutcome {
                            origin_id,
                            target_host_label: target_host_label.clone(),
                            target_title: reply.target_title,
                            target_row_id,
                        });
                    let msg = if t.zh {
                        format!("已将任务外派至 {target_host_label}。")
                    } else {
                        format!("Task dispatched to {target_host_label}.")
                    };
                    self.notice(msg, cx);
                }
            }
            PendingOp::InspectClose { id, handle } => {
                if let Ok(reply) = serde_json::from_value::<WireInspectCloseReply>(value.clone())
                    && reply.action == "inspectClose"
                {
                    if reply.turn || reply.tasks > 0 || reply.unverified {
                        self.session_controls.lifecycle.close_prompt = Some(ClosePrompt {
                            session_id: id,
                            handle: reply.handle,
                            turn: reply.turn,
                            waiting: reply.waiting,
                            tasks: reply.tasks,
                            unverified: reply.unverified,
                        });
                    } else {
                        self.send_control(
                            id,
                            json!({ "action": "closeSession", "handle": handle }),
                            PendingOp::CloseSession { id },
                            cx,
                        );
                    }
                }
            }
            PendingOp::CloseSession { id } => {
                self.session_controls.lifecycle.close_prompt = None;
                if let Some(row) = self
                    .session_controls
                    .lifecycle
                    .streaming_drafts
                    .get_mut(&id)
                {
                    row.attached_once = false;
                    row.last_attach_at = None;
                }
                self.notice(
                    t.tr(
                        "Closed session agent process. Conversation history is kept.",
                        "已释放会话智能体进程，对话记录已保留。",
                    ),
                    cx,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_state_snapshot_and_patch_preserve_and_reset_flags() {
        let mut state = State::default();
        let snap: WireReadControlState = serde_json::from_value(json!({
            "action": "readControlState",
            "state": {
                "handle": "h1",
                "restart": "waiting",
                "restartHint": true,
                "mcpChanged": ["github"],
                "projectConfigSkipped": {
                    "settings": true,
                    "mcpCount": 2,
                    "instructions": false,
                    "files": [".mcp.json"]
                },
                "provider": { "providerId": "openrouter", "model": "gpt-5", "protocol": "responses" },
                "pendingProvider": null,
                "continueAt": 1800000000000_i64,
                "pendingHooks": [{ "entryId": "hk1", "hooks": [{ "event": "PreToolUse", "target": "Bash" }] }],
                "notices": [{ "entryId": "n1", "title": "Limit reached" }],
                "references": [{ "url": "https://github.com/a/b/pull/1", "label": "a/b#1" }]
            }
        }))
        .unwrap();

        let row = state.entry_mut(2, "h1");
        apply_snapshot(row, snap.state);
        assert_eq!(row.restart, Some(RestartState::Waiting));
        assert!(row.restart_hint);
        assert_eq!(row.mcp_changed, vec!["github"]);
        assert_eq!(row.continue_at, Some(1_800_000_000_000));
        assert_eq!(row.pending_hooks.len(), 1);
        assert_eq!(row.notices.len(), 1);
        assert_eq!(row.references.len(), 1);

        // Per-session dismiss survives unchanged snapshot reload, but clears when skipped config clears.
        row.config_banner_dismissed = true;
        apply_control_patch(
            row,
            &json!({
                "event": "controlPatch",
                "handle": "h1",
                "restart": "running",
                "restartHint": false,
                "mcpChanged": [],
                "projectConfigSkipped": null,
                "stale": true
            }),
        );
        assert_eq!(row.restart, Some(RestartState::Running));
        assert!(!row.restart_hint);
        assert!(row.mcp_changed.is_empty());
        assert!(row.project_config_skipped.is_none());
        assert!(!row.config_banner_dismissed);
        assert!(row.stale);
    }

    #[test]
    fn disconnect_clears_rows_pending_and_prompts() {
        let mut state = State::default();
        state.track(11, PendingOp::RefreshModels { id: 3 });
        state.restart_prompt = Some(RestartPrompt {
            session_id: 3,
            handle: "h3".into(),
            turn: true,
            waiting: 0,
            tasks: 1,
            unverified: false,
        });
        state.idle_archive_prompt = Some(IdleArchivePrompt { days: 30, count: 5 });
        assert!(state.is_busy(3));

        state.disconnect();
        assert!(!state.is_busy(3));
        assert!(state.row(3).is_none());
        assert!(state.restart_prompt.is_none());
        assert!(state.idle_archive_prompt.is_none());
    }

    #[test]
    fn drop_session_clears_only_matching_restart_prompt() {
        let mut state = State::default();
        state.entry_mut(1, "h1").restart_hint = true;
        state.entry_mut(2, "h2").restart_hint = true;
        state.restart_prompt = Some(RestartPrompt {
            session_id: 1,
            handle: "h1".into(),
            turn: false,
            waiting: 0,
            tasks: 1,
            unverified: false,
        });
        state.drop_session(1);
        assert!(state.row(1).is_none());
        assert!(state.restart_prompt.is_none());
        assert!(state.row(2).is_some_and(|r| r.restart_hint));
    }

    #[test]
    fn idle_archive_days_whitelist_and_confirmation_rules_match_upstream() {
        assert_eq!(IDLE_ARCHIVE_DAYS, [7, 14, 30, 90]);

        // Disabled or unconfirmed => effective is None, enabling always asks.
        assert_eq!(effective_idle_archive_days(None, None), None);
        assert_eq!(effective_idle_archive_days(Some(30), None), None);
        assert_eq!(effective_idle_archive_days(Some(14), Some(30)), None);
        assert_eq!(effective_idle_archive_days(Some(30), Some(30)), Some(30));
        assert_eq!(effective_idle_archive_days(Some(90), Some(30)), Some(90));
        assert_eq!(effective_idle_archive_days(Some(5), Some(5)), None);

        assert_eq!(
            asks_before_idle_archive(None, None, 30),
            IdleArchiveAsk::Always
        );
        assert_eq!(
            asks_before_idle_archive(Some(14), Some(30), 14),
            IdleArchiveAsk::Always
        );
        // Shortening an active threshold asks only if count > 0.
        assert_eq!(
            asks_before_idle_archive(Some(30), Some(30), 14),
            IdleArchiveAsk::IfAny
        );
        // Keeping or relaxing an active threshold never asks.
        assert_eq!(
            asks_before_idle_archive(Some(30), Some(30), 30),
            IdleArchiveAsk::No
        );
        assert_eq!(
            asks_before_idle_archive(Some(30), Some(30), 90),
            IdleArchiveAsk::No
        );

        let mut choice = IdleArchiveChoice::default();
        assert!(!choice.waiting());
        choice.sync_from_settings(Some(14), None);
        assert!(choice.waiting());
        choice.sync_from_settings(Some(14), Some(30));
        assert!(choice.waiting());
        choice.sync_from_settings(Some(30), Some(14));
        assert!(!choice.waiting());
        choice.sync_from_settings(Some(5), Some(5));
        assert_eq!(choice.days, None);
        assert!(!choice.waiting());
    }

    #[test]
    fn lifecycle_prepared_and_attach_cooldown_behave_per_upstream() {
        use self::lifecycle::{PreparedOption, PreparedSession};
        use std::time::{Duration, Instant};

        let mut state = State::default();
        let prep = PreparedSession {
            prepared_handle: "prep-h1".into(),
            agent_id: "codex".into(),
            project_path: Some("/repo".into()),
            command_count: 2,
            options: vec![PreparedOption {
                name: "Model".into(),
                category: Some("model".into()),
                value: json!("gpt-5"),
            }],
            notices: vec![],
        };
        state.lifecycle.prepared = PreparedPhase::Ready(prep);
        assert!(
            state
                .lifecycle
                .prepared
                .matches_target("codex", Some("/repo"))
        );
        assert!(
            !state
                .lifecycle
                .prepared
                .matches_target("claude-code", Some("/repo"))
        );

        let t0 = Instant::now();
        assert!(state.lifecycle.can_attach_early(2, false, t0));
        state.lifecycle.record_attach_attempt(2, t0);
        assert!(
            !state
                .lifecycle
                .can_attach_early(2, false, t0 + Duration::from_secs(10))
        );
        assert!(
            state
                .lifecycle
                .can_attach_early(2, true, t0 + Duration::from_secs(10))
        );
        assert!(
            state
                .lifecycle
                .can_attach_early(2, false, t0 + Duration::from_secs(61))
        );

        state.lifecycle.close_prompt = Some(ClosePrompt {
            session_id: 2,
            handle: "h2".into(),
            turn: true,
            waiting: 0,
            tasks: 1,
            unverified: false,
        });
        state.drop_session(2);
        assert!(state.lifecycle.close_prompt.is_none());
        assert!(!state.lifecycle.streaming_drafts.contains_key(&2));

        state.disconnect();
        assert_eq!(state.lifecycle.prepared, PreparedPhase::Idle);
    }

    #[test]
    fn compose_dispatch_prompt_appends_opt_in_context_only_when_checked() {
        assert_eq!(
            lifecycle::compose_dispatch_prompt("  Fix build  ", false, "Origin ctx"),
            "Fix build"
        );
        assert_eq!(
            lifecycle::compose_dispatch_prompt("Fix build", true, "Origin ctx"),
            "Fix build\n\n---\nContext from origin session:\nOrigin ctx"
        );
    }

    #[test]
    fn dismiss_top_dialog_closes_modals_in_priority_order() {
        let mut state = State::default();
        assert!(!state.dismiss_top_dialog());

        state.idle_archive_prompt = Some(IdleArchivePrompt { days: 30, count: 2 });
        state.restart_prompt = Some(RestartPrompt {
            session_id: 1,
            handle: "h1".into(),
            turn: true,
            waiting: 1,
            tasks: 0,
            unverified: false,
        });
        state.lifecycle.close_prompt = Some(ClosePrompt {
            session_id: 1,
            handle: "h1".into(),
            turn: false,
            waiting: 0,
            tasks: 1,
            unverified: false,
        });

        assert!(state.dismiss_top_dialog());
        assert!(state.lifecycle.close_prompt.is_none());
        assert!(state.restart_prompt.is_some());

        assert!(state.dismiss_top_dialog());
        assert!(state.restart_prompt.is_none());
        assert!(state.idle_archive_prompt.is_some());

        assert!(state.dismiss_top_dialog());
        assert!(state.idle_archive_prompt.is_none());
        assert!(!state.dismiss_top_dialog());
    }
}
