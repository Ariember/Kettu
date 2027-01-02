//! Live rows keep their host identity across reconnects. A new subscription
//! must replace the whole replica before the composer or reviews become active.
mod linked;
pub(crate) mod options;
pub(crate) mod projects;
pub(crate) mod sessions;
mod stream_paint;

pub(crate) use stream_paint::StreamPaint;

use super::{Request, Update, review};
use crate::{Page, Session, Theme, Workbench};
use gpui::{Context, Window};
pub(crate) use projects::Project;
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ModeLook {
    #[default]
    Asks,
    Edits,
    Plan,
    Auto,
    Full,
}

impl ModeLook {
    pub(crate) fn icon_name(self) -> &'static str {
        match self {
            Self::Asks => "Shield01Icon",
            Self::Edits => "PencilEdit01Icon",
            Self::Plan => "ViewIcon",
            Self::Auto => "SecurityCheckIcon",
            Self::Full => "Alert02Icon",
        }
    }

    pub(crate) fn is_alert(self) -> bool {
        matches!(self, Self::Full)
    }

    pub(crate) fn from_mode_id(id: &str, full_access: bool) -> Self {
        if full_access {
            return Self::Full;
        }
        match id {
            "workspace-write" | "acceptEdits" | "accept-edits" => Self::Edits,
            "plan" => Self::Plan,
            "auto" | "agent" => Self::Auto,
            "full-access" | "agent-full-access" | "bypassPermissions" | "yolo" => Self::Full,
            _ => Self::Asks,
        }
    }
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct ModelOrigin {
    pub source: String,
    #[serde(default)]
    pub upstream: String,
}

#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Choice {
    #[serde(default)]
    pub origin: Option<ModelOrigin>,
    pub default_effort: Option<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub full_access: bool,
    #[serde(default)]
    pub look: Option<ModeLook>,
}

impl Choice {
    pub(crate) fn effective_look(&self) -> ModeLook {
        if self.full_access {
            ModeLook::Full
        } else {
            self.look
                .unwrap_or_else(|| ModeLook::from_mode_id(&self.id, self.full_access))
        }
    }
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
    #[serde(default, rename = "customModelStart")]
    pub custom_model_start: Option<usize>,
    pub modes: Vec<Choice>,
    pub model: Option<String>,
    pub mode: Option<String>,
}

impl Agent {
    pub fn mode_look(&self) -> ModeLook {
        let Some(value) = self.mode.as_deref() else {
            return ModeLook::Asks;
        };
        self.modes
            .iter()
            .find(|mode| mode.id == value)
            .map(Choice::effective_look)
            .unwrap_or_else(|| ModeLook::from_mode_id(value, false))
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

pub(crate) use crate::ui::agents::mark;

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

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct SubagentDigest {
    pub(crate) tools: Option<usize>,
    pub(crate) duration_ms: Option<u64>,
    pub(crate) started_at: Option<i64>,
    pub(crate) cancelled: bool,
    pub(crate) task_failed: bool,
    pub(crate) failed: bool,
}

#[derive(Deserialize)]
struct LegacySessionPr {
    number: u64,
    #[serde(default)]
    state: Option<crate::sidebar::rows::SessionPrState>,
    url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Summary {
    #[serde(flatten)]
    source: linked::Source,
    #[serde(default)]
    digest: SubagentDigest,
    id: String,
    project_path: String,
    agent_id: String,
    title: Option<String>,
    status: Status,
    created_at: i64,
    updated_at: i64,
    permission_count: usize,
    pinned_at: Option<i64>,
    pin_scope: Option<String>,
    archived_at: Option<i64>,
    #[serde(default)]
    auto_archived: bool,
    handle: Option<String>,
    #[serde(default)]
    child: bool,
    #[serde(default)]
    parent_id: Option<String>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    scratch: bool,
    #[serde(default)]
    pub(super) unread: Option<bool>,
    #[serde(default)]
    worktree: Option<crate::composer::worktree::SessionWorktree>,
    #[serde(default)]
    cache: crate::session::SummaryCache,
    #[serde(default)]
    prs: Option<Vec<crate::sidebar::rows::SessionPullRequest>>,
    #[serde(default)]
    pr: Option<LegacySessionPr>,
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

impl Failure {
    #[cfg(test)]
    pub(super) fn code(&self) -> &str {
        &self.error
    }

    pub(super) fn add_project(id: usize, error: &str) -> Self {
        Self {
            id,
            action: "addproject".into(),
            error: error.into(),
            token: None,
            epoch: None,
            entry: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Live {
    pub(crate) startup: Option<gpui::Task<()>>,
    deferred_empty_cleanup: bool,
    pub(super) visibility: Option<gpui::Task<()>>,
    #[cfg(feature = "visual-tests")]
    pub(super) isolated_profile: Option<std::path::PathBuf>,
    pub projects: Vec<Project>,
    startup_project: Option<(usize, String)>,
    project_pins: HashMap<u32, projects::PinTarget>,
    /// None until the first snapshot. An early snapshot may omit slow CLIs.
    pub agents: Option<Vec<Agent>>,
    pub discovering: bool,
    pub(super) default_agent: Option<String>,
    pub error: Option<String>,
    pub archives: sessions::Archives,
    linked: Option<linked::Pending>,
    task_link: Option<linked::Pending>,
    task_conversation: Option<String>,
    target_routine: Option<String>,
    rows: HashMap<String, usize>,
    next_token: u32,
}

impl Live {
    pub(crate) fn agents(&self) -> &[Agent] {
        self.agents.as_deref().unwrap_or_default()
    }

    fn initial_agent(&self, preferred: Option<&str>, menu_open: bool) -> Option<&str> {
        let mut usable = self.agents().iter().filter(|agent| {
            matches!(
                agent.state,
                Availability::Available | Availability::Unchecked
            )
        });
        if let Some(id) = preferred
            && let Some(agent) = usable.clone().find(|a| a.id == id)
        {
            return Some(&agent.id);
        }
        // Only suggest a fallback after the user opens the complete list.
        if self.discovering || !menu_open {
            return None;
        }
        let first = usable.next()?;
        (preferred.is_some() || usable.next().is_none()).then_some(first.id.as_str())
    }

    pub(super) fn token(&mut self) -> u32 {
        self.next_token = self.next_token.wrapping_add(1).max(1);
        self.next_token
    }

    pub fn project_name<'a>(&'a self, path: &'a str) -> &'a str {
        self.project(path).map_or(path, |p| &p.name)
    }
}

pub(crate) struct AgentPreview {
    options: Option<Box<options::State>>,
    pub id: String,
    token: u32,
    pub checked: Option<Box<Agent>>,
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Slot {
    pub(crate) source: linked::Source,
    pub(crate) digest: SubagentDigest,
    key: Option<String>,
    pub agent_id: String,
    pub checked: Option<Box<Agent>>,
    checked_token: Option<u32>,
    pub(crate) picked_model: bool,
    pub(crate) picked_mode: bool,
    pub checking: Option<u32>,
    pub preview: Option<Box<AgentPreview>>,
    options: Option<Box<options::State>>,
    epoch: Option<u32>,
    synced: bool,
    launching: bool,
    launching_worktree: bool,
    pub error: Option<String>,
    pub permissions: usize,
    pub(crate) project_pinned_at: Option<i64>,
    handle: Option<String>,
    created_at: i64,
    scratch: bool,
    child: bool,
    parent_id: Option<String>,
    summary_busy: bool,
    summary_background: bool,
    unlisted: bool,
    // Visibility only. Keep the handle, draft and parent links until the host confirms.
    delete_token: Option<u32>,
    summary_cache: crate::session::SummaryCache,
    prs: Vec<crate::sidebar::rows::SessionPullRequest>,
    change: Option<sessions::Pending>,
    pub(crate) auto_archived: bool,
    restore_error: Option<String>,
}

impl Slot {
    pub(crate) fn summary_cache(&self) -> crate::session::SummaryCache {
        self.summary_cache
    }

    pub(crate) fn prs(&self) -> &[crate::sidebar::rows::SessionPullRequest] {
        &self.prs
    }

    #[cfg(test)]
    pub(crate) fn set_test_summary_cache(&mut self, cache: crate::session::SummaryCache) {
        self.summary_cache = cache;
    }

    #[cfg(test)]
    pub(crate) fn set_test_prs(&mut self, prs: Vec<crate::sidebar::rows::SessionPullRequest>) {
        self.prs = prs;
    }

    fn accepts_agent(&self, token: u32) -> bool {
        self.is_draft()
            && (self.checking == Some(token)
                || (self.checked.is_some() && self.checked_token == Some(token)))
    }

    fn install_agent(&mut self, token: u32, mut agent: Box<Agent>) {
        if let Some(previous) = &self.checked {
            if self.picked_model
                && let Some(model) = &previous.model
                && agent.models.iter().any(|m| &m.id == model)
            {
                agent.model = Some(model.clone());
            } else {
                self.picked_model = false;
            }
            if self.picked_mode
                && let Some(mode) = &previous.mode
                && agent.modes.iter().any(|m| &m.id == mode)
            {
                agent.mode = Some(mode.clone());
            } else {
                self.picked_mode = false;
            }
        }
        self.checking = None;
        self.checked_token = Some(token);
        self.checked = Some(agent);
        self.clear_options();
    }

    pub(crate) fn picker_agent(&self) -> Option<&Agent> {
        match &self.preview {
            Some(preview) => preview.checked.as_deref(),
            None => self.checked.as_deref(),
        }
    }

    pub(super) fn begin_creation(&mut self, epoch: u32) {
        self.epoch = Some(epoch);
        self.synced = false;
        self.launching = true;
        self.launching_worktree = false;
    }

    pub(super) fn set_launching_worktree(&mut self, creating_worktree: bool) {
        self.launching_worktree = self.launching && creating_worktree;
    }

    pub(crate) fn is_launching(&self) -> bool {
        self.launching && self.epoch.is_some() && !self.synced && self.error.is_none()
    }

    pub(crate) fn is_launching_worktree(&self) -> bool {
        self.is_launching() && self.launching_worktree
    }

    #[cfg(all(test, feature = "visual-tests"))]
    pub(crate) fn set_test_launching(&mut self, epoch: u32, worktree: bool) {
        self.begin_creation(epoch);
        self.set_launching_worktree(worktree);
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

    pub(super) fn accepts_panel(&self, epoch: Option<u32>) -> bool {
        self.current() && self.epoch == epoch
    }

    pub(crate) fn media_epoch(&self) -> Option<u32> {
        self.epoch.filter(|_| self.current() && !self.archiving())
    }

    pub(super) fn disconnect(&mut self) {
        self.preview = None;
        self.clear_options();
        self.checked = None;
        self.checking = None;
        self.epoch = None;
        self.synced = false;
        self.launching = false;
        self.launching_worktree = false;
        self.error = None;
        self.handle = None;
        self.change = None;
        self.delete_token = None;
        self.restore_error = None;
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
        self.launching = false;
        self.launching_worktree = false;
        self.error = None;
        Ok(true)
    }
}

impl Session {
    fn needs_live_thread(&self, page: Page, visible_chat: bool) -> bool {
        if !self.can_open_thread() {
            return false;
        }
        match page {
            Page::Chat => visible_chat,
            Page::Overview => self.waiting,
            _ => false,
        }
    }

    fn apply_summary(&mut self, summary: Summary, untitled: &'static str) {
        let agent_changed =
            !self.live.agent_id.is_empty() && self.live.agent_id != summary.agent_id;
        if agent_changed {
            self.live.clear_options();
        }
        let parent_id = summary
            .parent_id
            .filter(|pid| !pid.is_empty() && pid.as_str() != summary.id.as_str());
        self.agent = mark(&summary.agent_id);
        self.live.agent_id = summary.agent_id;
        self.live.preview = None;
        self.live.key = Some(summary.id);
        self.live.source = summary.source;
        self.live.digest = summary.digest;
        self.live.checked = None;
        self.live.handle = summary.handle;
        self.live.created_at = summary.created_at;
        self.live.scratch = summary.scratch;
        self.live.unlisted = false;
        self.live.parent_id = if summary.archived_at.is_some() {
            None
        } else {
            parent_id
        };
        self.live.child = summary.child || self.live.parent_id.is_some();
        self.live.summary_background = summary.background;
        self.live.summary_busy = summary.background
            || summary.permission_count > 0
            || matches!(
                summary.status,
                Status::Starting | Status::Running | Status::AwaitingPermission
            );
        self.pinned = summary.pinned_at.is_some();
        self.live.project_pinned_at = summary
            .pinned_at
            .filter(|_| summary.pin_scope.as_deref() == Some("project"));
        if !self.archived && summary.archived_at.is_some() {
            self.live.synced = false;
            self.live.launching = false;
            self.live.launching_worktree = false;
            self.live.error = None;
        }
        let archived = summary.archived_at.is_some();
        if !archived || !self.archived {
            self.live.restore_error = None;
        }
        self.live.auto_archived = archived && summary.auto_archived;
        self.archived = archived;
        if self.archived {
            self.unread = false;
        } else if let Some(unread) = summary.unread {
            self.unread = unread;
        }
        self.project = summary.project_path;
        self.worktree = summary.worktree;
        self.live.summary_cache = summary.cache;
        self.live.prs = match summary.prs {
            Some(prs) => crate::sidebar::rows::normalize_session_prs(prs),
            None => summary
                .pr
                .and_then(|pr| {
                    crate::sidebar::rows::parse_legacy_session_pr(pr.number, pr.state, &pr.url)
                })
                .into_iter()
                .collect(),
        };
        self.started_at = time::OffsetDateTime::from_unix_timestamp_nanos(
            i128::from(summary.created_at) * 1_000_000,
        )
        .ok();
        self.host_info.updated_at = Some(summary.updated_at);
        self.title = summary
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| untitled.into());
        if !self.live.synced {
            self.live.permissions = summary.permission_count;
            self.waiting = summary.permission_count > 0;
            self.running = matches!(summary.status, Status::Running | Status::AwaitingPermission);
            self.host_info.status = Some(summary.status);
        }
    }

    pub(crate) fn failed_turn_epoch(&self) -> Option<u32> {
        if self.live.current()
            && !self.subagent_read_only()
            && !self.live.archiving()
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
        if self.live.delete_token.is_some() && !self.live.unlisted {
            return Some("deleting");
        }
        if !self.can_open_thread() {
            return Some("not_found");
        }
        if self.live.restoring() {
            return Some("restoring");
        }
        if self.live.archiving() {
            return Some(if self.live.deleting() {
                "deleting"
            } else {
                "archiving"
            });
        }
        if let Some(error) = self.live.error.as_deref() {
            return Some(error);
        }
        if self.live.is_draft() {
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
            return Some(
                if live
                    .startup_project
                    .as_ref()
                    .is_some_and(|(row, _)| *row == id)
                {
                    "connecting_project"
                } else {
                    "connecting"
                },
            );
        }
        let row = self.sessions.get(id)?;
        if row.is_draft()
            && row.live.agent_id.is_empty()
            && (live.discovering
                || (!self.is_remote_workspace()
                    && !self.live_settings.loaded()
                    && !self.live_settings.failed))
        {
            return Some("detecting");
        }
        row.live_blocker()
    }

    pub(crate) fn check_initial_agent(&mut self, cx: &mut Context<Self>) {
        let Some(live) = &self.live else { return };
        let menu_open = self.composer.open_menu == Some(crate::composer::ComposerMenu::Model);
        let local_settings = !self.is_remote_workspace() && self.live_settings.loaded();
        let row = &self.sessions[self.active];
        if self.page != Page::Chat
            || self.onboarding.is_some()
            || !self.services_ready()
            || (!local_settings && !menu_open)
            || live
                .startup_project
                .as_ref()
                .is_some_and(|(id, _)| *id == self.active)
            || !row.is_draft()
            || row.live.preview.is_some()
            || row.live.checked.is_some()
            || row.live.checking.is_some()
            || row.live.error.is_some()
        {
            return;
        }
        // Preferences and the first usable CLI can arrive in either order.
        // Keep the draft's own agent across reconnects and provider changes.
        let agent = if !row.live.agent_id.is_empty() {
            live.initial_agent(Some(&row.live.agent_id), false)
        } else if local_settings {
            live.initial_agent(
                self.settings
                    .default_agent_id
                    .as_deref()
                    .or(if self.settings.use_last_agent {
                        self.settings.last_used_agent.as_deref()
                    } else {
                        None
                    }),
                menu_open,
            )
        } else {
            live.initial_agent(live.default_agent.as_deref(), menu_open)
        };
        if let Some(agent) = agent {
            self.check_live_agent(agent.to_owned(), cx);
        }
    }

    pub(crate) fn check_live_agent(&mut self, agent: String, cx: &mut Context<Self>) {
        self.request_agent(agent, false, None, None, cx);
    }

    pub(crate) fn preview_agent(&mut self, agent: String, cx: &mut Context<Self>) {
        let slot = &mut self.sessions[self.active].live;
        if slot.agent_id == agent {
            slot.preview = None;
            self.composer.reset_model_filter();
            self.check_live_agent(agent, cx);
            cx.notify();
        } else if !slot
            .preview
            .as_ref()
            .is_some_and(|p| p.id == agent && p.error.is_none())
        {
            self.request_agent(agent, true, None, None, cx);
        }
    }

    pub(crate) fn accept_preview(
        &mut self,
        agent: &str,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let slot = &self.sessions[self.active].live;
        let Some(preview) = slot.preview.as_ref().filter(|p| p.id == agent) else {
            return;
        };
        let Some(checked) = &preview.checked else {
            return;
        };
        if match &model {
            Some(key) => !checked.models.iter().any(|m| m.id == *key),
            None => !checked.models.is_empty(),
        } {
            return;
        }
        self.request_agent(agent.to_owned(), false, Some(preview.token), model, cx);
    }

    fn request_agent(
        &mut self,
        agent: String,
        preview: bool,
        accept: Option<u32>,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = self.active;
        let Some(live) = &mut self.live else { return };
        let session = &self.sessions[id];
        if !session.is_draft()
            || (session.live.agent_id == agent
                && (session.live.checking.is_some() || session.live.checked.is_some()))
        {
            return;
        }
        let token = live.token();
        let picked_model = model.is_some();
        let request = Request::CheckAgent {
            agent: agent.clone(),
            project: session.project.clone(),
            token,
            preview,
            accept,
            model,
        };
        if self.send_host_for(id, request, cx) {
            self.composer.reset_model_filter();
            let session = &mut self.sessions[id];
            if preview {
                session.live.preview = Some(Box::new(AgentPreview {
                    options: None,
                    id: agent,
                    token,
                    checked: None,
                    error: None,
                }));
                cx.notify();
                return;
            }
            session.live.preview = None;
            session.agent = mark(&agent);
            session.live.picked_model = picked_model;
            session.live.picked_mode = false;
            session.live.agent_id = agent;
            session.live.clear_options();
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
        let remembered = (!path.is_empty()).then(|| path.clone());
        self.remember_live_project(remembered, cx);
        if !self.sessions[self.active].is_draft() || self.page != Page::Chat {
            self.new_session(Some(path), window, cx);
            return;
        }
        self.set_live_draft_project(self.active, path, cx);
        self.composer.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn set_live_draft_project(
        &mut self,
        id: usize,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let session = &mut self.sessions[id];
        if session.project != path {
            session.project = path;
            session.live.disconnect();
            session.live.agent_id.clear();
            session.agent = mark("");
            if id == self.active {
                if session.project.is_empty() {
                    self.composer.reset_launch_mode();
                }
                self.discard_prepared_session(cx);
            }
        }
        if id == self.active {
            self.check_initial_agent(cx);
        }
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
            Request::Visibility { .. }
            | Request::Service { .. }
            | Request::AddProject { .. }
            | Request::CheckAgent { .. }
            | Request::Open { .. }
            | Request::Detach { .. } => return Ok(request),
            Request::Page if self.sessions[id].live.synced => return Ok(request),
            Request::Context
            | Request::ThreadMedia { .. }
            | Request::Requests { .. }
            | Request::SideAsk { .. }
            | Request::SideClear { .. }
            | Request::SideUnqueue { .. }
            | Request::SideStop { .. } => {
                let slot = &self.sessions[id].live;
                return if slot.current() && !slot.archiving() {
                    Ok(request)
                } else {
                    Err("opening".into())
                };
            }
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
        if session.subagent_read_only()
            && (matches!(
                request,
                Request::Prompt { .. } | Request::Queue { .. } | Request::Resume
            ) || (matches!(request, Request::Cancel) && !session.host_info.subagent_can_cancel))
        {
            return Err("operation_restricted".into());
        }
        if session.archived
            && !matches!(
                request,
                Request::Prompt { .. } | Request::Queue { .. } | Request::Page
            )
        {
            return Err("operation_restricted".into());
        }
        if let Some(reason) = session.live_blocker() {
            return Err(reason.into());
        }
        if session.live.is_draft() {
            let Request::Prompt { text } = request else {
                return Err("session_not_started".into());
            };
            if session.live.checked.is_none() {
                return Err("select_agent".into());
            }
            let worktree = self
                .worktree_request_for_create(id)
                .map_err(str::to_owned)?;
            let _ = self.claim_prepared_handle_for_first_send(id, worktree.is_some(), false, false);
            let epoch = self.live.as_mut().unwrap().token();
            let session = &self.sessions[id];
            let checked = session.live.checked.as_ref().ok_or("select_agent")?;
            return Ok(Request::Create {
                epoch,
                project: session.project.clone(),
                agent: checked.id.clone(),
                model: checked.model.clone(),
                mode: checked.mode.clone(),
                worktree,
                text,
            });
        }
        Ok(request)
    }

    /// Keep open chats, the selected Overview session and pending reviews subscribed.
    /// Reopening a row gets a fresh snapshot with a new epoch.
    pub(crate) fn sync_live_sessions(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.host.as_ref().is_some_and(|host| host.ready) {
            return;
        }
        if self.session_controls.is_new_session_visible()
            && self.sessions.get(self.active).is_none_or(|s| !s.is_draft())
        {
            self.on_new_session_left(cx);
        }
        let linked_row = self
            .live_tasks_conversation_session_id()
            .and_then(|key| self.live.as_ref()?.rows.get(key).copied())
            .or_else(|| self.bot_terminal_row());
        let overview_row = self
            .overview_viewer_id()
            .and_then(|key| self.live.as_ref()?.rows.get(key).copied());
        for id in 0..self.sessions.len() {
            let visible = ((linked_row == Some(id) || overview_row == Some(id))
                && self.sessions[id].session_available())
                || self.sessions[id]
                    .needs_live_thread(self.page, self.active == id || self.split.contains(id));
            let slot = &self.sessions[id].live;
            let Some(key) = slot.key.as_ref() else {
                continue;
            };
            if visible && slot.epoch.is_none() && slot.error.is_none() && !slot.archiving() {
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
                self.sessions[id].live.launching = false;
                self.sessions[id].live.launching_worktree = false;
                self.sessions[id].finish_context_read(false);
                self.sessions[id].side_chat.detached();
                self.live_drafts.drop_row(id);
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
        self.check_initial_agent(cx);
        self.ensure_draft_options(cx);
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
            Update::Catalog { projects, sessions } => {
                if host.ready {
                    if !host.native {
                        return Err("unsupported_version");
                    }
                    // A new sidecar has validated the directory. Keep the existing UI
                    // selection, epochs and drafts, and resume deferred subscriptions.
                    host.native = false;
                    let cleanup = std::mem::take(&mut live.deferred_empty_cleanup);
                    live.update_project_catalog(projects)?;
                    self.update_session_catalog(sessions, window, cx)?;
                    self.sync_live_sessions(cx);
                    if cleanup {
                        self.remove_empty_sessions(cx);
                    }
                    self.load_live_account(cx);
                    self.load_live_hosting(cx);
                    self.ensure_session_browser_overview(cx);
                    self.sync_session_browser_focus(cx);
                    self.load_site_visits(cx);
                    if self.onboarding.is_some() {
                        self.ensure_onboarding_migration_detect(cx);
                    }
                    // The cold snapshot cannot see quotas held by live agents.
                    self.live_usage.limits_loaded = false;
                    self.live_usage.external_dirty = true;
                    self.ensure_live_plan_limits_loaded(cx);
                    self.refresh_live_agents_overview(cx);
                    self.ensure_draft_options(cx);
                    return Ok(());
                }
                live.update_project_catalog(projects)?;
                host.ready = true;
                live.deferred_empty_cleanup = host.native;
                let selected = live.startup_project.clone();
                self.update_session_catalog(sessions, window, cx)?;
                self.sync_live_sessions(cx);
                if !self.native_host() {
                    self.remove_empty_sessions(cx);
                }
                if let Some((id, path)) = selected
                    && !self.send_host_for(id, Request::AddProject { path }, cx)
                {
                    self.live.as_mut().unwrap().startup_project = None;
                }
                self.load_live_settings(cx);
                if !self.is_remote_workspace() {
                    self.load_live_account(cx);
                    if !self.native_host() {
                        self.load_live_hosting(cx);
                    }
                }
                if !window.is_visible() {
                    self.sync_host_visibility(false, cx);
                }
                self.ensure_session_browser_overview(cx);
                self.sync_session_browser_focus(cx);
            }
            Update::Agents {
                agents,
                discovering,
                default_agent,
            } => {
                if !host.ready {
                    return Err("unsupported_version");
                }
                live.discovering = discovering && !host.native;
                live.default_agent = default_agent;
                live.agents = Some(agents);
                // Losing a login or uninstalling a CLI invalidates a checked
                // draft. Never change the agent of an existing conversation.
                for row in &mut self.sessions {
                    if !row.is_draft() {
                        continue;
                    }
                    let invalid =
                        |id: &str| match live.agents().iter().find(|a| a.id == id).map(|a| a.state)
                        {
                            Some(Availability::AuthRequired) => Some("auth_required"),
                            Some(Availability::Missing) => Some("agent_unavailable"),
                            None if !discovering => Some("agent_unavailable"),
                            _ => None,
                        };
                    if let Some(preview) = &mut row.live.preview
                        && let Some(error) = invalid(&preview.id)
                    {
                        preview.checked = None;
                        preview.error = Some(error.into());
                    }
                    if (row.live.checked.is_some() || row.live.checking.is_some())
                        && let Some(error) = invalid(&row.live.agent_id)
                    {
                        row.live.clear_options();
                        row.live.checking = None;
                        row.live.checked = None;
                        row.live.error = Some(error.into());
                    }
                }
                self.check_initial_agent(cx);
            }
            Update::Project { id, project } => {
                let path = project.path.clone();
                live.add_project(project)?;
                live.startup_project.take_if(|(row, _)| *row == id);
                if id == self.active {
                    self.select_live_project(path, window, cx);
                } else {
                    self.remember_live_project(Some(path), cx);
                }
            }
            Update::Agent { id, token, agent } => {
                let row = self.sessions.get_mut(id).ok_or("invalid_session_id")?;
                if let Some(preview) = &mut row.live.preview
                    && preview.token == token
                    && preview.id == agent.id
                    && preview.error.is_none()
                {
                    if id == self.active
                        && let Some(previous) = preview.checked.as_deref()
                    {
                        self.composer.remap_model_highlight(previous, &agent);
                    }
                    preview.options = None;
                    preview.checked = Some(agent);
                    return Ok(());
                }
                if !row.live.accepts_agent(token) || row.live.agent_id != agent.id {
                    return Ok(());
                }
                // Cached choices let a draft be composed offline. The live client
                // checks identity and model again before accepting its first send.
                if agent.state == Availability::Available
                    || (host.native && agent.state == Availability::Unchecked)
                {
                    if id == self.active
                        && row.live.preview.is_none()
                        && let Some(previous) = row.live.checked.as_deref()
                    {
                        self.composer.remap_model_highlight(previous, &agent);
                    }
                    row.live.install_agent(token, agent);
                    if self.active == id {
                        self.ensure_draft_options(cx);
                        if !self.native_host() {
                            self.on_new_session_entered(id, cx);
                        }
                    }
                } else {
                    row.live.checking = None;
                    row.live.checked = None;
                    row.live.clear_options();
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
                let created_project = session.project_path.clone();
                row.apply_summary(session, self.theme.tr("Untitled session", "未命名会话"));
                self.composer.worktree.clear_after_create(&created_project);
                host.sessions
                    .get_mut(&id)
                    .ok_or("invalid_session_id")?
                    .prompt = None;
                self.sync_live_sessions(cx);
                self.settle_first_send_prepared(id, true, None, cx);
                self.load_session_control_state(id, cx);
            }
            Update::Accepted { id } => {
                let prompt = host
                    .sessions
                    .get_mut(&id)
                    .ok_or("invalid_session_id")?
                    .prompt
                    .take();
                if let Some(key) = prompt.and_then(|p| p.reply_card) {
                    self.sessions[id].reply_cards.settle(key, true);
                } else {
                    self.clear_live_draft_after_submit(id, cx);
                }
            }
            Update::SessionTitle {
                session,
                handle,
                title,
            } => {
                if let Some(&id) = live.rows.get(&session)
                    && let Some(row) = self.sessions.get_mut(id)
                    && row.live.live_handle() == Some(handle.as_str())
                    && row.live.session_key() == Some(session.as_str())
                {
                    self.sidebar
                        .animate_title(id, &row.title, &title, self.theme, cx);
                    row.title = title;
                }
            }
            Update::Summary { session } => {
                if !host.ready {
                    return Err("unsupported_version");
                }
                self.upsert_session_summary(session, window, cx)?;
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
        let attachment_error = match action.as_str() {
            "create" | "prompt" => self
                .host
                .as_ref()
                .and_then(|host| host.sessions.get(&id))
                .and_then(|state| state.prompt.as_ref()),
            "queue" => token.and_then(|token| row.queue.pending.get(&token)),
            _ => None,
        }
        .and_then(|message| message.attachment_error(&error, self.theme));
        match action.as_str() {
            "checkagent" => {
                if let Some(preview) = &mut row.live.preview
                    && Some(preview.token) == token
                {
                    preview.checked = None;
                    preview.options = None;
                    preview.error = Some(error);
                    return Ok(());
                }
                if !token.is_some_and(|token| row.live.accepts_agent(token)) {
                    return Ok(());
                }
                row.live.checked = None;
                row.live.clear_options();
                row.live.checking = None;
                row.live.error = Some(error.clone());
            }
            "open" | "snapshot" => {
                if row.live.epoch != epoch {
                    return Ok(());
                }
                row.live.synced = false;
                row.live.launching = false;
                row.live.launching_worktree = false;
                row.live.error = Some(error.clone());
                row.finish_context_read(true);
                row.side_chat.detached();
                self.requests.watch_failed(id);
                self.clear_page_state(id);
            }
            "create" => {
                if row.live.epoch != epoch || row.live.key.is_some() {
                    return Ok(());
                }
                row.live.epoch = None;
                row.live.launching = false;
                row.live.launching_worktree = false;
                if matches!(
                    error.as_str(),
                    "agent_unavailable" | "auth_required" | "project_unavailable"
                ) {
                    row.live.checked = None;
                    row.live.error = Some(error.clone());
                }
                self.restore_prompt(id, window, cx);
                self.settle_first_send_prepared(id, false, None, cx);
            }
            "prompt" => {
                row.stash.discard_interrupted();
                self.restore_prompt(id, window, cx);
            }
            "queue" => {
                if let Some(message) = token.and_then(|token| row.queue.pending.remove(&token)) {
                    self.return_submission(id, message, window, cx);
                }
            }
            "unqueue" => {
                if let Some(entry) = entry {
                    row.queue.editing.remove(&entry);
                }
            }
            "choose" => {
                // When the host already confirmed the permission and only the
                // browser failed to launch, keep the card locked until the
                // settling thread snapshot arrives.
                if error != "permission_browser_failed"
                    && let Some(state) = self.host.as_mut().and_then(|h| h.sessions.get_mut(&id))
                    && let Some(entry) = entry
                {
                    state.review_failed(&entry, row);
                }
            }
            "context" => row.finish_context_read(true),
            "threadmedia" => {
                if let Some(token) = token {
                    self.receive_thread_image(
                        id,
                        token,
                        crate::thread::images::MediaResult::Failed,
                        cx,
                    );
                }
                return Ok(());
            }
            "requests" => {
                if let Some(token) = token {
                    self.requests.receive(id, token, None);
                }
            }
            "sideask" | "sidestop" | "sideunqueue" | "sideclear" => {
                if let Some(token) = token {
                    self.side_ack(id, token, false, window, cx);
                }
                return Ok(());
            }
            "cancel" => row.stash.discard_interrupted(),
            "page" => {
                self.page_failed(id, &error, cx);
                return Ok(());
            }
            "addproject" => {
                if let Some(live) = &mut self.live {
                    live.startup_project.take_if(|(row, _)| *row == id);
                }
                self.check_initial_agent(cx);
            }
            "detach" | "sendnow" | "resume" | "retry" => {}
            _ => return Err("unsupported_version"),
        }
        self.notice(
            attachment_error.unwrap_or_else(|| label(&error, self.theme)),
            cx,
        );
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
            row.live.launching = false;
            row.live.launching_worktree = false;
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
        "connecting_project" => t.tr(
            "Folder selected. Connecting to local services…",
            "已选择文件夹，正在连接本机服务…",
        ),
        "detecting" => t.tr("Detecting agents…", "正在检测智能体…"),
        "checking" => t.tr("Checking agent and models…", "正在检查智能体和模型…"),
        "opening" => t.tr("Loading conversation…", "正在载入会话…"),
        "archiving" => t.tr("Archiving session…", "正在归档会话…"),
        "restoring" => t.tr("Restoring session…", "正在恢复会话…"),
        "deleting" => t.tr("Deleting session…", "正在删除会话…"),
        "archive_busy" => t.tr(
            "Finish active work, answer requests and clear the queue before archiving.",
            "请先结束运行中的任务、处理审批并清空队列再归档。",
        ),
        "starting" => t.tr("Starting agent…", "正在启动智能体…"),
        "select_project" => t.tr("Choose a project to start.", "请选择一个本地项目。"),
        "select_agent" => t.tr("Choose a local agent.", "请选择本机智能体。"),
        "missing_runtime" => t.tr(
            "Could not start the bundled host. Keep Oinas and its runtime folder together.",
            "无法启动随附的本机服务，请将 Oinas 与 runtime 文件夹放在一起。",
        ),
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
        "conflict" => t.tr(
            "This item changed. Refresh and try again.",
            "此项已更改，请刷新后重试。",
        ),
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
        "invalid_branch_name" => t.tr(
            "Git can't take this as a branch name. Check the worktree branch name first.",
            "Git 不接受这个分支名，请先修改工作树分支名。",
        ),
        "select_worktree_repo" => t.tr(
            "Select at least one repository for the worktree.",
            "请至少选择一个要创建工作树的仓库。",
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

    #[test]
    fn initial_agent_loads_only_the_usable_preference_before_opening_the_menu() {
        let mut live = Live {
            discovering: true,
            agents: Some(from_value(json!([
                {"id":"claude-code","name":"Claude","state":"missing","models":[],"modes":[]},
                {"id":"codex","name":"Codex","state":"available","models":[],"modes":[]},
                {"id":"antigravity","name":"Google Antigravity","state":"unchecked","models":[],"modes":[]}
            ])).unwrap()),
            default_agent: Some("antigravity".into()),
            ..Default::default()
        };
        let preferred = live.default_agent.as_deref();
        assert_eq!(live.initial_agent(preferred, false), Some("antigravity"));
        assert_eq!(live.initial_agent(Some("claude-code"), false), None);
        assert_eq!(live.initial_agent(Some("claude-code"), true), None);
        assert_eq!(live.initial_agent(None, false), None);
        live.discovering = false;
        assert_eq!(live.initial_agent(preferred, true), Some("antigravity"));
        assert_eq!(live.initial_agent(None, true), None);
        live.agents.as_mut().unwrap()[2].state = Availability::AuthRequired;
        assert_eq!(live.initial_agent(None, false), None);
        assert_eq!(live.initial_agent(preferred, false), None);
        assert_eq!(live.initial_agent(None, true), Some("codex"));
        assert_eq!(live.initial_agent(preferred, true), Some("codex"));
        assert_eq!(mark("antigravity~work"), "AntigravityMark");
    }

    fn saved() -> Session {
        let payload = json!({
            "v": 1, "op": "catalog", "projects": [{"name":"project","path":"/project","missing":false}],
            "sessions": [{"id":"saved","agentId":"codex","projectPath":"/project","title":"Earlier",
                "createdAt":2000, "updatedAt":4000,"permissionCount":2,"status":"awaiting_permission"}]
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
        session.apply_summary(sessions.remove(0), "Untitled session");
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
        assert!(!row.live.accepts_panel(Some(1)));
        assert_eq!(row.live.accept(None, 0), Err("unsupported_version"));
        assert_eq!(row.live.accept(Some(1), 1), Err("snapshot_failed"));
        assert_eq!(row.live.accept(Some(1), 0), Ok(true));
        assert!(row.live.accepts_panel(Some(1)));
        assert!(!row.live.accepts_panel(None));
        assert_eq!(row.live_blocker(), None);
        row.live.disconnect();
        assert_eq!(row.live.key.as_deref(), Some("saved"));
        assert_eq!(row.live_blocker(), Some("opening"));
        row.live.epoch = Some(2);
        assert_eq!(row.live.accept(Some(1), 0), Ok(false));
        assert_eq!(row.live_blocker(), Some("opening"));
        assert_eq!(row.live.accept(Some(2), 0), Ok(true));
        assert!(!row.live.accepts_panel(Some(1)));
        assert!(row.live.accepts_panel(Some(2)));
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
    fn option_pushes_follow_the_current_check_and_keep_valid_manual_choices() {
        let agent = |model: &str| -> Box<Agent> {
            from_value(json!({
                "id":"claude-code", "name":"Claude Code", "state":"available",
                "model":model, "models":[{"id":"one","name":"One"},{"id":"two","name":"Two"}],
                "mode":"ask", "modes":[{"id":"ask","name":"Ask"},{"id":"plan","name":"Plan"}]
            }))
            .unwrap()
        };
        let mut slot = Slot {
            checking: Some(7),
            ..Default::default()
        };
        slot.install_agent(7, agent("one"));
        assert!(slot.accepts_agent(7));
        assert!(!slot.accepts_agent(6));
        slot.install_agent(7, agent("two"));
        assert_eq!(slot.picker_agent().unwrap().label(false), Some("Two"));
        slot.picked_model = true;
        slot.picked_mode = true;
        slot.checked.as_mut().unwrap().mode = Some("plan".into());
        slot.install_agent(7, agent("one"));
        assert_eq!(slot.picker_agent().unwrap().label(false), Some("Two"));
        assert_eq!(slot.picker_agent().unwrap().label(true), Some("Plan"));
        let mut removed = agent("one");
        removed.models.pop();
        removed.modes.pop();
        slot.install_agent(7, removed);
        assert_eq!(slot.picker_agent().unwrap().label(false), Some("One"));
        assert_eq!(slot.picker_agent().unwrap().label(true), Some("Ask"));
        assert!(!slot.picked_model && !slot.picked_mode);
        slot.begin_creation(8);
        assert!(!slot.accepts_agent(7));
        slot.disconnect();
        assert!(!slot.accepts_agent(7));
    }

    #[test]
    fn a_draft_requires_a_checked_agent_and_creation_blocks_a_second_prompt() {
        let mut row = draft();
        assert_eq!(row.live_blocker(), Some("select_agent"));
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
        assert_eq!(agent.mode_look(), ModeLook::Asks);
        assert!(!agent.mode_look().is_alert());
        agent.mode = Some("agent-full-access".into());
        assert_eq!(agent.mode_look(), ModeLook::Full);
        assert!(agent.mode_look().is_alert());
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
                worktree: None,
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

    #[test]
    fn summary_unread_syncs_explicit_state_and_preserves_legacy_payloads() {
        let make = |extra: serde_json::Value| -> Summary {
            let mut record = json!({
                "id": "saved",
                "agentId": "codex",
                "projectPath": "/project",
                "title": "Earlier",
                "createdAt": 2000,
                "updatedAt": 4000,
                "permissionCount": 0,
                "status": "closed"
            });
            record
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            from_value(record).unwrap()
        };

        let mut row = draft();
        row.apply_summary(make(json!({"unread": true})), "Untitled session");
        assert!(row.unread);
        // Legacy summary without `unread` keeps prior state intact.
        row.apply_summary(make(json!({})), "Untitled session");
        assert!(row.unread);
        // Explicit `unread: false` clears the flag on reconnect or read.
        row.apply_summary(make(json!({"unread": false})), "Untitled session");
        assert!(!row.unread);
        // Archiving always clears unread even if an old payload carried it.
        row.apply_summary(
            make(json!({"unread": true, "archivedAt": 5000})),
            "Untitled session",
        );
        assert!(row.archived && !row.unread);
    }

    #[test]
    fn permission_browser_failed_frame_and_labels_stay_visible_and_safe() {
        let Update::Failure(failure) = from_value::<Response>(json!({
            "v": 1,
            "op": "failure",
            "id": 2,
            "action": "choose",
            "entry": "auth-1",
            "error": "permission_browser_failed"
        }))
        .unwrap()
        .update
        else {
            panic!("Expected failure")
        };
        assert_eq!(failure.id, 2);
        assert_eq!(failure.action, "choose");
        assert_eq!(failure.entry.as_deref(), Some("auth-1"));
        assert_eq!(failure.error, "permission_browser_failed");

        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(
            label("permission_browser_failed", zh),
            "请求已确认，浏览器未能打开，请让智能体重新发起请求"
        );
        assert_eq!(
            label("permission_browser_failed", en),
            "Request confirmed, but the browser could not be opened. Ask the agent to send the request again."
        );
    }

    #[test]
    fn summary_prs_sync_modern_legacy_and_clear_on_detach() {
        use crate::sidebar::rows::{SessionPrState, summarize_session_prs};

        let make = |extra: serde_json::Value| -> Summary {
            let mut record = json!({
                "id": "sess-pr",
                "agentId": "codex",
                "projectPath": "/project",
                "title": "PR sync",
                "createdAt": 2000,
                "updatedAt": 4000,
                "permissionCount": 0,
                "status": "ready"
            });
            record
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            from_value(record).unwrap()
        };

        let mut row = draft();
        // Modern `prs` list preserves state priority, failing flag, and deduplicates by URL.
        let Update::Summary { session } = from_value::<Response>(json!({
            "v": 1,
            "op": "summary",
            "session": {
                "id": "sess-pr",
                "agentId": "codex",
                "projectPath": "/project",
                "title": "PR sync",
                "createdAt": 2000,
                "updatedAt": 4000,
                "permissionCount": 0,
                "status": "ready",
                "prs": [
                    {
                        "url": "https://github.com/octo/kettu/pull/42",
                        "owner": "octo",
                        "repo": "kettu",
                        "number": 42,
                        "state": "open",
                        "failing": true
                    },
                    {
                        "url": "https://github.com/octo/kettu/pull/42",
                        "owner": "octo",
                        "repo": "kettu",
                        "number": 42,
                        "state": "draft",
                        "failing": false
                    },
                    {
                        "url": "https://github.com/octo/kettu/pull/43",
                        "owner": "octo",
                        "repo": "kettu",
                        "number": 43,
                        "state": null,
                        "failing": false
                    }
                ]
            }
        }))
        .unwrap()
        .update
        else {
            panic!("Expected summary")
        };
        row.apply_summary(session, "Untitled session");
        assert_eq!(row.live.prs().len(), 2);
        let badge = summarize_session_prs(row.live.prs()).expect("badge");
        assert_eq!(badge.top_state, Some(SessionPrState::Open));
        assert_eq!(badge.count, 2);
        assert_eq!(badge.failing_count, 1);

        // Explicit empty `prs: []` overrides legacy `pr` and clears the badge.
        row.apply_summary(
            make(json!({
                "prs": [],
                "pr": {
                    "number": 18,
                    "state": "merged",
                    "url": "https://github.com/octo/kettu/pull/18"
                }
            })),
            "Untitled session",
        );
        assert!(row.live.prs().is_empty());

        // Legacy single `pr` populates the badge when `prs` is omitted.
        row.apply_summary(
            make(json!({
                "pr": {
                    "number": 18,
                    "state": "merged",
                    "url": "https://github.com/octo/kettu/pull/18"
                }
            })),
            "Untitled session",
        );
        assert_eq!(row.live.prs().len(), 1);
        assert_eq!(row.live.prs()[0].number, 18);
        assert_eq!(row.live.prs()[0].state, Some(SessionPrState::Merged));

        // Subsequent summary with neither `prs` nor `pr` clears the detached badge.
        row.apply_summary(make(json!({})), "Untitled session");
        assert!(row.live.prs().is_empty());
    }

    #[test]
    fn create_request_serializes_multi_repo_worktree_and_select_repo_label() {
        let req = Request::Create {
            epoch: 3,
            project: "/ws".into(),
            agent: "codex".into(),
            model: None,
            mode: None,
            worktree: Some(crate::composer::worktree::CreateWorktree::New {
                base: "main".into(),
                branch: Some("kettu/multi".into()),
                repositories: Some(vec!["/ws/web".into(), "/ws/api".into()]),
            }),
            text: "build feature".into(),
        };
        let wire = to_value(CommandLine {
            v: VERSION,
            id: 7,
            request: req,
        })
        .unwrap();
        assert_eq!(
            wire["worktree"],
            json!({
                "base": "main",
                "branch": "kettu/multi",
                "repositories": ["/ws/web", "/ws/api"]
            })
        );
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme { zh: true, ..en };
        assert_eq!(
            label("select_worktree_repo", en),
            "Select at least one repository for the worktree."
        );
        assert_eq!(
            label("select_worktree_repo", zh),
            "请至少选择一个要创建工作树的仓库。"
        );
    }

    #[test]
    fn launching_state_spans_create_to_first_snapshot_and_clears_on_sync_or_disconnect() {
        let mut row = draft();
        assert!(!row.is_starting());
        assert!(!row.is_preparing_worktree());

        row.live.begin_creation(4);
        row.live.set_launching_worktree(true);
        assert!(row.live.is_launching());
        assert!(row.is_starting());
        assert!(row.is_preparing_worktree());

        // `Update::Created` delivers a summary before `open()` finishes syncing.
        let summary: Summary = from_value(json!({
            "id": "created-1",
            "agentId": "codex",
            "projectPath": "/project",
            "title": "New task",
            "createdAt": 1000,
            "updatedAt": 1000,
            "permissionCount": 0,
            "status": "starting"
        }))
        .unwrap();
        row.apply_summary(summary, "Untitled session");
        assert!(row.live.is_launching());
        assert!(row.is_starting());

        // Accepting the initial thread snapshot clears the creation flag; host `Starting` still counts.
        assert_eq!(row.live.accept(Some(4), 0), Ok(true));
        assert!(!row.live.is_launching());
        assert!(!row.is_preparing_worktree());
        assert!(row.is_starting());

        row.host_info.status = Some(Status::Running);
        assert!(!row.is_starting());

        // Disconnect or error clears launching state cleanly.
        row.live.begin_creation(5);
        row.live.set_launching_worktree(true);
        assert!(row.is_starting());
        row.live.disconnect();
        assert!(!row.live.is_launching());
        assert!(!row.is_preparing_worktree());
    }
}
