//! Manual cross-host delegation state, host/project/agent discovery, opt-in
//! editable context review, and GPUI form rendering (mirrors upstream
//! `cross-host-delegation.ts`, `cross-host-delegate-dialog.tsx`, and
//! `cross-host-delegation-tracker.ts`).
use std::collections::BTreeMap;

use gpui::{
    AppContext as _, Context, Div, Entity, FontWeight, MouseButton, Role, Stateful, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    ActionKind, CrossHostMenuState, HandoffSnapshot, HandoffTab, MAX_HANDOFF_TEXT_CHARS,
    PendingAction, error_label, session_bindable,
};
use crate::{
    Workbench,
    actions::Overlay,
    host::live,
    hosts_live::StopReason,
    sidebar::agent_mark_color,
    ui::{Theme, col, icon, row},
};

const MAX_CROSS_HOST_CONTEXT_CHARS: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DelegateScope {
    #[default]
    Local,
    CrossHost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CrossHostPermissionMode {
    #[default]
    Default,
    FullAccess,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CrossHostTarget {
    pub host_id: String,
    pub name: String,
    #[serde(default)]
    pub platform: String,
    pub availability: String,
    #[serde(default)]
    pub selectable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CrossHostProject {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub missing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CrossHostAgent {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub harness_name: String,
    pub state: String,
    #[serde(default)]
    pub selectable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CrossHostSection {
    #[serde(default)]
    pub can_delegate: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub hosts: Vec<CrossHostTarget>,
    #[serde(default)]
    pub context_preview: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CrossHostTargetReply {
    pub action: String,
    pub host_id: String,
    #[serde(default)]
    pub projects: Vec<CrossHostProject>,
    #[serde(default)]
    pub agents: Vec<CrossHostAgent>,
    #[serde(default)]
    pub default_agent_id: Option<String>,
    #[serde(default)]
    pub load_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CrossHostDelegateReply {
    pub action: String,
    pub delegation_id: String,
    pub target_host_id: String,
    pub target_host_name: String,
    pub target_session_id: String,
    pub target_agent_id: String,
    pub target_title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DispatchedOutcome {
    pub target_host_id: String,
    pub target_host_name: String,
    pub target_session_id: String,
    pub target_title: String,
}

#[derive(Default)]
pub(super) struct CrossHostState {
    pub scope: DelegateScope,
    pub selected_host_id: Option<String>,
    pub target_loading: bool,
    pub target_token: Option<u32>,
    pub loaded_host_id: Option<String>,
    pub target_projects: Vec<CrossHostProject>,
    pub target_agents: Vec<CrossHostAgent>,
    pub target_error: Option<String>,
    /// `None` = auto-pick first usable project (or no project); `Some(None)` = explicit No project;
    /// `Some(Some(path))` = explicit project path.
    pub selected_project: Option<Option<String>>,
    pub selected_agent_id: Option<String>,
    pub permission_mode: CrossHostPermissionMode,
    pub permission_mode_touched: bool,
    pub use_worktree: bool,
    pub include_context: bool,
    pub context_touched: bool,
    pub context_drafts: BTreeMap<String, String>,
    pub context_input: Option<Entity<TextareaState>>,
    context_locale_zh: Option<bool>,
    syncing_context: bool,
    subscriptions: Vec<Subscription>,
    pub last_dispatched: Option<DispatchedOutcome>,
}

impl CrossHostState {
    pub(super) fn reset_row_state(&mut self) {
        self.selected_host_id = None;
        self.target_loading = false;
        self.target_token = None;
        self.loaded_host_id = None;
        self.target_projects.clear();
        self.target_agents.clear();
        self.target_error = None;
        self.selected_project = None;
        self.selected_agent_id = None;
        self.permission_mode = CrossHostPermissionMode::Default;
        self.permission_mode_touched = false;
        self.use_worktree = false;
        self.include_context = false;
        self.context_touched = false;
    }

    pub(super) fn current_context<'a>(&'a self, session_key: Option<&str>) -> &'a str {
        session_key
            .and_then(|key| self.context_drafts.get(key))
            .map(String::as_str)
            .unwrap_or("")
    }

    pub(super) fn set_context(&mut self, session_key: Option<&str>, text: String) {
        if let Some(key) = session_key {
            if text.is_empty() {
                self.context_drafts.remove(key);
            } else {
                self.context_drafts.insert(key.to_owned(), text);
            }
        }
    }

    pub(super) fn clear_context(&mut self, session_key: Option<&str>) {
        if let Some(key) = session_key {
            self.context_drafts.remove(key);
        }
        self.include_context = false;
        self.context_touched = false;
    }

    pub(super) fn reconcile_hosts(&mut self, section: &CrossHostSection) -> Option<String> {
        let keep = self.selected_host_id.as_deref().is_some_and(|id| {
            section
                .hosts
                .iter()
                .any(|h| h.host_id == id && h.selectable)
        });
        if !keep {
            let next = section
                .hosts
                .iter()
                .find(|h| h.selectable)
                .map(|h| h.host_id.clone());
            if next != self.selected_host_id {
                self.selected_host_id = next;
                self.clear_target_data();
            }
        }
        self.selected_host_id.clone()
    }

    pub(super) fn clear_target_data(&mut self) {
        self.target_loading = false;
        self.target_token = None;
        self.loaded_host_id = None;
        self.target_projects.clear();
        self.target_agents.clear();
        self.target_error = None;
        self.selected_project = None;
        self.selected_agent_id = None;
    }

    pub(super) fn needs_target_fetch(&self) -> bool {
        let Some(host_id) = self.selected_host_id.as_deref() else {
            return false;
        };
        !self.target_loading
            && self.loaded_host_id.as_deref() != Some(host_id)
            && self.target_error.is_none()
    }

    pub(super) fn receive_target_data(
        &mut self,
        token: u32,
        result: Result<Value, String>,
    ) -> bool {
        if self.target_token != Some(token) {
            return false;
        }
        self.target_token = None;
        self.target_loading = false;
        match result {
            Ok(value) => match serde_json::from_value::<CrossHostTargetReply>(value) {
                Ok(reply)
                    if reply.action == "crossHostTarget"
                        && self.selected_host_id.as_deref() == Some(reply.host_id.as_str()) =>
                {
                    self.loaded_host_id = Some(reply.host_id);
                    self.target_projects = reply.projects;
                    self.target_agents = reply.agents;
                    self.target_error = reply.load_error;
                    // Reconcile project selection.
                    let project_valid = match &self.selected_project {
                        Some(None) => true,
                        Some(Some(path)) => self
                            .target_projects
                            .iter()
                            .any(|p| p.path == *path && !p.missing),
                        None => false,
                    };
                    if !project_valid {
                        let first_usable = self
                            .target_projects
                            .iter()
                            .find(|p| !p.missing)
                            .map(|p| p.path.clone());
                        self.selected_project = Some(first_usable);
                    }
                    // Reconcile agent selection.
                    let agent_valid = self.selected_agent_id.as_deref().is_some_and(|id| {
                        self.target_agents
                            .iter()
                            .any(|a| a.id == id && a.selectable)
                    });
                    if !agent_valid {
                        self.selected_agent_id = reply
                            .default_agent_id
                            .filter(|id| {
                                self.target_agents
                                    .iter()
                                    .any(|a| a.id == *id && a.selectable)
                            })
                            .or_else(|| {
                                self.target_agents
                                    .iter()
                                    .find(|a| a.selectable)
                                    .map(|a| a.id.clone())
                            });
                    }
                }
                _ => {
                    self.target_error = Some("request_failed".into());
                }
            },
            Err(code) => {
                self.target_error = Some(if code.trim().is_empty() {
                    "request_failed".into()
                } else {
                    code
                });
            }
        }
        true
    }

    pub(super) fn effective_project_path(&self) -> Option<&str> {
        match &self.selected_project {
            Some(Some(path)) => self
                .target_projects
                .iter()
                .find(|p| p.path == *path && !p.missing)
                .map(|p| p.path.as_str()),
            Some(None) => None,
            None => self
                .target_projects
                .iter()
                .find(|p| !p.missing)
                .map(|p| p.path.as_str()),
        }
    }

    pub(super) fn effective_agent(&self) -> Option<&CrossHostAgent> {
        if let Some(id) = self.selected_agent_id.as_deref()
            && let Some(found) = self
                .target_agents
                .iter()
                .find(|a| a.id == id && a.selectable)
        {
            return Some(found);
        }
        self.target_agents.iter().find(|a| a.selectable)
    }
}

impl Workbench {
    /// Computes visibility and online availability for the Composer `+` menu's
    /// "Delegate to another computer…" entry (mirrors upstream `crossHostMenuState`).
    pub(crate) fn cross_host_delegation_menu_state(&self, id: usize) -> CrossHostMenuState {
        if self.live.is_none() || self.is_remote_workspace() {
            return CrossHostMenuState::default();
        }
        let Some(session) = self.sessions.get(id) else {
            return CrossHostMenuState::default();
        };
        if session.is_draft()
            || session.archived
            || session.live.is_child()
            || session.live.session_key().is_none()
        {
            return CrossHostMenuState::default();
        }

        let (total_count, online_count) = if self.live_handoff.bound_row == Some(id)
            && let Some(snap) = &self.live_handoff.snapshot
            && !snap.cross_host.hosts.is_empty()
        {
            if self.live_account_loaded() && !self.live_account_signed_in() {
                (0, 0)
            } else {
                let total = snap.cross_host.hosts.len();
                let online = snap
                    .cross_host
                    .hosts
                    .iter()
                    .filter(|h| h.selectable)
                    .count();
                (total, online)
            }
        } else if self.live_account_signed_in()
            && let Some(hosts_snap) = &self.live_hosts.snapshot
        {
            let paired: Vec<_> = hosts_snap
                .hosts
                .iter()
                .filter(|h| !h.is_removed() && h.stop_reason != Some(StopReason::OtherAccount))
                .collect();
            let total = paired.len();
            let online = paired.iter().filter(|h| h.online).count();
            (total, online)
        } else {
            (0, 0)
        };

        if total_count == 0 {
            return CrossHostMenuState::default();
        }
        CrossHostMenuState {
            visible: true,
            disabled: online_count == 0,
            all_offline: online_count == 0,
            online_count,
        }
    }

    /// Opens the Handoff dialog directly on Delegate -> Another computer (Cross-host delegation),
    /// pre-filling the task draft from the composer when the handoff draft is empty.
    pub(crate) fn open_cross_host_delegation(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live.is_none() || self.is_remote_workspace() {
            self.notice(
                t.tr(
                    "Cross-host delegation is only available from the main local window.",
                    "跨主机派发仅在本机主窗口连接本地服务时可用。",
                ),
                cx,
            );
            return;
        }
        if id >= self.sessions.len() {
            return;
        }
        if self.sessions[id].is_draft()
            || self.sessions[id].archived
            || self.sessions[id].live.session_key().is_none()
        {
            self.notice(
                t.tr(
                    "Open a saved, active session before delegating to another computer.",
                    "请先打开已保存且未归档的会话后再派发到其他电脑。",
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
        self.live_handoff.cross_host.scope = DelegateScope::CrossHost;
        let origin_full_access =
            self.sessions[self.active].host_info.effective_mode_look() == live::ModeLook::Full;
        self.live_handoff.cross_host.permission_mode = if origin_full_access {
            CrossHostPermissionMode::FullAccess
        } else {
            CrossHostPermissionMode::Default
        };
        self.live_handoff.cross_host.permission_mode_touched = false;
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

    pub(super) fn ensure_cross_host_context_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let placeholder = t.tr(
            "Add any background context the remote agent needs…",
            "补充远程智能体需要的背景信息…",
        );
        if self.live_handoff.cross_host.context_input.is_none() {
            let ent = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 6)
                    .placeholder(placeholder)
            });
            let sub = cx.subscribe_in(&ent, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && !this.live_handoff.cross_host.syncing_context
                {
                    let value = state.read(cx).value().to_string();
                    let key = this.live_handoff.bound_session_key.clone();
                    this.live_handoff.cross_host.context_touched = true;
                    this.live_handoff
                        .cross_host
                        .set_context(key.as_deref(), value);
                    cx.notify();
                }
            });
            self.live_handoff.cross_host.subscriptions.push(sub);
            self.live_handoff.cross_host.context_input = Some(ent);
            self.live_handoff.cross_host.context_locale_zh = Some(t.zh);
        } else if self.live_handoff.cross_host.context_locale_zh != Some(t.zh) {
            self.live_handoff.cross_host.context_locale_zh = Some(t.zh);
            if let Some(ent) = self.live_handoff.cross_host.context_input.clone() {
                ent.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
            }
        }
    }

    pub(super) fn sync_cross_host_context_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = self.live_handoff.bound_session_key.clone();
        let text = self
            .live_handoff
            .cross_host
            .current_context(key.as_deref())
            .to_owned();
        if let Some(ent) = self.live_handoff.cross_host.context_input.clone() {
            self.live_handoff.cross_host.syncing_context = true;
            ent.update(cx, |s, cx| s.set_value(text, window, cx));
            self.live_handoff.cross_host.syncing_context = false;
        }
    }

    pub(super) fn set_delegate_scope(&mut self, scope: DelegateScope, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.cross_host.scope = scope;
        self.live_handoff.confirm = None;
        self.live_handoff.action_error = None;
        if scope == DelegateScope::CrossHost {
            if !self.live_handoff.cross_host.permission_mode_touched
                && let Some(session) = self.sessions.get(self.active)
            {
                self.live_handoff.cross_host.permission_mode =
                    if session.host_info.effective_mode_look() == live::ModeLook::Full {
                        CrossHostPermissionMode::FullAccess
                    } else {
                        CrossHostPermissionMode::Default
                    };
            }
            self.maybe_fetch_cross_host_target(cx);
        }
        cx.notify();
    }

    pub(super) fn select_cross_host(&mut self, host_id: String, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        if self.live_handoff.cross_host.selected_host_id.as_deref() == Some(host_id.as_str()) {
            return;
        }
        self.live_handoff.cross_host.selected_host_id = Some(host_id);
        self.live_handoff.cross_host.clear_target_data();
        self.live_handoff.action_error = None;
        self.request_cross_host_target(cx);
        cx.notify();
    }

    pub(super) fn select_cross_host_project(
        &mut self,
        project_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.cross_host.selected_project = Some(project_path);
        self.live_handoff.action_error = None;
        cx.notify();
    }

    pub(super) fn select_cross_host_agent(&mut self, agent_id: String, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.cross_host.selected_agent_id = Some(agent_id);
        self.live_handoff.action_error = None;
        cx.notify();
    }

    pub(super) fn set_cross_host_permission_mode(
        &mut self,
        mode: CrossHostPermissionMode,
        cx: &mut Context<Self>,
    ) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.cross_host.permission_mode = mode;
        self.live_handoff.cross_host.permission_mode_touched = true;
        cx.notify();
    }

    pub(super) fn toggle_cross_host_worktree(&mut self, cx: &mut Context<Self>) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        self.live_handoff.cross_host.use_worktree = !self.live_handoff.cross_host.use_worktree;
        cx.notify();
    }

    pub(super) fn toggle_cross_host_context(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_handoff.action_pending.is_some() {
            return;
        }
        let next = !self.live_handoff.cross_host.include_context;
        self.live_handoff.cross_host.include_context = next;
        if next && !self.live_handoff.cross_host.context_touched {
            let key = self.live_handoff.bound_session_key.clone();
            let current = self
                .live_handoff
                .cross_host
                .current_context(key.as_deref())
                .to_owned();
            if current.is_empty()
                && let Some(preview) = self
                    .live_handoff
                    .snapshot
                    .as_ref()
                    .map(|s| s.cross_host.context_preview.clone())
                && !preview.is_empty()
            {
                self.live_handoff
                    .cross_host
                    .set_context(key.as_deref(), preview);
                self.sync_cross_host_context_input(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn maybe_fetch_cross_host_target(&mut self, cx: &mut Context<Self>) {
        if self.live_handoff.tab != HandoffTab::Delegate
            || self.live_handoff.cross_host.scope != DelegateScope::CrossHost
        {
            return;
        }
        if self.live_handoff.cross_host.needs_target_fetch() {
            self.request_cross_host_target(cx);
        }
    }

    pub(super) fn request_cross_host_target(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.active >= self.sessions.len() {
            return;
        }
        let Some(host_id) = self.live_handoff.cross_host.selected_host_id.clone() else {
            return;
        };
        if let Some(token) = self.send_service(
            "handoff",
            self.active,
            json!({
                "action": "crossHostTarget",
                "hostId": host_id,
            }),
            cx,
        ) {
            self.live_handoff.cross_host.target_loading = true;
            self.live_handoff.cross_host.target_token = Some(token);
            self.live_handoff.cross_host.target_error = None;
            cx.notify();
        }
    }

    pub(super) fn submit_cross_host_delegation(&mut self, cx: &mut Context<Self>) {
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
        if !session_bindable(&self.sessions[self.active])
            || !self.sessions[self.active].live.current()
        {
            self.live_handoff.action_error = Some("session_closed".into());
            cx.notify();
            return;
        }
        let Some(snap) = self.live_handoff.snapshot.as_ref() else {
            return;
        };
        let task_text = self.live_handoff.current_draft().to_owned();
        if task_text.trim().is_empty() {
            self.live_handoff.action_error = Some("empty_text".into());
            cx.notify();
            return;
        }
        if task_text.chars().count() > MAX_HANDOFF_TEXT_CHARS {
            self.live_handoff.action_error = Some("text_too_long".into());
            cx.notify();
            return;
        }
        let Some(host_id) = self.live_handoff.cross_host.selected_host_id.clone() else {
            self.live_handoff.action_error = Some("agent_unavailable".into());
            cx.notify();
            return;
        };
        let Some(agent) = self.live_handoff.cross_host.effective_agent().cloned() else {
            self.live_handoff.action_error = Some("agent_unavailable".into());
            cx.notify();
            return;
        };
        let project_path = self
            .live_handoff
            .cross_host
            .effective_project_path()
            .map(str::to_owned);
        let include_context = self.live_handoff.cross_host.include_context;
        let context_text = if include_context {
            let key = self.live_handoff.bound_session_key.as_deref();
            let raw = self.live_handoff.cross_host.current_context(key);
            if raw.chars().count() > MAX_CROSS_HOST_CONTEXT_CHARS {
                self.live_handoff.action_error = Some("text_too_long".into());
                cx.notify();
                return;
            }
            raw.to_owned()
        } else {
            String::new()
        };
        let mode = match self.live_handoff.cross_host.permission_mode {
            CrossHostPermissionMode::Default => "default",
            CrossHostPermissionMode::FullAccess => "full-access",
        };
        let worktree = self.live_handoff.cross_host.use_worktree && project_path.is_some();

        let payload = json!({
            "action": "crossHostDelegate",
            "version": snap.version,
            "targetHostId": host_id,
            "targetProjectPath": project_path,
            "targetAgentId": agent.id,
            "taskText": task_text,
            "includeContext": include_context,
            "contextText": context_text,
            "mode": mode,
            "worktree": worktree,
            "confirmed": true,
        });
        let Some(token) = self.send_service("handoff", self.active, payload, cx) else {
            self.live_handoff.action_error = Some("disconnected".into());
            cx.notify();
            return;
        };
        self.live_handoff.action_pending = Some(PendingAction {
            token,
            kind: ActionKind::CrossHostDelegate,
            target_agent_id: Some(agent.id),
        });
        self.live_handoff.action_error = None;
        cx.notify();
    }

    pub(super) fn is_cross_host_context_composing(&self, cx: &Context<Self>) -> bool {
        self.live_handoff
            .cross_host
            .context_input
            .as_ref()
            .is_some_and(|ent| ent.read(cx).is_composing())
    }
}

pub(super) fn render_cross_host_panel(
    this: &Workbench,
    snap: &HandoffSnapshot,
    narrow: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let ch = &this.live_handoff.cross_host;
    let busy = this.live_handoff.action_pending.is_some();
    let mut wrap = col().w_full().gap(px(10.));

    wrap = wrap.child(
        div()
            .text_size(px(t.ui - 1.))
            .text_color(t.c("text-tertiary"))
            .child(t.tr(
                "Starts a visible session on a paired computer. Its result or failure comes back to this session.",
                "在已配对的另一台电脑上启动可见的新会话，完成后结果或失败会回到当前会话。",
            )),
    );

    if let Some(last) = &ch.last_dispatched {
        let host_id = last.target_host_id.clone();
        let session_id = last.target_session_id.clone();
        let open_label = if t.zh {
            format!("在 {} 打开", last.target_host_name)
        } else {
            format!("Open on {}", last.target_host_name)
        };
        let summary = if t.zh {
            format!("已派发到 {}：{}", last.target_host_name, last.target_title)
        } else {
            format!(
                "Delegated to {}: {}",
                last.target_host_name, last.target_title
            )
        };
        wrap = wrap.child(
            row()
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .gap(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-default"))
                .child(icon("CheckmarkCircle02Icon", 14., t.c("success")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("text-primary"))
                        .child(summary),
                )
                .child(
                    row()
                        .id("cross-host-open-last")
                        .role(Role::Button)
                        .h(px(24.))
                        .px(px(8.))
                        .gap(px(4.))
                        .rounded(px(6.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(t.ui - 1.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dismiss(window, cx);
                            this.open_workspace_target(
                                host_id.clone(),
                                "sessions".into(),
                                session_id.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child(open_label)
                        .child(icon("ArrowUpRight01Icon", 12., t.c("text-secondary"))),
                ),
        );
    }

    if snap.cross_host.hosts.is_empty() {
        let msg = match snap.cross_host.reason.as_deref() {
            Some("nested_session") => t.tr(
                "Child sessions cannot delegate across computers. Open the top-level session instead.",
                "子会话不支持跨主机派发，请返回顶层会话发起派发。",
            ),
            Some("not_user_session") => t.tr(
                "Only user sessions can manually delegate to another computer.",
                "仅用户会话支持手动跨主机派发。",
            ),
            Some("rewound") => t.tr(
                "Resolve the pending rewind before delegating to another computer.",
                "请先处理会话回退后再跨主机派发。",
            ),
            _ => t.tr(
                "No paired computers are available. Pair another computer in Settings → Computers first.",
                "暂无已配对的其他电脑。请先在“设置 → 电脑”中完成配对。",
            ),
        };
        return wrap.child(empty_box(msg, t));
    }

    // 1. Target paired computer picker.
    let mut host_list = col().w_full().gap(px(4.));
    for (idx, host) in snap.cross_host.hosts.iter().enumerate() {
        host_list = host_list.child(render_host_row(ch, host, idx, busy, t, cx));
    }
    wrap = wrap.child(section_block(
        t.tr("Target computer", "目标电脑"),
        None,
        host_list,
        t,
    ));

    let selected_host = ch.selected_host_id.as_deref().and_then(|id| {
        snap.cross_host
            .hosts
            .iter()
            .find(|h| h.host_id == id && h.selectable)
    });

    let Some(selected_host) = selected_host else {
        return wrap.child(empty_box(
            t.tr(
                "No paired computers are currently online.",
                "暂无在线的已配对电脑。",
            ),
            t,
        ));
    };

    // 2. Target project picker.
    let loading_badge = ch.target_loading.then(|| t.tr("Refreshing…", "正在刷新…"));
    let mut project_section = col().w_full().gap(px(4.));
    if let Some(err) = ch.target_error.as_deref() {
        project_section = project_section.child(
            row()
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .gap(px(8.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("danger"))
                .child(icon("Alert02Icon", 13.5, t.c("danger")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("danger"))
                        .child(error_label(err, t)),
                )
                .child(
                    row()
                        .id("cross-host-target-retry")
                        .role(Role::Button)
                        .h(px(22.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("text-primary"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_cross_host_target(cx);
                        }))
                        .child(t.tr("Retry", "重试")),
                ),
        );
    }

    let effective_project = ch.effective_project_path();
    for (idx, project) in ch.target_projects.iter().enumerate() {
        let selected = effective_project == Some(project.path.as_str());
        project_section =
            project_section.child(render_project_row(project, idx, selected, busy, t, cx));
    }
    let no_project_selected = effective_project.is_none();
    project_section = project_section.child(
        row()
            .id("cross-host-project-none")
            .role(Role::RadioButton)
            .aria_label(t.tr("No project", "无项目"))
            .aria_toggled(no_project_selected.into())
            .w_full()
            .min_h(px(34.))
            .px(px(10.))
            .py(px(5.))
            .gap(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(if no_project_selected {
                t.c("control-on")
            } else {
                t.c("border-subtle")
            })
            .bg(if no_project_selected {
                t.c("bg-selected")
            } else {
                t.c("bg-surface")
            })
            .when(!busy, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.select_cross_host_project(None, cx);
                    }))
            })
            .child(icon("Folder01Icon", 14.5, t.c("text-tertiary")))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(t.tr("No project", "无项目")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Start in a temporary workspace on that computer",
                                "在目标电脑的临时工作区中启动",
                            )),
                    ),
            )
            .when(no_project_selected, |d| {
                d.child(icon("Tick02Icon", 14., t.c("control-on")))
            }),
    );
    wrap = wrap.child(section_block(
        t.tr("Target project", "目标项目"),
        loading_badge,
        project_section,
        t,
    ));

    // 3. Target agent picker.
    let effective_agent_id = ch.effective_agent().map(|a| a.id.as_str());
    let agent_body = if ch.target_agents.is_empty() {
        let msg = if ch.target_loading {
            t.tr("Loading available agents…", "正在加载目标电脑上的智能体…")
                .to_owned()
        } else if t.zh {
            format!("{} 上暂无可用的已安装智能体", selected_host.name)
        } else {
            format!("No available agents installed on {}", selected_host.name)
        };
        col().w_full().child(
            div()
                .w_full()
                .px(px(12.))
                .py(px(12.))
                .rounded(px(8.))
                .bg(t.c("bg-subtle"))
                .text_center()
                .text_size(px(t.ui - 1.))
                .text_color(t.c("text-tertiary"))
                .child(msg),
        )
    } else {
        let mut list = col().w_full().gap(px(4.));
        for (idx, agent) in ch.target_agents.iter().enumerate() {
            let selected = effective_agent_id == Some(agent.id.as_str());
            list = list.child(render_remote_agent_row(agent, idx, selected, busy, t, cx));
        }
        list
    };
    wrap = wrap.child(section_block(
        t.tr("Target agent", "目标智能体"),
        None,
        agent_body,
        t,
    ));

    // 4. Task editor & opt-in context review.
    let has_composer_draft = this.live_handoff.current_draft().trim().is_empty()
        && !this.composer.value(cx).trim().is_empty();
    let mut task_section = col().w_full().gap(px(6.)).child(
        row()
            .w_full()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("Task to send", "要发送的任务")),
            )
            .when(has_composer_draft, |r| {
                r.child(
                    row()
                        .id("cross-host-use-composer-draft")
                        .role(Role::Button)
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .bg(t.c("bg-surface"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("text-primary"))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.copy_composer_draft_into_handoff(window, cx);
                        }))
                        .child(t.tr("Use composer draft", "载入输入框草稿")),
                )
            }),
    );

    if let Some(ent) = this.live_handoff.input.as_ref() {
        task_section = task_section.child(
            col()
                .w_full()
                .min_h(px(76.))
                .p(px(6.))
                .rounded(px(8.))
                .bg(t.c("bg-app"))
                .border_1()
                .border_color(t.c("border-default"))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Textarea::new(ent)
                        .appearance(false)
                        .bordered(false)
                        .h(px(68.))
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-ink")),
                ),
        );
    }

    let include_context = ch.include_context;
    task_section = task_section.child(
        row()
            .id("cross-host-include-context")
            .role(Role::CheckBox)
            .aria_label(t.tr("Include context from this session", "附带当前会话上下文"))
            .aria_toggled(include_context.into())
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .gap(px(8.))
            .rounded(px(8.))
            .when(!busy, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_cross_host_context(window, cx);
                    }))
            })
            .child(icon(
                if include_context {
                    "CheckmarkCircle02Icon"
                } else {
                    "InformationCircleIcon"
                },
                14.5,
                if include_context {
                    t.c("control-on")
                } else {
                    t.c("text-tertiary")
                },
            ))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(t.ui - 0.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Include context from this session", "附带当前会话上下文")),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr(
                                "Review and edit before sending; nothing is shared unless checked.",
                                "发送前可审阅并自由编辑；未勾选时不会发送会话历史。",
                            )),
                    ),
            ),
    );

    if include_context && let Some(ctx_ent) = ch.context_input.as_ref() {
        task_section = task_section.child(
            col()
                .w_full()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Context to send (editable)", "将发送的上下文（可编辑）")),
                )
                .child(
                    col()
                        .w_full()
                        .min_h(px(76.))
                        .p(px(6.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Textarea::new(ctx_ent)
                                .appearance(false)
                                .bordered(false)
                                .h(px(68.))
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-ink")),
                        ),
                ),
        );
    }
    wrap = wrap.child(task_section);

    // 5. Permission mode & optional isolated Git worktree.
    let perm_cards = [
        (
            CrossHostPermissionMode::Default,
            "cross-host-perm-default",
            t.tr("Target default", "目标电脑默认").to_owned(),
            if t.zh {
                format!("使用 {} 上的默认权限设置", selected_host.name)
            } else {
                format!("Use {}'s default permission setting", selected_host.name)
            },
        ),
        (
            CrossHostPermissionMode::FullAccess,
            "cross-host-perm-full",
            t.tr("Full access", "完全访问").to_owned(),
            t.tr(
                "Run without asking for approvals",
                "自动放行所有操作，无需审批",
            )
            .to_owned(),
        ),
    ];

    let mut perm_group = if narrow {
        col().w_full().gap(px(5.))
    } else {
        row().w_full().gap(px(6.))
    };
    for (mode_opt, id, title, hint) in perm_cards {
        let selected = ch.permission_mode == mode_opt;
        perm_group = perm_group.child(
            row()
                .id(id)
                .role(Role::RadioButton)
                .aria_label(title.clone())
                .aria_toggled(selected.into())
                .flex_1()
                .min_w_0()
                .min_h(px(40.))
                .px(px(10.))
                .py(px(6.))
                .gap(px(6.))
                .rounded(px(8.))
                .border_1()
                .border_color(if selected {
                    t.c("control-on")
                } else {
                    t.c("border-subtle")
                })
                .bg(if selected {
                    t.c("bg-selected")
                } else {
                    t.c("bg-surface")
                })
                .when(!busy, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_cross_host_permission_mode(mode_opt, cx);
                        }))
                })
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if mode_opt == CrossHostPermissionMode::FullAccess {
                                    t.c("danger")
                                } else {
                                    t.c("text-primary")
                                })
                                .child(title),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-tertiary"))
                                .child(hint),
                        ),
                )
                .when(selected, |d| {
                    d.child(icon("Tick02Icon", 14., t.c("control-on")))
                }),
        );
    }

    let mut options_col = col().w_full().gap(px(6.)).child(perm_group);
    if effective_project.is_some() {
        let wt = ch.use_worktree;
        options_col = options_col.child(
            row()
                .id("cross-host-worktree-toggle")
                .role(Role::CheckBox)
                .aria_label(t.tr(
                    "Start in a separate Git worktree",
                    "在独立 Git Worktree 中启动",
                ))
                .aria_toggled(wt.into())
                .w_full()
                .px(px(8.))
                .py(px(5.))
                .gap(px(8.))
                .rounded(px(8.))
                .when(!busy, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_cross_host_worktree(cx);
                        }))
                })
                .child(icon(
                    if wt {
                        "CheckmarkCircle02Icon"
                    } else {
                        "GitBranchIcon"
                    },
                    14.,
                    if wt {
                        t.c("control-on")
                    } else {
                        t.c("text-tertiary")
                    },
                ))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(t.tr(
                                    "Start in a separate Git worktree",
                                    "在独立 Git Worktree 中启动",
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-tertiary"))
                                .child(t.tr(
                                    "Isolate edits on a new branch without touching the main checkout.",
                                    "在新分支中隔离修改，不影响主工作区。",
                                )),
                        ),
                ),
        );
    }

    wrap = wrap.child(section_block(
        t.tr("Permission mode", "权限模式"),
        None,
        options_col,
        t,
    ));

    // 6. Single explicit submit button (no second extra confirmation step).
    let can_submit = !busy
        && snap.cross_host.can_delegate
        && selected_host.selectable
        && ch.effective_agent().is_some()
        && !this.live_handoff.current_draft().trim().is_empty();
    let submitting = matches!(
        this.live_handoff.action_pending.as_ref(),
        Some(p) if p.kind == ActionKind::CrossHostDelegate
    );
    let cta_label = if submitting {
        t.tr("Delegating…", "正在派发…").to_owned()
    } else if t.zh {
        format!("派发到 {}", selected_host.name)
    } else {
        format!("Delegate to {}", selected_host.name)
    };

    wrap.child(
        row().w_full().pt(px(2.)).justify_end().gap(px(8.)).child(
            row()
                .id("cross-host-submit-btn")
                .role(Role::Button)
                .aria_label(cta_label.clone())
                .h(px(30.))
                .px(px(14.))
                .rounded(px(7.))
                .flex_shrink_0()
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(t.ui - 0.5))
                .bg(t.c("control-on"))
                .border_1()
                .border_color(t.c("control-on"))
                .text_color(t.c("hud-ink"))
                .when(!can_submit, |d| d.opacity(0.45))
                .when(can_submit, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit_cross_host_delegation(cx);
                        }))
                })
                .child(cta_label),
        ),
    )
}

fn section_block(
    label: &'static str,
    right_hint: Option<&'static str>,
    body: Div,
    t: Theme,
) -> Div {
    col()
        .w_full()
        .gap(px(5.))
        .child(
            row()
                .w_full()
                .justify_between()
                .child(
                    div()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-secondary"))
                        .child(label),
                )
                .when_some(right_hint, |r, hint| {
                    r.child(
                        div()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-tertiary"))
                            .child(hint),
                    )
                }),
        )
        .child(body)
}

fn empty_box(text: &'static str, t: Theme) -> Div {
    div()
        .w_full()
        .px(px(12.))
        .py(px(16.))
        .rounded(px(8.))
        .bg(t.c("bg-subtle"))
        .text_center()
        .text_size(px(t.ui - 0.5))
        .text_color(t.c("text-tertiary"))
        .child(text)
}

fn render_host_row(
    ch: &CrossHostState,
    host: &CrossHostTarget,
    idx: usize,
    busy: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let selected = host.selectable && ch.selected_host_id.as_deref() == Some(host.host_id.as_str());
    let status_text = match host.availability.as_str() {
        "online" => t.tr("Online", "在线"),
        "connecting" => t.tr("Connecting…", "连接中…"),
        "update_client" | "update_host" => t.tr("Update required", "需要更新"),
        _ => t.tr("Offline", "离线"),
    };
    let host_id = host.host_id.clone();

    row()
        .id(("cross-host-option", idx))
        .role(Role::RadioButton)
        .aria_label(host.name.clone())
        .aria_toggled(selected.into())
        .w_full()
        .min_h(px(36.))
        .px(px(10.))
        .py(px(5.))
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(if selected {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .bg(if selected {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .when(!host.selectable, |d| d.opacity(0.55))
        .when(host.selectable && !busy, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_cross_host(host_id.clone(), cx);
                }))
        })
        .child(icon("ComputerIcon", 15., t.c("text-secondary")))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(host.name.clone()),
                )
                .when(!host.platform.trim().is_empty(), |c| {
                    c.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui - 2.))
                            .text_color(t.c("text-tertiary"))
                            .child(host.platform.clone()),
                    )
                }),
        )
        .child(
            row()
                .gap(px(5.))
                .flex_shrink_0()
                .items_center()
                .when(host.availability == "online", |r| {
                    r.child(div().size(px(6.)).rounded_full().bg(t.c("success")))
                })
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("text-tertiary"))
                        .child(status_text),
                ),
        )
        .when(selected, |d| {
            d.child(icon("Tick02Icon", 14., t.c("control-on")))
        })
}

fn render_project_row(
    project: &CrossHostProject,
    idx: usize,
    selected: bool,
    busy: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let selectable = !project.missing && !busy;
    let path = project.path.clone();

    row()
        .id(("cross-host-project", idx))
        .role(Role::RadioButton)
        .aria_label(project.name.clone())
        .aria_toggled(selected.into())
        .w_full()
        .min_h(px(36.))
        .px(px(10.))
        .py(px(5.))
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(if selected {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .bg(if selected {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .when(project.missing, |d| d.opacity(0.55))
        .when(selectable, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_cross_host_project(Some(path.clone()), cx);
                }))
        })
        .child(icon("Folder01Icon", 14.5, t.c("text-secondary")))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(project.name.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.ui - 2.))
                        .text_color(t.c("text-tertiary"))
                        .child(project.path.clone()),
                ),
        )
        .when(project.missing, |r| {
            r.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("danger"))
                    .child(t.tr("Missing folder", "目录缺失")),
            )
        })
        .when(selected && !project.missing, |d| {
            d.child(icon("Tick02Icon", 14., t.c("control-on")))
        })
}

fn render_remote_agent_row(
    agent: &CrossHostAgent,
    idx: usize,
    selected: bool,
    busy: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let selectable = agent.selectable && !busy;
    let mark = live::mark(&agent.id);
    let badge = match agent.state.as_str() {
        "needs_sign_in" => Some((t.tr("Sign in required", "需先登录"), t.c("tone-amber"))),
        "no_model_source" => Some((t.tr("No model source", "未配置模型源"), t.c("tone-amber"))),
        "installing" => Some((t.tr("Installing…", "正在安装…"), t.c("text-tertiary"))),
        "failed" => Some((t.tr("Unavailable", "不可用"), t.c("danger"))),
        _ => None,
    };
    let agent_id = agent.id.clone();

    row()
        .id(("cross-host-agent", idx))
        .role(Role::RadioButton)
        .aria_label(agent.name.clone())
        .aria_toggled(selected.into())
        .w_full()
        .min_h(px(36.))
        .px(px(10.))
        .py(px(5.))
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(if selected {
            t.c("control-on")
        } else {
            t.c("border-subtle")
        })
        .bg(if selected {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .when(!agent.selectable, |d| d.opacity(0.55))
        .when(selectable, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_cross_host_agent(agent_id.clone(), cx);
                }))
        })
        .child(icon(mark, 15.5, agent_mark_color(mark, t)))
        .child(
            col()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(agent.name.clone()),
                )
                .when(
                    !agent.harness_name.is_empty() && agent.harness_name != agent.name,
                    |c| {
                        c.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui - 2.))
                                .text_color(t.c("text-tertiary"))
                                .child(agent.harness_name.clone()),
                        )
                    },
                ),
        )
        .when_some(badge, |r, (text, color)| {
            r.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(t.ui - 1.5))
                    .text_color(color)
                    .child(text),
            )
        })
        .when(selected, |d| {
            d.child(icon("Tick02Icon", 14., t.c("control-on")))
        })
}
