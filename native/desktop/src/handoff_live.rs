//! Live session handoff, delegation (local & cross-host), and native branch
//! switching state and service responses for GPUI `--live` mode
//! (`sessions.switchAgent`, `sessions.delegateAgents`, `sessions.delegate`,
//! `sessions.dispatchRemote`, `sessions.branches`, `sessions.switchBranch`).
mod branch_bar;
mod cross_host;
mod view;

use std::collections::BTreeMap;

use gpui::{AnyElement, AppContext as _, Context, Entity, ScrollHandle, Subscription, Window};
use gpui_component::input::{InputEvent, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Session, Workbench,
    actions::Overlay,
    host::live::{self, Status as LiveStatus},
    ui::Theme,
};

const MAX_HANDOFF_TEXT_CHARS: usize = 64 * 1024;

/// Composer `+` menu / delegation switcher availability summary
/// (mirrors upstream `CrossHostMenuState` in `cross-host-delegation.ts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CrossHostMenuState {
    pub visible: bool,
    pub disabled: bool,
    pub all_offline: bool,
    pub online_count: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HandoffTab {
    #[default]
    SwitchAgent,
    Delegate,
    Branches,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffSessionInfo {
    #[serde(default)]
    title: Option<String>,
    agent_id: String,
    agent_name: String,
    idle: bool,
    #[serde(default)]
    has_background_work: bool,
    #[serde(default)]
    rewound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchTarget {
    id: String,
    name: String,
    harness_name: String,
    state: String,
    #[serde(default)]
    is_current: bool,
}

impl SwitchTarget {
    fn selectable(&self) -> bool {
        !self.is_current && matches!(self.state.as_str(), "available" | "unchecked")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchSection {
    can_switch: bool,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    targets: Vec<SwitchTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DelegateTarget {
    id: String,
    name: String,
    harness_name: String,
    #[serde(default)]
    is_current: bool,
    status: String,
    #[serde(default)]
    inherited_mode_name: Option<String>,
    #[serde(default)]
    inherited_mode_full_access: bool,
}

impl DelegateTarget {
    fn selectable(&self) -> bool {
        self.status == "ready"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DelegateSection {
    can_delegate: bool,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    targets: Vec<DelegateTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchNode {
    id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    preview: String,
    #[serde(default)]
    preview_role: Option<String>,
    #[serde(default)]
    timestamp: Option<i64>,
    #[serde(default)]
    turn_count: u32,
    #[serde(default)]
    depth: u32,
    #[serde(default)]
    is_leaf: bool,
    #[serde(default)]
    is_current: bool,
    #[serde(default)]
    on_active_path: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BranchesSection {
    supported: bool,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    branch_count: u32,
    #[serde(default)]
    has_branches: bool,
    #[serde(default)]
    nodes: Vec<BranchNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffSnapshot {
    version: u32,
    session: HandoffSessionInfo,
    switch_agent: SwitchSection,
    delegate: DelegateSection,
    branches: BranchesSection,
    #[serde(default)]
    cross_host: cross_host::CrossHostSection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchAgentReply {
    action: String,
    agent_id: String,
    agent_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DelegateReply {
    action: String,
    agent_id: String,
    agent_name: String,
    #[serde(default)]
    child_title: Option<String>,
    #[serde(default)]
    session: Option<Value>,
    #[serde(default)]
    directory_sync_failed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum PushEvent {
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActionKind {
    SwitchAgent,
    Delegate,
    CrossHostDelegate,
}

/// Upstream `<SwitchConfirm>` confirmation step shown ONLY when switching agents
/// while background work is active in the current session.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SwitchBackgroundConfirm {
    version: u32,
    agent_id: String,
    agent_name: String,
    text: String,
    summarize: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingAction {
    token: u32,
    kind: ActionKind,
    target_agent_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum ActionOutcome {
    SwitchedAgent {
        agent_name: String,
    },
    Delegated {
        agent_id: String,
        agent_name: String,
        child_title: Option<String>,
        session: Value,
    },
    DelegatedNeedsRefresh {
        agent_name: String,
    },
    CrossHostDelegated(cross_host::DispatchedOutcome),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct State {
    bound_row: Option<usize>,
    bound_session_key: Option<String>,
    tab: HandoffTab,
    loading: bool,
    inspect_token: Option<u32>,
    dirty: bool,
    snapshot: Option<HandoffSnapshot>,
    load_error: Option<String>,
    selected_switch_agent: Option<String>,
    selected_delegate_agent: Option<String>,
    summarize: bool,
    confirm: Option<SwitchBackgroundConfirm>,
    action_pending: Option<PendingAction>,
    action_error: Option<String>,
    drafts: BTreeMap<String, String>,
    prefilled_composer_text: Option<String>,
    input: Option<Entity<TextareaState>>,
    input_locale_zh: Option<bool>,
    syncing_input: bool,
    subscriptions: Vec<Subscription>,
    scroll: ScrollHandle,
    branch_bar: branch_bar::BranchBarState,
    cross_host: cross_host::CrossHostState,
}

impl State {
    fn reset_row_state(&mut self) {
        self.loading = false;
        self.inspect_token = None;
        self.dirty = false;
        self.snapshot = None;
        self.load_error = None;
        self.selected_switch_agent = None;
        self.selected_delegate_agent = None;
        self.summarize = false;
        self.confirm = None;
        self.action_pending = None;
        self.action_error = None;
        self.prefilled_composer_text = None;
        self.cross_host.reset_row_state();
    }

    fn bind_session(&mut self, row: usize, session_key: Option<&str>) -> bool {
        let next_key = session_key.map(str::to_owned);
        if self.bound_row == Some(row) && self.bound_session_key == next_key {
            return false;
        }
        self.reset_row_state();
        self.bound_row = Some(row);
        self.bound_session_key = next_key;
        true
    }

    fn current_draft(&self) -> &str {
        self.bound_session_key
            .as_deref()
            .and_then(|key| self.drafts.get(key))
            .map(String::as_str)
            .unwrap_or("")
    }

    fn set_draft(&mut self, text: String) {
        if let Some(key) = self.bound_session_key.clone() {
            if text.is_empty() {
                self.drafts.remove(&key);
            } else {
                self.drafts.insert(key, text);
            }
        }
    }

    fn clear_current_draft(&mut self) {
        if let Some(key) = self.bound_session_key.as_deref() {
            self.drafts.remove(key);
        }
    }

    fn needs_inspect(&self) -> bool {
        !self.loading
            && self.action_pending.is_none()
            && (self.dirty || (self.snapshot.is_none() && self.load_error.is_none()))
    }

    fn reconcile_selections(&mut self, snap: &HandoffSnapshot) {
        let keep_switch = self.selected_switch_agent.as_deref().is_some_and(|id| {
            snap.switch_agent
                .targets
                .iter()
                .any(|t| t.id == id && t.selectable())
        });
        if !keep_switch {
            self.selected_switch_agent = snap
                .switch_agent
                .targets
                .iter()
                .find(|t| t.selectable())
                .map(|t| t.id.clone());
        }
        let keep_delegate = self.selected_delegate_agent.as_deref().is_some_and(|id| {
            snap.delegate
                .targets
                .iter()
                .any(|t| t.id == id && t.selectable())
        });
        if !keep_delegate {
            self.selected_delegate_agent = snap
                .delegate
                .targets
                .iter()
                .find(|t| t.selectable())
                .map(|t| t.id.clone());
        }
        self.cross_host.reconcile_hosts(&snap.cross_host);
        if let Some(confirm) = &self.confirm
            && confirm.version != snap.version
        {
            self.confirm = None;
        }
    }

    fn receive_push(
        &mut self,
        id: usize,
        session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        if self.bound_row != Some(id) || self.bound_session_key.as_deref() != session_key {
            return false;
        }
        let Ok(value) = result else {
            return false;
        };
        if serde_json::from_value::<PushEvent>(value).is_err() {
            return false;
        }
        self.confirm = None;
        self.dirty = true;
        true
    }

    fn receive_inspect(
        &mut self,
        id: usize,
        token: u32,
        session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> bool {
        if self.bound_row != Some(id)
            || self.bound_session_key.as_deref() != session_key
            || self.inspect_token != Some(token)
        {
            return false;
        }
        self.inspect_token = None;
        self.loading = false;
        self.dirty = false;
        match result {
            Ok(value) => match serde_json::from_value::<HandoffSnapshot>(value) {
                Ok(snap) => {
                    self.reconcile_selections(&snap);
                    self.snapshot = Some(snap);
                    self.load_error = None;
                }
                Err(_) => {
                    self.load_error = Some("request_failed".into());
                }
            },
            Err(code) => {
                self.load_error = Some(non_empty_code(code));
            }
        }
        true
    }

    fn receive_action(
        &mut self,
        id: usize,
        token: u32,
        session_key: Option<&str>,
        result: Result<Value, String>,
    ) -> Option<ActionOutcome> {
        if self.bound_row != Some(id) || self.bound_session_key.as_deref() != session_key {
            return None;
        }
        let pending = self.action_pending.take_if(|p| p.token == token)?;
        match result {
            Ok(value) => match pending.kind {
                ActionKind::SwitchAgent => {
                    match serde_json::from_value::<SwitchAgentReply>(value) {
                        Ok(reply)
                            if reply.action == "switchAgent"
                                && !reply.agent_id.is_empty()
                                && pending.target_agent_id.as_deref()
                                    == Some(reply.agent_id.as_str()) =>
                        {
                            self.confirm = None;
                            self.action_error = None;
                            self.snapshot = None;
                            self.dirty = true;
                            self.clear_current_draft();
                            Some(ActionOutcome::SwitchedAgent {
                                agent_name: reply.agent_name,
                            })
                        }
                        _ => {
                            let code = "conflict".to_owned();
                            self.confirm = None;
                            self.dirty = true;
                            self.action_error = Some(code.clone());
                            Some(ActionOutcome::Failed(code))
                        }
                    }
                }
                ActionKind::Delegate => match serde_json::from_value::<DelegateReply>(value) {
                    Ok(reply)
                        if reply.action == "delegate"
                            && !reply.agent_id.is_empty()
                            && pending.target_agent_id.as_deref()
                                == Some(reply.agent_id.as_str()) =>
                    {
                        self.confirm = None;
                        self.action_error = None;
                        self.dirty = true;
                        // Clear draft once host accepted delegation so UI never induces duplicate sends.
                        self.clear_current_draft();
                        if reply.directory_sync_failed {
                            return Some(ActionOutcome::DelegatedNeedsRefresh {
                                agent_name: reply.agent_name,
                            });
                        }
                        match reply.session {
                            Some(session) => Some(ActionOutcome::Delegated {
                                agent_id: reply.agent_id,
                                agent_name: reply.agent_name,
                                child_title: reply.child_title,
                                session,
                            }),
                            None => Some(ActionOutcome::DelegatedNeedsRefresh {
                                agent_name: reply.agent_name,
                            }),
                        }
                    }
                    _ => {
                        let code = "conflict".to_owned();
                        self.confirm = None;
                        self.dirty = true;
                        self.action_error = Some(code.clone());
                        Some(ActionOutcome::Failed(code))
                    }
                },
                ActionKind::CrossHostDelegate => {
                    match serde_json::from_value::<cross_host::CrossHostDelegateReply>(value) {
                        Ok(reply)
                            if reply.action == "crossHostDelegate"
                                && !reply.delegation_id.is_empty()
                                && !reply.target_session_id.is_empty()
                                && pending.target_agent_id.as_deref()
                                    == Some(reply.target_agent_id.as_str()) =>
                        {
                            self.confirm = None;
                            self.action_error = None;
                            self.dirty = true;
                            self.clear_current_draft();
                            let key = self.bound_session_key.clone();
                            self.cross_host.clear_context(key.as_deref());
                            let outcome = cross_host::DispatchedOutcome {
                                target_host_id: reply.target_host_id,
                                target_host_name: reply.target_host_name,
                                target_session_id: reply.target_session_id,
                                target_title: reply.target_title,
                            };
                            self.cross_host.last_dispatched = Some(outcome.clone());
                            Some(ActionOutcome::CrossHostDelegated(outcome))
                        }
                        _ => {
                            let code = "conflict".to_owned();
                            self.dirty = true;
                            self.action_error = Some(code.clone());
                            Some(ActionOutcome::Failed(code))
                        }
                    }
                }
            },
            Err(code) => {
                let code = non_empty_code(code);
                if matches!(
                    code.as_str(),
                    "conflict" | "session_busy" | "session_closed" | "agent_unavailable"
                ) {
                    self.confirm = None;
                    self.dirty = true;
                }
                // Never clear drafts on failure so user message text is preserved.
                self.action_error = Some(code.clone());
                Some(ActionOutcome::Failed(code))
            }
        }
    }
}

fn non_empty_code(code: String) -> String {
    if code.trim().is_empty() {
        "request_failed".to_owned()
    } else {
        code
    }
}

fn session_bindable_flags(archived: bool, available: bool, is_draft: bool, has_key: bool) -> bool {
    !archived && available && !is_draft && has_key
}

fn session_eligible_flags(
    bindable: bool,
    running: bool,
    waiting: bool,
    has_queued: bool,
    status: Option<LiveStatus>,
) -> bool {
    bindable
        && !running
        && !waiting
        && !has_queued
        && !matches!(
            status,
            Some(LiveStatus::Starting | LiveStatus::Running | LiveStatus::AwaitingPermission)
        )
}

/// Whether a session can open the Handoff dialog and be inspected by the host
/// (includes actively running sessions so cross-host delegation and branch
/// viewing remain reachable, matching upstream).
fn session_bindable(session: &Session) -> bool {
    session_bindable_flags(
        session.archived,
        session.session_available(),
        session.live.is_draft(),
        session.live.session_key().is_some(),
    )
}

/// Whether a session is idle and ready for in-place agent switching or local
/// delegation (host-side `sessions.switchAgent` / `sessions.delegate`).
fn session_eligible(session: &Session) -> bool {
    session_eligible_flags(
        session_bindable(session),
        session.running,
        session.waiting,
        session.queue.has_messages(),
        session.host_info.status,
    )
}

fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Session or agent state changed. Refreshed the latest host state; review before confirming.",
            "会话或智能体状态已变化，已重新获取主机最新状态，请核对后再确认。",
        ),
        "empty_text" | "missing_text" => t.tr(
            "Enter the message to send before continuing.",
            "请先输入本次要发送的文字内容。",
        ),
        "text_too_long" => t.tr(
            "Message is too long. Shorten it and try again.",
            "消息内容过长，请精简后再试。",
        ),
        "operation_restricted" => t.tr(
            "This handoff action is not allowed in the current session state.",
            "当前会话状态或主机能力不允许执行此操作。",
        ),
        "session_not_started" | "session_closed" => t.tr(
            "Bind an active, saved session before handing off.",
            "请先打开已保存且未归档的活动会话。",
        ),
        "disconnected" => t.tr(
            "Local services are disconnected. Reconnect before retrying.",
            "本机服务已断开，请重新连接后再试。",
        ),
        other => live::label(other, t),
    }
}

impl Workbench {
    /// Whether the Composer `+` menu should offer local "Delegate to agent…"
    /// (mirrors upstream `canOfferDelegation` in `delegation.ts`).
    pub(crate) fn can_open_local_delegation(&self, id: usize) -> bool {
        if self.live.is_none() {
            return false;
        }
        let Some(session) = self.sessions.get(id) else {
            return false;
        };
        session_bindable(session) && !session.live.is_child()
    }

    pub(crate) fn open_agent_handoff(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_handoff(id, window, cx);
        if self.overlay == Some(Overlay::Handoff) && self.active == id {
            self.set_handoff_tab(HandoffTab::SwitchAgent, cx);
        }
    }

    pub(crate) fn open_handoff(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if self.live.is_none() {
            self.notice(
                t.tr(
                    "Handoff and native branches are only available with local services.",
                    "交接与原生分支仅在本机服务模式下可用。",
                ),
                cx,
            );
            return;
        }
        if id >= self.sessions.len() {
            return;
        }
        if !session_bindable(&self.sessions[id]) {
            self.notice(
                t.tr(
                    "Open a saved, active session before handing off or switching branches.",
                    "请先打开已保存且未归档的活动会话后再交接或切换分支。",
                ),
                cx,
            );
            return;
        }
        if self.active != id {
            self.open_session(id, window, cx);
        }
        let session_key = self.sessions[self.active]
            .live
            .session_key()
            .map(str::to_owned);
        self.live_handoff
            .bind_session(self.active, session_key.as_deref());
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        self.live_handoff.dirty = true;
        self.ensure_handoff_input(window, cx);
        self.ensure_cross_host_context_input(window, cx);
        self.sync_handoff_input_from_draft(window, cx);
        self.sync_cross_host_context_input(window, cx);
        self.overlay = Some(Overlay::Handoff);
        self.focus.focus(window, cx);
        if self.sessions[self.active].live.current() {
            self.request_handoff_inspect(cx);
        }
        cx.notify();
    }

    /// Opens the Handoff dialog directly on Delegate -> This computer,
    /// pre-filling the task prompt from the composer draft when empty.
    pub(crate) fn open_local_delegation(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live.is_none() {
            self.notice(
                t.tr(
                    "Delegation is only available with local services.",
                    "智能体委派仅在本机服务模式下可用。",
                ),
                cx,
            );
            return;
        }
        if id >= self.sessions.len() {
            return;
        }
        if !session_bindable(&self.sessions[id]) || self.sessions[id].live.is_child() {
            self.notice(
                t.tr(
                    "Open a saved, top-level session before delegating to another agent.",
                    "请先打开已保存且未归档的顶层会话后再委派给其他智能体。",
                ),
                cx,
            );
            return;
        }
        if self.active != id {
            self.open_session(id, window, cx);
        }
        let session_key = self.sessions[self.active]
            .live
            .session_key()
            .map(str::to_owned);
        self.live_handoff
            .bind_session(self.active, session_key.as_deref());
        self.live_handoff.tab = HandoffTab::Delegate;
        self.live_handoff.cross_host.scope = cross_host::DelegateScope::Local;
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        self.live_handoff.dirty = true;
        if self.live_handoff.current_draft().trim().is_empty() {
            let composer_text = self.composer.value(cx);
            if !composer_text.trim().is_empty() {
                self.live_handoff.prefilled_composer_text = Some(composer_text.clone());
                self.live_handoff.set_draft(composer_text);
            }
        }
        self.ensure_handoff_input(window, cx);
        self.ensure_cross_host_context_input(window, cx);
        self.sync_handoff_input_from_draft(window, cx);
        self.sync_cross_host_context_input(window, cx);
        self.overlay = Some(Overlay::Handoff);
        self.focus.focus(window, cx);
        if self.sessions[self.active].live.current() {
            self.request_handoff_inspect(cx);
        }
        cx.notify();
    }

    pub(crate) fn render_handoff(
        &mut self,
        w: f32,
        h: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_handoff_input(window, cx);
        self.ensure_cross_host_context_input(window, cx);
        self.ensure_handoff_loaded(window, cx);
        self.maybe_fetch_cross_host_target(cx);
        view::render(self, w, h, cx)
    }

    pub(crate) fn receive_handoff(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id != self.active || id >= self.sessions.len() {
            return;
        }
        let session_key = self.sessions[id].live.session_key().map(str::to_owned);
        if token == 0 {
            let modal_changed = self
                .live_handoff
                .receive_push(id, session_key.as_deref(), result);
            let bar_changed = self
                .live_handoff
                .branch_bar
                .mark_dirty_if_bound(id, session_key.as_deref());
            if modal_changed || bar_changed {
                if self.overlay == Some(Overlay::Handoff) && self.live_handoff.needs_inspect() {
                    self.request_handoff_inspect(cx);
                } else if bar_changed && self.live_handoff.branch_bar.needs_fetch() {
                    self.request_live_branches(id, cx);
                }
                cx.notify();
            }
            return;
        }
        if self.live_handoff.branch_bar.fetch_token == Some(token) {
            if self
                .live_handoff
                .branch_bar
                .receive_fetch(id, token, session_key.as_deref(), result)
            {
                cx.notify();
            }
            return;
        }
        if self.live_handoff.branch_bar.switch_token == Some(token) {
            if let Some(outcome) = self.live_handoff.branch_bar.receive_switch(
                id,
                token,
                session_key.as_deref(),
                result,
            ) {
                let t = self.theme;
                match outcome {
                    Ok(_) => {
                        if let Some(snap) = self.live_handoff.snapshot.as_mut() {
                            snap.version = self.live_handoff.branch_bar.version;
                            snap.branches = self.live_handoff.branch_bar.branches.clone();
                        }
                        self.sync_live_sessions(cx);
                        self.notice(
                            t.tr("Switched native session branch.", "已切换会话原生分支。"),
                            cx,
                        );
                    }
                    Err(code) => {
                        if matches!(
                            code.as_str(),
                            "conflict" | "session_busy" | "session_closed"
                        ) {
                            self.request_live_branches(id, cx);
                        }
                    }
                }
                cx.notify();
            }
            return;
        }
        if self.live_handoff.cross_host.target_token == Some(token) {
            if self
                .live_handoff
                .cross_host
                .receive_target_data(token, result)
            {
                cx.notify();
            }
            return;
        }
        if self.live_handoff.inspect_token == Some(token) {
            if self
                .live_handoff
                .receive_inspect(id, token, session_key.as_deref(), result)
            {
                if let Some(snap) = &self.live_handoff.snapshot {
                    let version = snap.version;
                    let branches = snap.branches.clone();
                    self.live_handoff.branch_bar.sync_from_snapshot(
                        id,
                        session_key.as_deref(),
                        version,
                        &branches,
                    );
                }
                self.maybe_fetch_cross_host_target(cx);
                cx.notify();
            }
            return;
        }
        if let Some(outcome) =
            self.live_handoff
                .receive_action(id, token, session_key.as_deref(), result)
        {
            let t = self.theme;
            match outcome {
                ActionOutcome::SwitchedAgent { agent_name } => {
                    self.clear_prefilled_composer_if_unchanged(window, cx);
                    self.sync_handoff_input_from_draft(window, cx);
                    self.dismiss(window, cx);
                    self.sync_live_sessions(cx);
                    let msg = if t.zh {
                        format!("已向 {agent_name} 发起会话交接。")
                    } else {
                        format!("Handed session off to {agent_name}.")
                    };
                    self.notice(msg, cx);
                }
                ActionOutcome::Delegated {
                    agent_id,
                    agent_name,
                    child_title,
                    session,
                } => {
                    self.clear_prefilled_composer_if_unchanged(window, cx);
                    self.sync_handoff_input_from_draft(window, cx);
                    self.dismiss(window, cx);
                    match self.register_delegated_session(id, &agent_id, session) {
                        Ok(_) => {
                            self.sync_live_sessions(cx);
                            let msg = match (t.zh, child_title) {
                                (true, Some(title)) => {
                                    format!("已委派给 {agent_name}（{title}），子会话已加入侧栏。")
                                }
                                (true, None) => {
                                    format!("已委派子会话给 {agent_name}，可在侧栏打开。")
                                }
                                (false, Some(title)) => {
                                    format!("Delegated to {agent_name} ({title}) in the sidebar.")
                                }
                                (false, None) => {
                                    format!(
                                        "Delegated child session to {agent_name} in the sidebar."
                                    )
                                }
                            };
                            self.notice(msg, cx);
                        }
                        Err(_) => {
                            let msg = if t.zh {
                                format!(
                                    "委派已发送给 {agent_name}，但侧栏目录未能同步新子会话。请刷新或重连后核对，切勿重复发送。"
                                )
                            } else {
                                format!(
                                    "Delegation was sent to {agent_name}, but the sidebar could not sync the child session. Refresh or reconnect to verify; do not resend."
                                )
                            };
                            self.notice(msg, cx);
                        }
                    }
                }
                ActionOutcome::DelegatedNeedsRefresh { agent_name } => {
                    self.clear_prefilled_composer_if_unchanged(window, cx);
                    self.sync_handoff_input_from_draft(window, cx);
                    self.dismiss(window, cx);
                    let msg = if t.zh {
                        format!(
                            "委派已发送给 {agent_name}，但侧栏目录未能同步新子会话。请刷新或重连后核对，切勿重复发送。"
                        )
                    } else {
                        format!(
                            "Delegation was sent to {agent_name}, but the sidebar could not sync the child session. Refresh or reconnect to verify; do not resend."
                        )
                    };
                    self.notice(msg, cx);
                }
                ActionOutcome::CrossHostDelegated(dispatched) => {
                    self.clear_prefilled_composer_if_unchanged(window, cx);
                    self.sync_handoff_input_from_draft(window, cx);
                    self.sync_cross_host_context_input(window, cx);
                    self.dismiss(window, cx);
                    self.sync_live_sessions(cx);
                    let msg = if t.zh {
                        format!(
                            "已派发到 {}（{}），完成后结果会回到当前会话。",
                            dispatched.target_host_name, dispatched.target_title
                        )
                    } else {
                        format!(
                            "Delegated to {} ({}). Its result will come back to this session.",
                            dispatched.target_host_name, dispatched.target_title
                        )
                    };
                    self.notice(msg, cx);
                }
                ActionOutcome::Failed(code) => {
                    if matches!(
                        code.as_str(),
                        "conflict" | "session_busy" | "session_closed" | "agent_unavailable"
                    ) {
                        self.request_handoff_inspect(cx);
                    }
                }
            }
            cx.notify();
        }
    }

    fn ensure_handoff_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let placeholder = t.tr(
            "Write the message to send with this handoff or delegation…",
            "输入本次交接或委派要发送的指令…",
        );
        if self.live_handoff.input.is_none() {
            let ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 7)
                    .placeholder(placeholder)
            });
            let sub = cx.subscribe_in(&ent, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && !this.live_handoff.syncing_input {
                    let value = state.read(cx).value().to_string();
                    this.live_handoff.set_draft(value);
                    this.live_handoff.action_error = None;
                    cx.notify();
                }
            });
            self.live_handoff.subscriptions.push(sub);
            self.live_handoff.input = Some(ent);
            self.live_handoff.input_locale_zh = Some(t.zh);
        } else if self.live_handoff.input_locale_zh != Some(t.zh) {
            self.live_handoff.input_locale_zh = Some(t.zh);
            if let Some(ent) = self.live_handoff.input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
            }
        }
    }

    fn sync_handoff_input_from_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.live_handoff.current_draft().to_owned();
        if let Some(ent) = self.live_handoff.input.clone() {
            self.live_handoff.syncing_input = true;
            ent.update(cx, |s, cx| s.set_value(draft, window, cx));
            self.live_handoff.syncing_input = false;
        }
    }

    fn clear_prefilled_composer_if_unchanged(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prefilled) = self.live_handoff.prefilled_composer_text.take() else {
            return;
        };
        if !prefilled.trim().is_empty() && self.composer.value(cx) == prefilled {
            self.composer.set_value(String::new(), window, cx);
        }
    }

    fn ensure_handoff_loaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live.is_none() || self.active >= self.sessions.len() {
            return;
        }
        let session_key = self.sessions[self.active]
            .live
            .session_key()
            .map(str::to_owned);
        if self
            .live_handoff
            .bind_session(self.active, session_key.as_deref())
        {
            self.sync_handoff_input_from_draft(window, cx);
            self.sync_cross_host_context_input(window, cx);
        }
        if !self.services_ready()
            || !session_bindable(&self.sessions[self.active])
            || !self.sessions[self.active].live.current()
        {
            return;
        }
        if self.live_handoff.needs_inspect() {
            self.request_handoff_inspect(cx);
        }
    }

    fn request_handoff_inspect(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.active >= self.sessions.len()
            || !session_bindable(&self.sessions[self.active])
            || !self.sessions[self.active].live.current()
        {
            return;
        }
        let session_key = self.sessions[self.active]
            .live
            .session_key()
            .map(str::to_owned);
        self.live_handoff
            .bind_session(self.active, session_key.as_deref());
        if let Some(token) =
            self.send_service("handoff", self.active, json!({ "action": "inspect" }), cx)
        {
            self.live_handoff.loading = true;
            self.live_handoff.inspect_token = Some(token);
            self.live_handoff.dirty = false;
            self.live_handoff.load_error = None;
            cx.notify();
        }
    }

    fn set_handoff_tab(&mut self, tab: HandoffTab, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.tab = tab;
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        cx.notify();
    }

    fn select_handoff_agent(&mut self, agent_id: String, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        match self.live_handoff.tab {
            HandoffTab::SwitchAgent => {
                self.live_handoff.selected_switch_agent = Some(agent_id);
            }
            HandoffTab::Delegate => {
                self.live_handoff.selected_delegate_agent = Some(agent_id);
            }
            HandoffTab::Branches => {}
        }
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        cx.notify();
    }

    fn toggle_handoff_summarize(&mut self, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.summarize = !self.live_handoff.summarize;
        self.live_handoff.confirm = None;
        cx.notify();
    }

    fn copy_composer_draft_into_handoff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.composer.value(cx);
        if draft.trim().is_empty() {
            return;
        }
        self.live_handoff.prefilled_composer_text = Some(draft.clone());
        self.live_handoff.set_draft(draft);
        self.sync_handoff_input_from_draft(window, cx);
        self.live_handoff.action_error = None;
        cx.notify();
    }

    /// Submits an agent switch directly when no background work is running;
    /// shows the upstream background-work confirmation step only when
    /// `has_background_work` is true.
    fn submit_switch_agent(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.live_handoff.action_pending.is_some()
            || self.active >= self.sessions.len()
        {
            return;
        }
        if !self.services_ready() {
            self.live_handoff.action_error = Some("disconnected".into());
            cx.notify();
            return;
        }
        if !session_eligible(&self.sessions[self.active])
            || !self.sessions[self.active].live.current()
        {
            self.live_handoff.action_error = Some("session_busy".into());
            cx.notify();
            return;
        }
        let Some(snap) = self.live_handoff.snapshot.clone() else {
            return;
        };
        if !snap.switch_agent.can_switch {
            self.live_handoff.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        let text = self.live_handoff.current_draft().to_owned();
        if text.trim().is_empty() {
            self.live_handoff.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        if text.chars().count() > MAX_HANDOFF_TEXT_CHARS {
            self.live_handoff.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let Some(agent_id) = self.live_handoff.selected_switch_agent.as_deref() else {
            return;
        };
        let Some(target) = snap
            .switch_agent
            .targets
            .iter()
            .find(|t| t.id == agent_id && t.selectable())
        else {
            self.live_handoff.action_error = Some("agent_unavailable".into());
            cx.notify();
            return;
        };
        if snap.session.has_background_work {
            self.live_handoff.action_error = None;
            self.live_handoff.confirm = Some(SwitchBackgroundConfirm {
                version: snap.version,
                agent_id: target.id.clone(),
                agent_name: target.name.clone(),
                text,
                summarize: self.live_handoff.summarize,
            });
            cx.notify();
            return;
        }
        self.dispatch_switch_agent(
            snap.version,
            target.id.clone(),
            text,
            self.live_handoff.summarize,
            cx,
        );
    }

    fn dispatch_switch_agent(
        &mut self,
        version: u32,
        agent_id: String,
        text: String,
        summarize: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "switchAgent",
            "version": version,
            "agentId": agent_id,
            "text": text,
            "summarize": summarize,
            "confirmed": true,
        });
        let Some(token) = self.send_service("handoff", self.active, payload, cx) else {
            self.live_handoff.action_error = Some("disconnected".into());
            cx.notify();
            return;
        };
        self.live_handoff.action_pending = Some(PendingAction {
            token,
            kind: ActionKind::SwitchAgent,
            target_agent_id: Some(agent_id),
        });
        self.live_handoff.action_error = None;
        cx.notify();
    }

    /// Submits local task delegation directly without a redundant second
    /// confirmation step (matching upstream `delegateNow`).
    fn submit_local_delegation(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.live_handoff.action_pending.is_some()
            || self.active >= self.sessions.len()
        {
            return;
        }
        if !self.services_ready() {
            self.live_handoff.action_error = Some("disconnected".into());
            cx.notify();
            return;
        }
        if !session_eligible(&self.sessions[self.active])
            || !self.sessions[self.active].live.current()
        {
            self.live_handoff.action_error = Some("session_busy".into());
            cx.notify();
            return;
        }
        let Some(snap) = self.live_handoff.snapshot.clone() else {
            return;
        };
        if !snap.delegate.can_delegate {
            self.live_handoff.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        let text = self.live_handoff.current_draft().to_owned();
        if text.trim().is_empty() {
            self.live_handoff.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        if text.chars().count() > MAX_HANDOFF_TEXT_CHARS {
            self.live_handoff.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let Some(agent_id) = self.live_handoff.selected_delegate_agent.as_deref() else {
            return;
        };
        let Some(target) = snap
            .delegate
            .targets
            .iter()
            .find(|t| t.id == agent_id && t.selectable())
        else {
            self.live_handoff.action_error = Some("agent_unavailable".into());
            cx.notify();
            return;
        };
        let payload = json!({
            "action": "delegate",
            "version": snap.version,
            "agentId": target.id,
            "text": text,
            "confirmed": true,
        });
        let Some(token) = self.send_service("handoff", self.active, payload, cx) else {
            self.live_handoff.action_error = Some("disconnected".into());
            cx.notify();
            return;
        };
        self.live_handoff.action_pending = Some(PendingAction {
            token,
            kind: ActionKind::Delegate,
            target_agent_id: Some(target.id.clone()),
        });
        self.live_handoff.action_error = None;
        cx.notify();
    }

    fn cancel_handoff_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        cx.notify();
    }

    fn confirm_handoff_action(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || self.live_handoff.action_pending.is_some()
            || self.active >= self.sessions.len()
        {
            return;
        }
        if !self.services_ready() {
            self.live_handoff.action_error = Some("disconnected".into());
            cx.notify();
            return;
        }
        if !session_eligible(&self.sessions[self.active])
            || !self.sessions[self.active].live.current()
        {
            self.live_handoff.confirm = None;
            self.live_handoff.action_error = Some("session_busy".into());
            cx.notify();
            return;
        }
        let Some(plan) = self.live_handoff.confirm.clone() else {
            return;
        };
        self.dispatch_switch_agent(plan.version, plan.agent_id, plan.text, plan.summarize, cx);
    }

    fn is_handoff_composing(&self, cx: &Context<Self>) -> bool {
        self.live_handoff
            .input
            .as_ref()
            .is_some_and(|ent| ent.read(cx).is_composing())
            || self.is_cross_host_context_composing(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot_json(version: u32, branches_supported: bool) -> Value {
        json!({
            "action": "inspect",
            "version": version,
            "session": {
                "title": "Refactor auth",
                "agentId": "pi",
                "agentName": "Pi",
                "status": "ready",
                "idle": true,
                "idleReason": null,
                "child": false,
                "hasBackgroundWork": false,
                "rewound": false
            },
            "switchAgent": {
                "canSwitch": true,
                "reason": null,
                "targets": [
                    {
                        "id": "codex",
                        "name": "Codex",
                        "harnessName": "Codex",
                        "state": "available",
                        "isCurrent": false
                    },
                    {
                        "id": "claude-code",
                        "name": "Claude Code",
                        "harnessName": "Claude Code",
                        "state": "auth_required",
                        "isCurrent": false
                    }
                ]
            },
            "delegate": {
                "canDelegate": true,
                "reason": null,
                "targets": [
                    {
                        "id": "codex",
                        "name": "Codex",
                        "harnessName": "Codex",
                        "isCurrent": false,
                        "status": "ready",
                        "inheritedModeName": "Workspace write",
                        "inheritedModeFullAccess": false
                    }
                ]
            },
            "branches": {
                "supported": branches_supported,
                "reason": if branches_supported { Value::Null } else { json!("unsupported") },
                "activeLeafId": if branches_supported { json!("leaf-1") } else { Value::Null },
                "branchCount": if branches_supported { 2 } else { 0 },
                "hasBranches": branches_supported,
                "nodes": if branches_supported {
                    json!([
                        {
                            "id": "leaf-1",
                            "label": "Main",
                            "preview": "Initial prompt",
                            "previewRole": "user",
                            "timestamp": 1700000000000_i64,
                            "turnCount": 2,
                            "depth": 0,
                            "isLeaf": true,
                            "isCurrent": true,
                            "onActivePath": true
                        },
                        {
                            "id": "leaf-2",
                            "label": null,
                            "preview": "Alt approach",
                            "previewRole": "assistant",
                            "timestamp": 1700000005000_i64,
                            "turnCount": 1,
                            "depth": 1,
                            "isLeaf": true,
                            "isCurrent": false,
                            "onActivePath": false
                        }
                    ])
                } else {
                    json!([])
                }
            }
        })
    }

    #[test]
    fn stale_row_session_or_token_responses_are_ignored() {
        let mut state = State::default();
        state.bind_session(1, Some("sess-1"));
        state.loading = true;
        state.inspect_token = Some(7);

        assert!(!state.receive_inspect(2, 7, Some("sess-1"), Ok(sample_snapshot_json(1, true))));
        assert!(!state.receive_inspect(1, 8, Some("sess-1"), Ok(sample_snapshot_json(1, true))));
        assert!(!state.receive_inspect(
            1,
            7,
            Some("sess-other"),
            Ok(sample_snapshot_json(1, true))
        ));
        assert!(state.snapshot.is_none());

        assert!(state.receive_inspect(1, 7, Some("sess-1"), Ok(sample_snapshot_json(1, true))));
        assert_eq!(state.snapshot.as_ref().unwrap().version, 1);
        assert_eq!(state.selected_switch_agent.as_deref(), Some("codex"));
        assert_eq!(state.selected_delegate_agent.as_deref(), Some("codex"));
    }

    #[test]
    fn switching_rows_and_action_failures_preserve_drafts() {
        let mut state = State::default();
        state.bind_session(0, Some("sess-a"));
        state.set_draft("Continue auth refactor".into());
        state.inspect_token = Some(3);
        assert!(state.receive_inspect(0, 3, Some("sess-a"), Ok(sample_snapshot_json(2, true))));
        state.confirm = Some(SwitchBackgroundConfirm {
            version: 2,
            agent_id: "codex".into(),
            agent_name: "Codex".into(),
            text: "Continue auth refactor".into(),
            summarize: false,
        });
        state.action_pending = Some(PendingAction {
            token: 4,
            kind: ActionKind::SwitchAgent,
            target_agent_id: Some("codex".into()),
        });

        let outcome = state.receive_action(0, 4, Some("sess-a"), Err("conflict".into()));
        assert_eq!(outcome, Some(ActionOutcome::Failed("conflict".into())));
        assert!(state.confirm.is_none());
        assert!(state.dirty);
        assert_eq!(state.current_draft(), "Continue auth refactor");

        // Switching to another session clears transient state but keeps sess-a's draft.
        assert!(state.bind_session(1, Some("sess-b")));
        assert!(state.snapshot.is_none());
        assert_eq!(state.current_draft(), "");
        state.set_draft("Second session draft".into());

        assert!(state.bind_session(0, Some("sess-a")));
        assert_eq!(state.current_draft(), "Continue auth refactor");
    }

    #[test]
    fn push_event_invalidates_confirm_and_successful_handoff_clears_draft() {
        let mut state = State::default();
        state.bind_session(0, Some("sess-a"));
        state.set_draft("Hand off message".into());
        state.inspect_token = Some(1);
        assert!(state.receive_inspect(0, 1, Some("sess-a"), Ok(sample_snapshot_json(5, false))));
        assert!(!state.snapshot.as_ref().unwrap().branches.supported);

        state.confirm = Some(SwitchBackgroundConfirm {
            version: 5,
            agent_id: "codex".into(),
            agent_name: "Codex".into(),
            text: "Hand off message".into(),
            summarize: false,
        });
        assert!(state.receive_push(0, Some("sess-a"), Ok(json!({ "event": "changed" }))));
        assert!(state.confirm.is_none());
        assert!(state.dirty);
        assert_eq!(state.current_draft(), "Hand off message");

        state.action_pending = Some(PendingAction {
            token: 9,
            kind: ActionKind::Delegate,
            target_agent_id: Some("codex".into()),
        });
        let child_summary = json!({
            "id": "sess-child-1",
            "agentId": "codex",
            "projectPath": "/project",
            "title": "Sub task",
            "status": "ready",
            "createdAt": 100,
            "updatedAt": 101,
            "permissionCount": 0,
            "pinnedAt": null,
            "archivedAt": null,
            "handle": "child-handle-1",
            "child": true,
            "background": false
        });
        let outcome = state.receive_action(
            0,
            9,
            Some("sess-a"),
            Ok(json!({
                "action": "delegate",
                "agentId": "codex",
                "agentName": "Codex",
                "childTitle": "Sub task",
                "session": child_summary.clone()
            })),
        );
        assert_eq!(
            outcome,
            Some(ActionOutcome::Delegated {
                agent_id: "codex".into(),
                agent_name: "Codex".into(),
                child_title: Some("Sub task".into()),
                session: child_summary,
            })
        );
        assert_eq!(state.current_draft(), "");
    }

    #[test]
    fn delegate_sync_failure_and_agent_mismatch_never_fake_success() {
        let mut state = State::default();
        state.bind_session(0, Some("sess-a"));
        state.set_draft("Delegate once".into());

        // Mismatched agentId is rejected as conflict and never fakes success.
        state.action_pending = Some(PendingAction {
            token: 11,
            kind: ActionKind::Delegate,
            target_agent_id: Some("codex".into()),
        });
        let bad_agent = state.receive_action(
            0,
            11,
            Some("sess-a"),
            Ok(json!({
                "action": "delegate",
                "agentId": "claude-code",
                "agentName": "Claude Code",
                "session": { "id": "child-bad" }
            })),
        );
        assert_eq!(bad_agent, Some(ActionOutcome::Failed("conflict".into())));
        assert_eq!(state.current_draft(), "Delegate once");

        // Host delegated but directory sync failed: clear draft so UI does not induce resend.
        state.action_pending = Some(PendingAction {
            token: 12,
            kind: ActionKind::Delegate,
            target_agent_id: Some("codex".into()),
        });
        let needs_refresh = state.receive_action(
            0,
            12,
            Some("sess-a"),
            Ok(json!({
                "action": "delegate",
                "agentId": "codex",
                "agentName": "Codex",
                "directorySyncFailed": true
            })),
        );
        assert_eq!(
            needs_refresh,
            Some(ActionOutcome::DelegatedNeedsRefresh {
                agent_name: "Codex".into(),
            })
        );
        assert_eq!(state.current_draft(), "");
    }

    #[test]
    fn branch_bar_fetches_switches_and_hides_single_branch() {
        let mut bar = branch_bar::BranchBarState::default();
        let theme = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let mut session = Session::blank("/workspace/demo".into(), theme);

        assert!(bar.bind(0, Some("sess-pi"), &session));
        assert!(bar.needs_fetch());
        assert!(!bar.should_show_bar());
        assert_eq!(branch_bar::block_reason(&session, &bar.branches), None);

        // Running & archived sessions surface exact upstream block reasons.
        session.running = true;
        assert_eq!(
            branch_bar::block_reason(&session, &bar.branches),
            Some(branch_bar::BranchBlockReason::Running)
        );
        session.running = false;
        session.archived = true;
        assert_eq!(
            branch_bar::block_reason(&session, &bar.branches),
            Some(branch_bar::BranchBlockReason::Archived)
        );
        session.archived = false;

        // Single branch does not clutter the top bar.
        bar.fetch_token = Some(10);
        bar.loading = true;
        assert!(bar.receive_fetch(
            0,
            10,
            Some("sess-pi"),
            Ok(json!({
                "action": "branches",
                "version": 1,
                "branches": {
                    "supported": true,
                    "reason": null,
                    "branchCount": 1,
                    "hasBranches": false,
                    "nodes": [
                        {
                            "id": "leaf-1",
                            "label": "Main",
                            "preview": "Initial prompt",
                            "previewRole": "user",
                            "turnCount": 1,
                            "depth": 0,
                            "isLeaf": true,
                            "isCurrent": true,
                            "onActivePath": true
                        }
                    ]
                }
            }))
        ));
        assert!(!bar.should_show_bar());

        // Multiple branches show the inline bar and support direct switching.
        bar.fetch_token = Some(11);
        bar.loading = true;
        assert!(bar.receive_fetch(
            0,
            11,
            Some("sess-pi"),
            Ok(json!({
                "action": "branches",
                "version": 2,
                "branches": {
                    "supported": true,
                    "reason": null,
                    "branchCount": 2,
                    "hasBranches": true,
                    "nodes": [
                        {
                            "id": "leaf-1",
                            "label": "Main",
                            "preview": "Initial prompt",
                            "turnCount": 2,
                            "depth": 0,
                            "isLeaf": true,
                            "isCurrent": true,
                            "onActivePath": true
                        },
                        {
                            "id": "leaf-2",
                            "label": null,
                            "preview": "Alt approach",
                            "turnCount": 1,
                            "depth": 1,
                            "isLeaf": true,
                            "isCurrent": false,
                            "onActivePath": false
                        }
                    ]
                }
            }))
        ));
        assert!(bar.should_show_bar());
        assert_eq!(bar.version, 2);

        // Stale token is ignored.
        bar.switch_token = Some(12);
        bar.switching_id = Some("leaf-2".into());
        assert!(
            bar.receive_switch(0, 999, Some("sess-pi"), Ok(json!({})))
                .is_none()
        );
        let switched = bar.receive_switch(
            0,
            12,
            Some("sess-pi"),
            Ok(json!({
                "action": "switchBranch",
                "version": 3,
                "branchId": "leaf-2",
                "branches": {
                    "supported": true,
                    "reason": null,
                    "branchCount": 2,
                    "hasBranches": true,
                    "nodes": [
                        {
                            "id": "leaf-1",
                            "label": "Main",
                            "preview": "Initial prompt",
                            "turnCount": 2,
                            "depth": 0,
                            "isLeaf": true,
                            "isCurrent": false,
                            "onActivePath": false
                        },
                        {
                            "id": "leaf-2",
                            "label": null,
                            "preview": "Alt approach",
                            "turnCount": 1,
                            "depth": 1,
                            "isLeaf": true,
                            "isCurrent": true,
                            "onActivePath": true
                        }
                    ]
                }
            })),
        );
        assert_eq!(switched, Some(Ok("leaf-2".into())));
        assert_eq!(bar.version, 3);
        assert!(bar.branches.nodes[1].is_current);
    }

    #[test]
    fn cross_host_state_reconciles_targets_and_preserves_draft_on_failure() {
        let mut state = State::default();
        state.bind_session(0, Some("sess-a"));
        state.set_draft("Run macOS build".into());
        state.cross_host.include_context = true;
        state
            .cross_host
            .set_context(Some("sess-a"), "Context notes".into());

        let mut snap = sample_snapshot_json(7, false);
        snap["crossHost"] = json!({
            "canDelegate": true,
            "reason": null,
            "contextPreview": "Origin session: Refactor auth",
            "hosts": [
                {
                    "hostId": "host-mac",
                    "name": "Mac Studio",
                    "platform": "macOS 15",
                    "availability": "online",
                    "selectable": true
                },
                {
                    "hostId": "host-linux",
                    "name": "Build Box",
                    "platform": "linux",
                    "availability": "offline",
                    "selectable": false
                }
            ]
        });
        state.inspect_token = Some(1);
        assert!(state.receive_inspect(0, 1, Some("sess-a"), Ok(snap)));
        assert_eq!(
            state.cross_host.selected_host_id.as_deref(),
            Some("host-mac")
        );
        assert!(state.cross_host.needs_target_fetch());

        state.cross_host.target_token = Some(2);
        state.cross_host.target_loading = true;
        assert!(state.cross_host.receive_target_data(
            2,
            Ok(json!({
                "action": "crossHostTarget",
                "hostId": "host-mac",
                "defaultAgentId": "codex",
                "projects": [
                    { "path": "/Users/dev/missing", "name": "missing", "missing": true },
                    { "path": "/Users/dev/app", "name": "app", "missing": false }
                ],
                "agents": [
                    { "id": "codex", "name": "Codex", "harnessName": "Codex", "state": "ready", "selectable": true }
                ]
            }))
        ));
        assert_eq!(
            state.cross_host.effective_project_path(),
            Some("/Users/dev/app")
        );
        assert_eq!(
            state.cross_host.effective_agent().map(|a| a.id.as_str()),
            Some("codex")
        );

        // Failure keeps both task draft and editable context draft intact.
        state.action_pending = Some(PendingAction {
            token: 3,
            kind: ActionKind::CrossHostDelegate,
            target_agent_id: Some("codex".into()),
        });
        let failed = state.receive_action(0, 3, Some("sess-a"), Err("agent_unavailable".into()));
        assert_eq!(
            failed,
            Some(ActionOutcome::Failed("agent_unavailable".into()))
        );
        assert_eq!(state.current_draft(), "Run macOS build");
        assert_eq!(
            state.cross_host.current_context(Some("sess-a")),
            "Context notes"
        );

        // Success clears task & context drafts and records last_dispatched outcome.
        state.action_pending = Some(PendingAction {
            token: 4,
            kind: ActionKind::CrossHostDelegate,
            target_agent_id: Some("codex".into()),
        });
        let ok = state.receive_action(
            0,
            4,
            Some("sess-a"),
            Ok(json!({
                "action": "crossHostDelegate",
                "delegationId": "rdel-1",
                "targetHostId": "host-mac",
                "targetHostName": "Mac Studio",
                "targetSessionId": "sess-remote-1",
                "targetAgentId": "codex",
                "targetTitle": "macOS build"
            })),
        );
        assert_eq!(
            ok,
            Some(ActionOutcome::CrossHostDelegated(
                cross_host::DispatchedOutcome {
                    target_host_id: "host-mac".into(),
                    target_host_name: "Mac Studio".into(),
                    target_session_id: "sess-remote-1".into(),
                    target_title: "macOS build".into(),
                }
            ))
        );
        assert_eq!(state.current_draft(), "");
        assert_eq!(state.cross_host.current_context(Some("sess-a")), "");
        assert!(!state.cross_host.include_context);
    }

    #[test]
    fn running_session_remains_bindable_for_cross_host_and_branches_but_not_idle() {
        let theme = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let draft = Session::blank("/workspace/demo".into(), theme);
        // Draft sessions without a live session key are neither bindable nor eligible.
        assert!(!session_bindable(&draft));
        assert!(!session_eligible(&draft));

        // Bound active session is bindable even while running, while switch/local delegate wait for idle.
        let running_bindable = session_bindable_flags(false, true, false, true);
        assert!(running_bindable);
        assert!(!session_eligible_flags(
            running_bindable,
            true,
            false,
            false,
            Some(LiveStatus::Running)
        ));
        assert!(!session_eligible_flags(
            running_bindable,
            false,
            false,
            false,
            Some(LiveStatus::AwaitingPermission)
        ));

        // Idle saved session is both bindable and eligible.
        assert!(session_eligible_flags(
            running_bindable,
            false,
            false,
            false,
            Some(LiveStatus::Ready)
        ));

        // Archived session is neither bindable nor eligible.
        let archived_bindable = session_bindable_flags(true, true, false, true);
        assert!(!archived_bindable);
        assert!(!session_eligible_flags(
            archived_bindable,
            false,
            false,
            false,
            Some(LiveStatus::Ready)
        ));
    }
}
