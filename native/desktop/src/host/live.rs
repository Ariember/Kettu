//! Live rows keep their host identity across reconnects. A new subscription
//! must replace the whole replica before the composer or reviews become active.
use super::{Request, Update, review};
use crate::{Page, Session, Theme, Workbench};
use gpui::{Context, Window};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
pub(crate) struct Project {
    pub path: String,
    pub name: String,
    pub missing: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Choice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub full_access: bool,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Availability {
    Available,
    Unchecked,
    Missing,
    AuthRequired,
    Unavailable,
}

#[derive(Deserialize)]
pub(crate) struct Agent {
    pub id: String,
    pub name: String,
    pub state: Availability,
    pub models: Vec<Choice>,
    pub modes: Vec<Choice>,
    pub model: Option<String>,
    pub mode: Option<String>,
}

impl Agent {
    pub fn full_access(&self) -> bool {
        self.modes
            .iter()
            .any(|mode| mode.full_access && self.mode.as_ref() == Some(&mode.id))
    }

    pub fn label(&self, permission: bool) -> Option<&str> {
        let (choices, value) = if permission {
            (&self.modes, self.mode.as_deref()?)
        } else {
            (&self.models, self.model.as_deref()?)
        };
        choices
            .iter()
            .find(|c| c.id == value)
            .map(|c| c.name.as_str())
    }
}

pub(crate) fn mark(agent: &str) -> &'static str {
    match agent {
        "codex" => "CodexMark",
        "antigravity" => "AntigravityMark",
        "claude-code" => "ClaudeMark",
        "opencode" => "OpenCodeMark",
        "devin" => "DevinMark",
        _ => "ComputerTerminal01Icon",
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Starting,
    Running,
    AwaitingPermission,
    Ready,
    Closed,
    Failed,
    AuthRequired,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Summary {
    id: String,
    project_path: String,
    agent_id: String,
    title: Option<String>,
    status: Status,
    created_at: i64,
    updated_at: i64,
    permission_count: usize,
}

#[derive(Deserialize)]
pub(super) struct Failure {
    id: usize,
    action: String,
    error: String,
    token: Option<u32>,
    epoch: Option<u32>,
    entry: Option<String>,
}

#[derive(Default)]
pub(crate) struct Live {
    pub projects: Vec<Project>,
    pub agents: Vec<Agent>,
    pub error: Option<String>,
    rows: HashMap<String, usize>,
    next_token: u32,
}

impl Live {
    pub(super) fn token(&mut self) -> u32 {
        self.next_token = self.next_token.wrapping_add(1).max(1);
        self.next_token
    }

    pub fn project_name<'a>(&'a self, path: &'a str) -> &'a str {
        self.projects
            .iter()
            .find(|p| p.path == path)
            .map_or(path, |p| &p.name)
    }
}

#[derive(Default)]
pub(crate) struct Slot {
    key: Option<String>,
    pub agent_id: String,
    pub checked: Option<Box<Agent>>,
    pub checking: Option<u32>,
    epoch: Option<u32>,
    synced: bool,
    pub error: Option<String>,
    pub permissions: usize,
}

impl Slot {
    pub(super) fn begin_creation(&mut self, epoch: u32) {
        self.epoch = Some(epoch);
        self.synced = false;
    }

    pub fn is_draft(&self) -> bool {
        self.key.is_none() && self.epoch.is_none()
    }

    pub(crate) fn session_key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    pub fn current(&self) -> bool {
        self.synced && self.epoch.is_some() && self.error.is_none()
    }

    pub(super) fn disconnect(&mut self) {
        self.checked = None;
        self.checking = None;
        self.epoch = None;
        self.synced = false;
        self.error = None;
    }

    pub(super) fn accept(&mut self, epoch: Option<u32>, from: usize) -> Result<bool, &'static str> {
        let Some(epoch) = epoch else {
            return Err("unsupported_version");
        };
        if self.epoch != Some(epoch) || self.error.is_some() {
            return Ok(false);
        }
        if self.key.is_none() || (!self.synced && from != 0) {
            return Err("snapshot_failed");
        }
        self.synced = true;
        self.error = None;
        Ok(true)
    }
}

impl Session {
    fn needs_live_thread(&self, page: Page, visible_chat: bool) -> bool {
        match page {
            Page::Chat => visible_chat,
            Page::Overview => self.waiting,
            _ => false,
        }
    }

    fn apply_summary(&mut self, summary: Summary) {
        self.agent = mark(&summary.agent_id);
        self.live.agent_id = summary.agent_id;
        self.live.key = Some(summary.id);
        self.live.checked = None;
        self.project = summary.project_path;
        self.started_at = time::OffsetDateTime::from_unix_timestamp_nanos(
            i128::from(summary.created_at) * 1_000_000,
        )
        .ok();
        self.host_info.updated_at = Some(summary.updated_at);
        if let Some(title) = summary.title.filter(|s| !s.trim().is_empty()) {
            if let Some(generated) = &mut self.generated_title {
                *generated = title;
            } else {
                self.title = title;
            }
        }
        if !self.live.synced {
            self.live.permissions = summary.permission_count;
            self.waiting = summary.permission_count > 0;
            self.running = matches!(summary.status, Status::Running | Status::AwaitingPermission);
            self.host_info.status = Some(summary.status);
        }
    }

    pub(crate) fn failed_turn_epoch(&self) -> Option<u32> {
        if self.live.current()
            && matches!(
                self.host_info.status,
                Some(Status::Failed | Status::AuthRequired)
            )
        {
            self.live.epoch
        } else {
            None
        }
    }

    pub(crate) fn live_blocker(&self) -> Option<&str> {
        if let Some(error) = self.live.error.as_deref() {
            return Some(error);
        }
        if self.live.is_draft() {
            if self.project.is_empty() {
                return Some("select_project");
            }
            if self.live.checking.is_some() {
                return Some("checking");
            }
            if self.live.checked.is_none() {
                return Some("select_agent");
            }
            return None;
        }
        if !self.live.synced {
            return Some("opening");
        }
        match self.host_info.status {
            Some(Status::Ready | Status::Closed | Status::Running | Status::AwaitingPermission) => {
                None
            }
            Some(Status::AuthRequired) => Some("auth_required"),
            Some(Status::Failed) => Some("session_failed"),
            _ => Some("starting"),
        }
    }
}

impl Workbench {
    pub(crate) fn live_reason(&self, id: usize) -> Option<&str> {
        let live = self.live.as_ref()?;
        if let Some(reason) = live.error.as_deref() {
            return Some(reason);
        }
        if !self
            .host
            .as_ref()
            .is_some_and(|host| host.ready && !host.disconnected())
        {
            return Some("connecting");
        }
        self.sessions.get(id)?.live_blocker()
    }

    pub(crate) fn check_live_agent(&mut self, agent: String, cx: &mut Context<Self>) {
        let id = self.active;
        let Some(live) = &mut self.live else { return };
        let session = &self.sessions[id];
        if !session.is_draft()
            || (session.live.agent_id == agent
                && (session.live.checking.is_some() || session.live.checked.is_some()))
        {
            return;
        }
        if session.project.is_empty() {
            self.notice(label("select_project", self.theme), cx);
            return;
        }
        let token = live.token();
        let request = Request::CheckAgent {
            agent: agent.clone(),
            project: session.project.clone(),
            token,
        };
        if self.send_host_for(id, request, cx) {
            let session = &mut self.sessions[id];
            session.agent = mark(&agent);
            session.live.agent_id = agent;
            session.live.checked = None;
            session.live.checking = Some(token);
            session.live.error = None;
            cx.notify();
        }
    }

    pub(crate) fn select_live_project(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sessions[self.active].is_draft() || self.page != Page::Chat {
            self.new_session(Some(path), window, cx);
            return;
        }
        let session = &mut self.sessions[self.active];
        if session.project != path {
            session.project = path;
            session.live.disconnect();
            session.live.agent_id.clear();
            session.agent = mark("");
        }
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(super) fn live_request(&mut self, id: usize, request: Request) -> Result<Request, String> {
        let Some(live) = self.live.as_mut() else {
            return Ok(request);
        };
        if !self
            .host
            .as_ref()
            .is_some_and(|h| h.ready && !h.disconnected())
        {
            return Err(live.error.clone().unwrap_or_else(|| "connecting".into()));
        }
        match request {
            Request::Service { .. }
            | Request::AddProject { .. }
            | Request::CheckAgent { .. }
            | Request::Open { .. }
            | Request::Detach { .. } => return Ok(request),
            Request::Page if self.sessions[id].live.synced => return Ok(request),
            Request::Retry { epoch } if self.sessions[id].failed_turn_epoch() == Some(epoch) => {
                return Ok(request);
            }
            Request::Prompt { .. }
            | Request::Choose { .. }
            | Request::Queue { .. }
            | Request::Cancel
            | Request::Page
            | Request::Unqueue { .. }
            | Request::SendNow { .. }
            | Request::Resume => {}
            _ => return Err("unsupported_op".into()),
        }
        let session = &self.sessions[id];
        if let Some(reason) = session.live_blocker() {
            return Err(reason.into());
        }
        if session.live.is_draft() {
            let Request::Prompt { text } = request else {
                return Err("session_not_started".into());
            };
            let checked = session.live.checked.as_ref().ok_or("select_agent")?;
            return Ok(Request::Create {
                epoch: live.token(),
                project: session.project.clone(),
                agent: checked.id.clone(),
                model: checked.model.clone(),
                mode: checked.mode.clone(),
                text,
            });
        }
        Ok(request)
    }

    /// Keep open chats and pending reviews visible in Overview subscribed.
    /// Reopening a row gets a fresh snapshot with a new epoch.
    pub(crate) fn sync_live_sessions(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.host.as_ref().is_some_and(|host| host.ready) {
            return;
        }
        for id in 0..self.sessions.len() {
            let visible = self.sessions[id]
                .needs_live_thread(self.page, self.active == id || self.split.contains(id));
            let slot = &self.sessions[id].live;
            let Some(key) = slot.key.as_ref() else {
                continue;
            };
            if visible && slot.epoch.is_none() && slot.error.is_none() {
                let epoch = self.live.as_mut().unwrap().token();
                let request = Request::Open {
                    session: key.clone(),
                    epoch,
                };
                if self.send_host_for(id, request, cx) {
                    self.sessions[id].live.epoch = Some(epoch);
                }
            } else if !visible
                && let Some(epoch) = slot.epoch
                && self.send_host_for(id, Request::Detach { epoch }, cx)
            {
                self.sessions[id].live.epoch = None;
                self.sessions[id].live.synced = false;
                if let Some(state) = self
                    .host
                    .as_mut()
                    .and_then(|host| host.sessions.get_mut(&id))
                {
                    let prompt = state.prompt.take();
                    *state = super::RemoteSession {
                        prompt,
                        ..Default::default()
                    };
                }
            }
        }
        self.remember_live_selection(cx);
    }
}

impl Workbench {
    pub(super) fn apply_live_update(
        &mut self,
        update: Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let live = self.live.as_mut().ok_or("unsupported_version")?;
        let host = self.host.as_mut().ok_or("host_start_failed")?;
        match update {
            Update::Catalog {
                projects,
                sessions,
                agents,
            } => {
                if host.ready {
                    return Err("unsupported_version");
                }
                host.ready = true;
                live.agents = agents;
                live.projects = projects;
                for &id in live.rows.values() {
                    self.sessions[id].live.error = Some("not_found".into());
                }
                for summary in sessions {
                    let id = *live.rows.entry(summary.id.clone()).or_insert_with(|| {
                        self.sessions
                            .push(Session::blank(String::new(), self.theme));
                        self.sessions.len() - 1
                    });
                    let row = &mut self.sessions[id];
                    row.live.error = None;
                    row.apply_summary(summary);
                }
                self.sync_live_sessions(cx);
                self.load_live_settings(cx);
            }
            Update::Project { id, project } => {
                let path = project.path.clone();
                live.projects.retain(|p| p.path != path);
                live.projects.insert(0, project);
                if id == self.active {
                    self.select_live_project(path, window, cx);
                }
            }
            Update::Agent { id, token, agent } => {
                let row = self.sessions.get_mut(id).ok_or("invalid_session_id")?;
                if row.live.checking != Some(token) || row.live.agent_id != agent.id {
                    return Ok(());
                }
                row.live.checking = None;
                if agent.state == Availability::Available {
                    row.live.checked = Some(agent);
                } else {
                    row.live.error = Some("agent_unavailable".into());
                }
            }
            Update::Created { id, session } => {
                let row = self.sessions.get_mut(id).ok_or("invalid_session_id")?;
                if row.live.key.is_some()
                    || row.live.epoch.is_none()
                    || live.rows.contains_key(&session.id)
                {
                    return Err("invalid_session_id");
                }
                live.rows.insert(session.id.clone(), id);
                row.apply_summary(session);
                host.sessions
                    .get_mut(&id)
                    .ok_or("invalid_session_id")?
                    .prompt = None;
                self.sync_live_sessions(cx);
            }
            Update::Accepted { id } => {
                host.sessions
                    .get_mut(&id)
                    .ok_or("invalid_session_id")?
                    .prompt = None;
            }
            Update::Summary { session } => {
                let Some(&id) = live.rows.get(&session.id) else {
                    return Ok(());
                };
                let row = &mut self.sessions[id];
                let was_running = row.running;
                let was_waiting = row.waiting;
                row.apply_summary(session);
                if was_running && !row.running && (id != self.active || self.page != Page::Chat) {
                    row.unread = true;
                }
                if self.page == Page::Overview && was_waiting != row.waiting {
                    self.sync_live_sessions(cx);
                }
            }
            Update::Failure(failure) => self.live_failure(failure, window, cx)?,
            _ => return Err("unsupported_version"),
        }
        Ok(())
    }

    fn live_failure(
        &mut self,
        failure: Failure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let Failure {
            id,
            action,
            error,
            token,
            epoch,
            entry,
        } = failure;
        let row = self.sessions.get_mut(id).ok_or("invalid_session_id")?;
        match action.as_str() {
            "checkagent" => {
                if row.live.checking != token {
                    return Ok(());
                }
                row.live.checking = None;
                row.live.error = Some(error.clone());
            }
            "open" | "snapshot" => {
                if row.live.epoch != epoch {
                    return Ok(());
                }
                row.live.synced = false;
                row.live.error = Some(error.clone());
            }
            "create" => {
                row.live.epoch = None;
                if matches!(
                    error.as_str(),
                    "agent_unavailable" | "auth_required" | "project_unavailable"
                ) {
                    row.live.checked = None;
                    row.live.error = Some(error.clone());
                }
                self.restore_prompt(id, window, cx);
            }
            "prompt" => {
                row.stash.discard_interrupted();
                self.restore_prompt(id, window, cx);
            }
            "queue" => {
                if let Some(text) = token.and_then(|token| row.queue.pending.remove(&token)) {
                    self.return_draft(id, text, window, cx);
                }
            }
            "unqueue" => {
                if let Some(entry) = entry {
                    row.queue.editing.remove(&entry);
                }
            }
            "choose" => {
                if let Some(state) = self.host.as_mut().and_then(|h| h.sessions.get_mut(&id))
                    && let Some(entry) = entry
                {
                    state.answering.remove(&entry);
                }
            }
            "cancel" => row.stash.discard_interrupted(),
            "addproject" | "detach" | "sendnow" | "page" | "resume" | "retry" => {}
            _ => return Err("unsupported_version"),
        }
        self.notice(label(&error, self.theme), cx);
        Ok(())
    }

    pub(crate) fn retry_live(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        if live.error.is_some() {
            self.connect_host(window, cx);
            return;
        }
        let row = &mut self.sessions[id];
        if row.is_draft() {
            if !row.live.agent_id.is_empty() && id == self.active {
                let agent = row.live.agent_id.clone();
                self.check_live_agent(agent, cx);
            }
        } else {
            row.live.error = None;
            row.live.epoch = None;
            row.live.synced = false;
            self.sync_live_sessions(cx);
            cx.notify();
        }
    }
}

pub(crate) fn label(reason: &str, t: Theme) -> &'static str {
    if let Some(message) = review::error_label(reason, t) {
        return message;
    }
    match reason {
        "connecting" => t.tr("Connecting to local services…", "正在连接本机服务…"),
        "checking" => t.tr("Checking agent and models…", "正在检查智能体和模型…"),
        "opening" => t.tr("Loading conversation…", "正在载入会话…"),
        "starting" => t.tr("Starting agent…", "正在启动智能体…"),
        "select_project" => t.tr("Choose a project to start.", "请选择一个本地项目。"),
        "select_agent" => t.tr("Choose a local agent.", "请选择本机智能体。"),
        "Could not start the Node agent host" => t.tr(
            "Install Node.js and check your PATH.",
            "请安装 Node.js 并检查 PATH。",
        ),
        "build_failed" => t.tr(
            "Host build failed. Check Node.js and run pnpm install.",
            "主机构建失败，请检查 Node.js 并运行 pnpm install。",
        ),
        "host_start_failed" => t.tr(
            "Cannot start local services. Check the profile directory.",
            "本机服务启动失败，请检查配置目录。",
        ),
        "profile_busy" => t.tr(
            "Close the other GPUI window using this profile.",
            "配置正被占用，请关闭使用该配置的其他 GPUI 窗口。",
        ),
        "unsupported_version" | "Incompatible agent host version" | "Invalid agent host frame" => t
            .tr(
                "Incompatible host. Rebuild both components from this checkout.",
                "主机协议不兼容，请从同一份源码重新构建。",
            ),
        "Incomplete or oversized agent host frame" => t.tr(
            "Incomplete or oversized response. Reconnect to reload.",
            "响应不完整或过大，请重新连接。",
        ),
        "auth_required" => t.tr(
            "Sign in using the agent’s CLI, then retry.",
            "请在智能体命令行中登录后重试。",
        ),
        "agent_check_failed" | "agent_unavailable" => t.tr(
            "Check the agent installation and sign-in, then retry.",
            "请检查智能体安装和登录状态后重试。",
        ),
        "invalid_path" | "project_add_failed" | "project_unavailable" => t.tr(
            "Choose an accessible local folder.",
            "请选择可访问的本地文件夹。",
        ),
        "snapshot_failed" | "watch_failed" => t.tr(
            "Could not sync this conversation. Reopen it to continue.",
            "会话同步失败，请重新打开。",
        ),
        "not_found" => t.tr("This item is no longer available.", "此项已不可用。"),
        "session_failed" => t.tr(
            "Agent failed. Check its installation and sign-in.",
            "智能体运行失败，请检查安装和登录状态。",
        ),
        "session_busy" => t.tr("The agent is still busy.", "智能体仍在忙碌。"),
        "retry_failed" => t.tr(
            "Could not retry the failed turn. Check the conversation.",
            "未能重试失败的任务，请核对会话记录。",
        ),
        "create_failed" | "prompt_failed" => t.tr(
            "Send failed. Check the conversation before retrying.",
            "发送失败，请先核对会话记录再重试。",
        ),
        "cancel_failed" => t.tr(
            "The host could not cancel the turn.",
            "主机未能取消本轮任务。",
        ),
        "permission_failed" => t.tr(
            "The host could not confirm your decision.",
            "主机未能确认审批结果。",
        ),
        "page_failed" => t.tr("Could not load older messages.", "无法加载更早的消息。"),
        "sendnow_failed" | "queue_failed" | "resume_failed" | "unqueue_failed" => t.tr(
            "Queue update failed. Check queued messages.",
            "队列更新失败，请检查排队消息。",
        ),
        "unsupported_op" => t.tr(
            "This feature is unavailable in local service mode.",
            "本机服务模式暂不支持此功能。",
        ),
        "Agent host disconnected" | "Agent host write failed" | "Agent host read failed" => t.tr(
            "Disconnected. Check history before resending.",
            "连接已断开，请先核对历史再重发。",
        ),
        _ => t.tr("Local service request failed.", "本机服务请求失败。"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{CommandLine, Response, VERSION};
    use serde_json::{from_value, json, to_value};

    fn draft() -> Session {
        Session::new(String::new(), "New session", mark(""), Vec::new())
    }

    fn saved() -> Session {
        let payload = json!({
            "v": 1, "op": "catalog", "projects": [{"name":"project","path":"/project","missing":false}],
            "sessions": [{"id":"saved","agentId":"codex","projectPath":"/project","title":"Earlier",
                "createdAt":2000, "updatedAt":4000,"permissionCount":2,"status":"awaiting_permission"}],
            "agents": []
        });
        let Update::Catalog {
            mut sessions,
            projects,
            ..
        } = from_value::<Response>(payload).unwrap().update
        else {
            panic!("Expected catalog")
        };
        let mut session = draft();
        session.apply_summary(sessions.remove(0));
        assert_eq!(session.project, projects[0].path);
        session
    }

    #[test]
    fn saved_rows_are_visible_before_open_and_need_a_new_snapshot_on_reconnect() {
        let mut row = saved();
        assert!(!row.is_draft());
        assert!(row.messages.is_empty());
        assert_eq!(row.title, "Earlier");
        assert_eq!(row.agent, "CodexMark");
        assert_eq!(row.live.permissions, 2);
        assert!(row.waiting && row.running);
        assert_eq!(row.live_blocker(), Some("opening"));
        row.live.epoch = Some(1);
        assert_eq!(row.live.accept(None, 0), Err("unsupported_version"));
        assert_eq!(row.live.accept(Some(1), 1), Err("snapshot_failed"));
        assert_eq!(row.live.accept(Some(1), 0), Ok(true));
        assert_eq!(row.live_blocker(), None);
        row.live.disconnect();
        assert_eq!(row.live.key.as_deref(), Some("saved"));
        assert_eq!(row.live_blocker(), Some("opening"));
        row.live.epoch = Some(2);
        assert_eq!(row.live.accept(Some(1), 0), Ok(false));
        assert_eq!(row.live_blocker(), Some("opening"));
        assert_eq!(row.live.accept(Some(2), 0), Ok(true));
        row.host_info.status = Some(Status::Closed);
        assert_eq!(row.live_blocker(), None);
        assert_eq!(row.failed_turn_epoch(), None);
        row.host_info.status = Some(Status::Failed);
        assert_eq!(row.live_blocker(), Some("session_failed"));
        assert_eq!(row.failed_turn_epoch(), Some(2));
        row.live.disconnect();
        assert_eq!(row.failed_turn_epoch(), None);
    }

    #[test]
    fn overview_follows_hidden_pending_requests_and_releases_resolved_rows() {
        let mut row = saved();
        assert!(!row.needs_live_thread(Page::Chat, false));
        assert!(row.needs_live_thread(Page::Chat, true));
        assert!(row.needs_live_thread(Page::Overview, false));
        assert!(!row.live.current());
        row.live.epoch = Some(3);
        assert_eq!(row.live.accept(Some(3), 0), Ok(true));
        assert!(row.live.current());
        row.live.error = Some("snapshot_failed".into());
        assert_eq!(row.live.accept(Some(3), 2), Ok(false));
        assert!(!row.live.current());
        row.waiting = false;
        assert!(!row.needs_live_thread(Page::Overview, true));
    }

    #[test]
    fn a_draft_requires_a_checked_agent_and_creation_blocks_a_second_prompt() {
        let mut row = draft();
        assert_eq!(row.live_blocker(), Some("select_project"));
        row.project = "/project".into();
        assert_eq!(row.live_blocker(), Some("select_agent"));
        row.live.checking = Some(7);
        assert_eq!(row.live_blocker(), Some("checking"));
        let Update::Agent {mut agent, token, ..} = from_value::<Response>(json!({
            "v":1,"op":"agent","id":0,"token":7,"agent":{
                "id":"codex","name":"Codex","state":"available",
                "models":[{"id":"one","name":"First"}],"model":"one",
                "modes":[{"id":"read-only","name":"Read only"},{"id":"agent-full-access","name":"Full","fullAccess":true}],
                "mode":"read-only"
            }
        })).unwrap().update else {panic!("Expected agent")};
        assert_eq!(row.live.checking.take(), Some(token));
        assert_eq!(agent.label(false), Some("First"));
        assert_eq!(agent.label(true), Some("Read only"));
        assert!(!agent.full_access());
        agent.mode = Some("agent-full-access".into());
        assert!(agent.full_access());
        row.live.checked = Some(agent);
        assert_eq!(row.live_blocker(), None);
        row.live.begin_creation(8);
        assert!(!row.is_draft());
        assert_eq!(row.live_blocker(), Some("opening"));
        assert_eq!(row.live.accept(Some(8), 0), Err("snapshot_failed"));
        row.live.disconnect();
        assert!(row.is_draft());
        assert_eq!(row.live_blocker(), Some("select_agent"));
    }

    #[test]
    fn creation_and_failure_frames_preserve_the_destination_and_omit_unset_options() {
        let line = CommandLine {
            v: VERSION,
            id: 4,
            request: Request::Create {
                epoch: 9,
                project: "/project".into(),
                agent: "antigravity".into(),
                model: Some("neon".into()),
                mode: None,
                text: "hello\nworld".into(),
            },
        };
        assert_eq!(
            to_value(line).unwrap(),
            json!({
                "v":1,"op":"create","epoch":9,"id":4,"agent":"antigravity",
                "model":"neon","project":"/project","text":"hello\nworld"
            })
        );
        let Update::Failure(failure) = from_value::<Response>(json!({
            "v":1,"op":"failure","id":4,"epoch":9,"action":"open","error":"snapshot_failed"
        }))
        .unwrap()
        .update
        else {
            panic!("Expected failure")
        };
        assert_eq!((failure.id, failure.epoch), (4, Some(9)));
        assert_eq!(failure.action, "open");
        assert_eq!(failure.error, "snapshot_failed");
    }
}
