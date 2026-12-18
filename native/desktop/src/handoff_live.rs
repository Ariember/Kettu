//! Live session handoff, delegation, and native branch switching state and
//! service responses for GPUI `--live` mode (`sessions.switchAgent`,
//! `sessions.delegateAgents`, `sessions.delegate`, `sessions.branches`,
//! `sessions.switchBranch`).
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

pub(super) const MAX_HANDOFF_TEXT_CHARS: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HandoffTab {
    #[default]
    SwitchAgent,
    Delegate,
    Branches,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HandoffSessionInfo {
    #[serde(default)]
    pub title: Option<String>,
    pub agent_id: String,
    pub agent_name: String,
    pub idle: bool,
    #[serde(default)]
    pub has_background_work: bool,
    #[serde(default)]
    pub rewound: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwitchTarget {
    pub id: String,
    pub name: String,
    pub harness_name: String,
    pub state: String,
    #[serde(default)]
    pub is_current: bool,
}

impl SwitchTarget {
    pub(super) fn selectable(&self) -> bool {
        !self.is_current && matches!(self.state.as_str(), "available" | "unchecked")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SwitchSection {
    pub can_switch: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub targets: Vec<SwitchTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DelegateTarget {
    pub id: String,
    pub name: String,
    pub harness_name: String,
    #[serde(default)]
    pub is_current: bool,
    pub status: String,
    #[serde(default)]
    pub inherited_mode_name: Option<String>,
    #[serde(default)]
    pub inherited_mode_full_access: bool,
}

impl DelegateTarget {
    pub(super) fn selectable(&self) -> bool {
        self.status == "ready"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DelegateSection {
    pub can_delegate: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub targets: Vec<DelegateTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BranchNode {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub turn_count: u32,
    #[serde(default)]
    pub depth: u32,
    #[serde(default)]
    pub is_current: bool,
    #[serde(default)]
    pub on_active_path: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BranchesSection {
    pub supported: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub branch_count: u32,
    #[serde(default)]
    pub nodes: Vec<BranchNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HandoffSnapshot {
    pub version: u32,
    pub session: HandoffSessionInfo,
    pub switch_agent: SwitchSection,
    pub delegate: DelegateSection,
    pub branches: BranchesSection,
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
#[serde(rename_all = "camelCase")]
struct SwitchBranchReply {
    action: String,
    version: u32,
    branch_id: String,
    branches: BranchesSection,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum PushEvent {
    Changed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActionKind {
    SwitchAgent,
    Delegate,
    SwitchBranch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ConfirmPlan {
    SwitchAgent {
        version: u32,
        agent_id: String,
        agent_name: String,
        text: String,
        summarize: bool,
        has_background_work: bool,
    },
    Delegate {
        version: u32,
        agent_id: String,
        agent_name: String,
        text: String,
        inherited_mode_name: Option<String>,
        inherited_mode_full_access: bool,
    },
    SwitchBranch {
        version: u32,
        branch_id: String,
        label: Option<String>,
        preview: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingAction {
    pub token: u32,
    pub kind: ActionKind,
    pub target_agent_id: Option<String>,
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
    SwitchedBranch,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) bound_row: Option<usize>,
    pub(super) bound_session_key: Option<String>,
    pub(super) tab: HandoffTab,
    pub(super) loading: bool,
    inspect_token: Option<u32>,
    dirty: bool,
    pub(super) snapshot: Option<HandoffSnapshot>,
    pub(super) load_error: Option<String>,
    pub(super) selected_switch_agent: Option<String>,
    pub(super) selected_delegate_agent: Option<String>,
    pub(super) summarize: bool,
    pub(super) confirm: Option<ConfirmPlan>,
    pub(super) action_pending: Option<PendingAction>,
    pub(super) action_error: Option<String>,
    pub(super) drafts: BTreeMap<String, String>,
    pub(super) input: Option<Entity<TextareaState>>,
    input_locale_zh: Option<bool>,
    syncing_input: bool,
    subscriptions: Vec<Subscription>,
    pub(super) scroll: ScrollHandle,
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
    }

    pub(super) fn bind_session(&mut self, row: usize, session_key: Option<&str>) -> bool {
        let next_key = session_key.map(str::to_owned);
        if self.bound_row == Some(row) && self.bound_session_key == next_key {
            return false;
        }
        self.reset_row_state();
        self.bound_row = Some(row);
        self.bound_session_key = next_key;
        true
    }

    pub(super) fn current_draft(&self) -> &str {
        self.bound_session_key
            .as_deref()
            .and_then(|key| self.drafts.get(key))
            .map(String::as_str)
            .unwrap_or("")
    }

    pub(super) fn set_draft(&mut self, text: String) {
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
        if let Some(confirm) = &self.confirm {
            let matches_version = match confirm {
                ConfirmPlan::SwitchAgent { version, .. }
                | ConfirmPlan::Delegate { version, .. }
                | ConfirmPlan::SwitchBranch { version, .. } => *version == snap.version,
            };
            if !matches_version {
                self.confirm = None;
            }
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
                ActionKind::SwitchBranch => {
                    match serde_json::from_value::<SwitchBranchReply>(value) {
                        Ok(reply)
                            if reply.action == "switchBranch" && !reply.branch_id.is_empty() =>
                        {
                            self.confirm = None;
                            self.action_error = None;
                            if let Some(snap) = self.snapshot.as_mut() {
                                snap.version = reply.version;
                                snap.branches = reply.branches;
                            } else {
                                self.dirty = true;
                            }
                            Some(ActionOutcome::SwitchedBranch)
                        }
                        _ => {
                            let code = "request_failed".to_owned();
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
                    "conflict" | "session_busy" | "session_closed"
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

pub(super) fn session_eligible(session: &Session) -> bool {
    !session.archived
        && !session.running
        && !session.waiting
        && !session.queue.has_messages()
        && session.session_available()
        && !session.live.is_draft()
        && session.live.session_key().is_some()
        && !matches!(
            session.host_info.status,
            Some(LiveStatus::Starting | LiveStatus::Running | LiveStatus::AwaitingPermission)
        )
}

pub(super) fn error_label(code: &str, t: Theme) -> &'static str {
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
        if !session_eligible(&self.sessions[id]) {
            self.notice(
                t.tr(
                    "Open a saved, idle session before handing off or switching branches.",
                    "请针对已保存且静止的会话执行交接或分支切换。",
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
        self.sync_handoff_input_from_draft(window, cx);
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
        self.ensure_handoff_loaded(window, cx);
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
            if self
                .live_handoff
                .receive_push(id, session_key.as_deref(), result)
            {
                if self.overlay == Some(Overlay::Handoff) && self.live_handoff.needs_inspect() {
                    self.request_handoff_inspect(cx);
                }
                cx.notify();
            }
            return;
        }
        if self.live_handoff.inspect_token == Some(token) {
            if self
                .live_handoff
                .receive_inspect(id, token, session_key.as_deref(), result)
            {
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
                ActionOutcome::SwitchedBranch => {
                    self.sync_live_sessions(cx);
                    self.notice(
                        t.tr("Switched native session branch.", "已切换会话原生分支。"),
                        cx,
                    );
                }
                ActionOutcome::Failed(code) => {
                    if matches!(
                        code.as_str(),
                        "conflict" | "session_busy" | "session_closed"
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
        }
        if !self.services_ready()
            || !session_eligible(&self.sessions[self.active])
            || !self.sessions[self.active].live.current()
        {
            return;
        }
        if self.live_handoff.needs_inspect() {
            self.request_handoff_inspect(cx);
        }
    }

    pub(super) fn request_handoff_inspect(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.active >= self.sessions.len()
            || !session_eligible(&self.sessions[self.active])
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

    pub(super) fn set_handoff_tab(&mut self, tab: HandoffTab, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.tab = tab;
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        cx.notify();
    }

    pub(super) fn select_handoff_agent(&mut self, agent_id: String, cx: &mut Context<Self>) {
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

    pub(super) fn toggle_handoff_summarize(&mut self, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.summarize = !self.live_handoff.summarize;
        self.live_handoff.confirm = None;
        cx.notify();
    }

    pub(super) fn copy_composer_draft_into_handoff(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = self.composer.value(cx);
        if draft.trim().is_empty() {
            return;
        }
        self.live_handoff.set_draft(draft);
        self.sync_handoff_input_from_draft(window, cx);
        self.live_handoff.action_error = None;
        cx.notify();
    }

    pub(super) fn preview_handoff_action(&mut self, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        let Some(snap) = self.live_handoff.snapshot.clone() else {
            return;
        };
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
        match self.live_handoff.tab {
            HandoffTab::SwitchAgent => {
                if !snap.switch_agent.can_switch {
                    self.live_handoff.action_error = Some("operation_restricted".into());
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
                self.live_handoff.action_error = None;
                self.live_handoff.confirm = Some(ConfirmPlan::SwitchAgent {
                    version: snap.version,
                    agent_id: target.id.clone(),
                    agent_name: target.name.clone(),
                    text,
                    summarize: self.live_handoff.summarize,
                    has_background_work: snap.session.has_background_work,
                });
            }
            HandoffTab::Delegate => {
                if !snap.delegate.can_delegate {
                    self.live_handoff.action_error = Some("operation_restricted".into());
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
                self.live_handoff.action_error = None;
                self.live_handoff.confirm = Some(ConfirmPlan::Delegate {
                    version: snap.version,
                    agent_id: target.id.clone(),
                    agent_name: target.name.clone(),
                    text,
                    inherited_mode_name: target.inherited_mode_name.clone(),
                    inherited_mode_full_access: target.inherited_mode_full_access,
                });
            }
            HandoffTab::Branches => {}
        }
        cx.notify();
    }

    pub(super) fn preview_branch_switch(&mut self, branch_id: String, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        let Some(snap) = self.live_handoff.snapshot.as_ref() else {
            return;
        };
        if !snap.branches.supported || !snap.session.idle || snap.session.rewound {
            self.live_handoff.action_error = Some("operation_restricted".into());
            cx.notify();
            return;
        }
        let Some(node) = snap
            .branches
            .nodes
            .iter()
            .find(|n| n.id == branch_id && !n.is_current)
        else {
            return;
        };
        self.live_handoff.action_error = None;
        self.live_handoff.confirm = Some(ConfirmPlan::SwitchBranch {
            version: snap.version,
            branch_id: node.id.clone(),
            label: node.label.clone(),
            preview: node.preview.clone(),
        });
        cx.notify();
    }

    pub(super) fn cancel_handoff_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        cx.notify();
    }

    pub(super) fn confirm_handoff_action(&mut self, cx: &mut Context<Self>) {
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
        let (kind, target_agent_id, payload) = match plan {
            ConfirmPlan::SwitchAgent {
                version,
                agent_id,
                text,
                summarize,
                ..
            } => (
                ActionKind::SwitchAgent,
                Some(agent_id.clone()),
                json!({
                    "action": "switchAgent",
                    "version": version,
                    "agentId": agent_id,
                    "text": text,
                    "summarize": summarize,
                    "confirmed": true,
                }),
            ),
            ConfirmPlan::Delegate {
                version,
                agent_id,
                text,
                ..
            } => (
                ActionKind::Delegate,
                Some(agent_id.clone()),
                json!({
                    "action": "delegate",
                    "version": version,
                    "agentId": agent_id,
                    "text": text,
                    "confirmed": true,
                }),
            ),
            ConfirmPlan::SwitchBranch {
                version, branch_id, ..
            } => (
                ActionKind::SwitchBranch,
                None,
                json!({
                    "action": "switchBranch",
                    "version": version,
                    "branchId": branch_id,
                    "confirmed": true,
                }),
            ),
        };
        let Some(token) = self.send_service("handoff", self.active, payload, cx) else {
            self.live_handoff.action_error = Some("disconnected".into());
            cx.notify();
            return;
        };
        self.live_handoff.action_pending = Some(PendingAction {
            token,
            kind,
            target_agent_id,
        });
        self.live_handoff.action_error = None;
        cx.notify();
    }

    pub(super) fn is_handoff_composing(&self, cx: &Context<Self>) -> bool {
        self.live_handoff
            .input
            .as_ref()
            .is_some_and(|ent| ent.read(cx).is_composing())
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
        state.confirm = Some(ConfirmPlan::SwitchAgent {
            version: 2,
            agent_id: "codex".into(),
            agent_name: "Codex".into(),
            text: "Continue auth refactor".into(),
            summarize: false,
            has_background_work: false,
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

        state.confirm = Some(ConfirmPlan::Delegate {
            version: 5,
            agent_id: "codex".into(),
            agent_name: "Codex".into(),
            text: "Hand off message".into(),
            inherited_mode_name: Some("Workspace write".into()),
            inherited_mode_full_access: false,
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
}
