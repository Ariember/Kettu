//! Live session worktree management (`worktrees.inspect`, `worktrees.setupLog`,
//! direct `worktrees.retrySetup`/`worktrees.skipSetup`, confirmed `worktrees.remove`,
//! `worktrees.addRepository`) plus project worktree settings, repository discovery /
//! deep scan, icon detection, MCP overview, and host folder browser panels.
pub(crate) mod folders;
pub(crate) mod icons;
mod project;
pub(crate) mod settings;
mod view;

use crate::{Pane, Workbench, terminal_live::CloseAllOutcome, ui::Theme};
use gpui::{AnyElement, Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};

const MAX_CLIENT_LOG_CHARS: usize = 24_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum PanelMode {
    #[default]
    SessionWorktree,
    WorktreeSettings {
        project_path: String,
        project_name: String,
    },
    ProjectConfig {
        project_path: String,
        project_name: String,
    },
    FolderBrowser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum WorktreePhase {
    Creating,
    Setup,
    SetupFailed,
    Ready,
    Missing,
    Removed,
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum FailureStage {
    Copy,
    Setup,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum RemovalChoice {
    Branch,
    #[default]
    Worktree,
    AtStake,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorktreeFailure {
    pub stage: FailureStage,
    pub exit_code: Option<i64>,
    pub message: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorktreeRepo {
    pub name: String,
    pub exists: bool,
    pub branch_exists: bool,
    pub head: Option<String>,
    pub uncommitted: usize,
    pub unpushed: usize,
    pub merged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AddableWorktreeRepo {
    pub handle: String,
    pub name: String,
    #[serde(default)]
    pub location: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorktreeSnapshot {
    pub branch: String,
    pub base: String,
    pub base_oid: Option<String>,
    pub path_display: String,
    pub state: WorktreePhase,
    pub exists: bool,
    pub branch_exists: bool,
    pub head: Option<String>,
    pub uncommitted: usize,
    pub unpushed: usize,
    pub merged: bool,
    #[serde(default)]
    pub unsaved_head: bool,
    #[serde(default)]
    pub unlisted: bool,
    pub other_sessions: usize,
    #[serde(default)]
    pub other_session_titles: Vec<String>,
    pub can_retry_setup: bool,
    pub can_skip_setup: bool,
    pub can_view_setup_log: bool,
    #[serde(default)]
    pub can_remove: bool,
    #[serde(default)]
    pub removal_choice: RemovalChoice,
    pub failure: Option<WorktreeFailure>,
    #[serde(default)]
    pub repositories: Vec<WorktreeRepo>,
    #[serde(default)]
    pub repositories_omitted: usize,
    #[serde(default)]
    pub addable_repositories: Vec<AddableWorktreeRepo>,
    #[serde(default)]
    pub kept_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum InspectResponse {
    None,
    Worktree {
        version: u32,
        worktree: Box<WorktreeSnapshot>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RemovedWorktreeSummary {
    pub branch: String,
    pub state: WorktreePhase,
    pub deleted_branch: bool,
    pub kept_reasons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitRefusedError {
    pub message: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum RemoveResponse {
    #[serde(rename_all = "camelCase")]
    Removed {
        branch: String,
        state: WorktreePhase,
        deleted_branch: bool,
        #[serde(default)]
        kept_reasons: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    GitRefused {
        message: String,
        #[serde(default)]
        truncated: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupLogResponse {
    version: u32,
    log: String,
    end: u32,
    reset: bool,
    #[serde(default)]
    truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum PushEvent {
    Changed,
    Invalidated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorktreeAction {
    RetrySetup,
    SkipSetup,
    RemoveKeepBranch,
    RemoveDeleteBranch,
    AddRepository,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RemoveConfirmState {
    pub version: u32,
    pub stop_others: bool,
    pub conflict: bool,
    pub git_refused: Option<GitRefusedError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingAction {
    pub token: u32,
    pub action: WorktreeAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Snapshot {
    None,
    Worktree(Box<WorktreeSnapshot>),
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) visible: bool,
    pub(crate) owner: Option<usize>,
    pub(super) mode: PanelMode,
    pub(super) bound_row: Option<usize>,
    pub(super) loading: bool,
    inspect_token: Option<u32>,
    dirty: bool,
    open_remove_after_inspect: bool,
    pub(super) version: u32,
    pub(super) snapshot: Option<Snapshot>,
    pub(super) error: Option<String>,
    pub(super) action_pending: Option<PendingAction>,
    pub(super) action_error: Option<String>,
    pub(super) remove_confirm: Option<RemoveConfirmState>,
    pub(super) remove_killing_terminals: bool,
    pub(super) log_open: bool,
    pub(super) log_loading: bool,
    log_token: Option<u32>,
    pub(super) log_error: Option<String>,
    pub(super) log_text: Option<String>,
    log_end: Option<u32>,
    pub(super) log_truncated: bool,
    settings: settings::SettingsState,
    project: project::ProjectState,
    folders: folders::FolderBrowserState,
    touch_tokens: HashSet<u32>,
}

impl State {
    fn reset_row_data(&mut self) {
        self.loading = false;
        self.inspect_token = None;
        self.dirty = false;
        self.open_remove_after_inspect = false;
        self.version = 0;
        self.snapshot = None;
        self.error = None;
        self.action_pending = None;
        self.action_error = None;
        self.remove_confirm = None;
        self.remove_killing_terminals = false;
        self.clear_log();
    }

    fn clear_log(&mut self) {
        self.log_open = false;
        self.log_loading = false;
        self.log_token = None;
        self.log_error = None;
        self.log_text = None;
        self.log_end = None;
        self.log_truncated = false;
    }

    pub(super) fn bind_row(&mut self, row: usize) {
        if self.bound_row != Some(row) {
            self.reset_row_data();
            self.bound_row = Some(row);
        }
    }

    pub(super) fn current_worktree(&self) -> Option<&WorktreeSnapshot> {
        match &self.snapshot {
            Some(Snapshot::Worktree(wt)) => Some(wt),
            _ => None,
        }
    }

    pub(crate) fn addable_repositories(&self) -> &[AddableWorktreeRepo] {
        self.current_worktree()
            .map_or(&[], |wt| wt.addable_repositories.as_slice())
    }

    pub(crate) fn adding_repository(&self) -> bool {
        self.action_pending
            .is_some_and(|pending| pending.action == WorktreeAction::AddRepository)
    }

    fn needs_inspect(&self) -> bool {
        !self.loading
            && self.action_pending.is_none()
            && (self.dirty || (self.snapshot.is_none() && self.error.is_none()))
    }

    fn apply_inspect_payload(&mut self, payload: InspectResponse) {
        match payload {
            InspectResponse::None => {
                self.version = 0;
                self.snapshot = Some(Snapshot::None);
                self.error = None;
                self.action_error = None;
                self.remove_confirm = None;
                self.open_remove_after_inspect = false;
                self.clear_log();
            }
            InspectResponse::Worktree { version, worktree } => {
                let want_remove = self.open_remove_after_inspect && worktree.can_remove;
                self.open_remove_after_inspect = false;
                if want_remove {
                    self.remove_confirm = Some(RemoveConfirmState {
                        version,
                        stop_others: false,
                        conflict: false,
                        git_refused: None,
                    });
                } else if let Some(confirm) = &mut self.remove_confirm {
                    if !worktree.can_remove {
                        self.remove_confirm = None;
                    } else if confirm.version != version {
                        confirm.version = version;
                        confirm.stop_others = false;
                        confirm.conflict = false;
                        confirm.git_refused = None;
                    }
                }
                if !worktree.can_view_setup_log {
                    self.clear_log();
                } else if self.version != version {
                    // Snapshot version changed: invalidate incremental log cursor.
                    self.log_end = None;
                    self.log_token = None;
                    self.log_loading = false;
                }
                self.version = version;
                self.snapshot = Some(Snapshot::Worktree(worktree));
                self.error = None;
                self.action_error = None;
            }
        }
    }

    fn receive_push(&mut self, id: usize, result: Result<Value, String>) -> bool {
        if self.bound_row != Some(id) {
            return false;
        }
        let Ok(value) = result else {
            return false;
        };
        if serde_json::from_value::<PushEvent>(value).is_err() {
            return false;
        }
        self.dirty = true;
        true
    }

    fn receive_inspect(&mut self, id: usize, token: u32, result: Result<Value, String>) -> bool {
        if self.bound_row != Some(id) || self.inspect_token != Some(token) {
            return false;
        }
        self.inspect_token = None;
        self.loading = false;
        self.dirty = false;
        match result {
            Ok(value) => match serde_json::from_value::<InspectResponse>(value) {
                Ok(parsed) => self.apply_inspect_payload(parsed),
                Err(_) => self.error = Some("request_failed".into()),
            },
            Err(code) => {
                self.error = Some(code);
            }
        }
        true
    }

    fn receive_action(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> Option<(
        WorktreeAction,
        Result<Option<RemovedWorktreeSummary>, String>,
    )> {
        if self.bound_row != Some(id) {
            return None;
        }
        let pending = self.action_pending?;
        if pending.token != token {
            return None;
        }
        self.action_pending = None;
        match pending.action {
            WorktreeAction::RemoveKeepBranch | WorktreeAction::RemoveDeleteBranch => match result {
                Ok(value) => match serde_json::from_value::<RemoveResponse>(value) {
                    Ok(RemoveResponse::Removed {
                        branch,
                        state,
                        deleted_branch,
                        kept_reasons,
                    }) => {
                        self.remove_confirm = None;
                        self.dirty = true;
                        self.action_error = None;
                        Some((
                            pending.action,
                            Ok(Some(RemovedWorktreeSummary {
                                branch,
                                state,
                                deleted_branch,
                                kept_reasons,
                            })),
                        ))
                    }
                    Ok(RemoveResponse::GitRefused { message, truncated }) => {
                        if let Some(confirm) = &mut self.remove_confirm {
                            confirm.git_refused = Some(GitRefusedError { message, truncated });
                        }
                        self.action_error = None;
                        Some((pending.action, Err("git_refused".to_owned())))
                    }
                    Err(_) => {
                        let code = "request_failed".to_owned();
                        self.action_error = Some(code.clone());
                        Some((pending.action, Err(code)))
                    }
                },
                Err(code) => {
                    if code == "conflict" {
                        if let Some(confirm) = &mut self.remove_confirm {
                            confirm.conflict = true;
                            confirm.git_refused = None;
                        }
                        self.dirty = true;
                    }
                    self.action_error = Some(code.clone());
                    Some((pending.action, Err(code)))
                }
            },
            WorktreeAction::RetrySetup
            | WorktreeAction::SkipSetup
            | WorktreeAction::AddRepository => match result {
                Ok(value) => match serde_json::from_value::<InspectResponse>(value) {
                    Ok(parsed) => {
                        self.apply_inspect_payload(parsed);
                        Some((pending.action, Ok(None)))
                    }
                    Err(_) => {
                        let code = "request_failed".to_owned();
                        self.action_error = Some(code.clone());
                        Some((pending.action, Err(code)))
                    }
                },
                Err(code) => {
                    if code == "conflict" {
                        self.dirty = true;
                    }
                    self.action_error = Some(code.clone());
                    Some((pending.action, Err(code)))
                }
            },
        }
    }

    fn receive_log(&mut self, id: usize, token: u32, result: Result<Value, String>) -> bool {
        if self.bound_row != Some(id) || self.log_token != Some(token) {
            return false;
        }
        self.log_token = None;
        self.log_loading = false;
        match result {
            Ok(value) => match serde_json::from_value::<SetupLogResponse>(value) {
                Ok(resp) if resp.version == self.version => {
                    let (next, truncated) = append_capped_log(
                        self.log_text.take(),
                        &resp.log,
                        resp.reset,
                        resp.truncated,
                    );
                    self.log_text = Some(next);
                    self.log_end = Some(resp.end);
                    self.log_truncated = if resp.reset {
                        truncated
                    } else {
                        self.log_truncated || truncated
                    };
                    self.log_error = None;
                }
                Ok(_) => {
                    // Response belongs to an older snapshot version; ignore stale log.
                }
                Err(_) => {
                    self.log_error = Some("request_failed".into());
                }
            },
            Err(code) => {
                self.log_error = Some(code);
            }
        }
        true
    }

    pub(crate) fn owns_project_token(&self, token: u32) -> bool {
        token != 0
            && (self.touch_tokens.contains(&token)
                || self.settings.owns_token(token)
                || self.project.owns_token(token)
                || self.folders.owns_token(token))
    }
}

fn append_capped_log(
    existing: Option<String>,
    chunk: &str,
    reset: bool,
    chunk_truncated: bool,
) -> (String, bool) {
    let mut combined = if reset {
        chunk.to_owned()
    } else {
        let mut buf = existing.unwrap_or_default();
        buf.push_str(chunk);
        buf
    };
    let mut truncated = chunk_truncated;
    let char_count = combined.chars().count();
    if char_count > MAX_CLIENT_LOG_CHARS {
        let skip = char_count - MAX_CLIENT_LOG_CHARS;
        if let Some((byte_idx, _)) = combined.char_indices().nth(skip) {
            combined = combined[byte_idx..].to_owned();
        }
        truncated = true;
    }
    (combined, truncated)
}

pub(super) fn error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "conflict" => t.tr(
            "Worktree state changed since it was inspected. Check again before retrying.",
            "工作树状态在检查后发生了变化，请重新检查后再操作。",
        ),
        "not_found" => t.tr(
            "This session no longer has a bound worktree.",
            "当前会话已没有绑定的独立工作树。",
        ),
        "session_not_started" | "session_closed" => t.tr(
            "The session is not active on the local service.",
            "当前会话未在本机服务中处于活动状态。",
        ),
        "operation_restricted" => t.tr(
            "This action is not permitted in the current state.",
            "当前状态下不允许执行此操作。",
        ),
        "project_unavailable" => t.tr(
            "This project is no longer available. Refresh and try again.",
            "该项目已不可用，请刷新后重试。",
        ),
        "invalid_request" => t.tr(
            "Check the entered value and try again.",
            "请检查输入内容后重试。",
        ),
        other => crate::host::live::label(other, t),
    }
}

impl Workbench {
    pub(crate) fn active_session_has_worktree(&self) -> bool {
        self.sessions.get(self.active).is_some_and(|session| {
            session
                .worktree
                .as_ref()
                .is_some_and(|wt| !wt.path.is_empty() && !wt.branch.is_empty())
        })
    }

    pub(crate) fn open_live_worktree_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_live_worktree_panel(false, window, cx);
    }

    pub(crate) fn open_live_worktree_remove(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_live_worktree_panel(true, window, cx);
    }

    fn open_live_worktree_panel(
        &mut self,
        open_remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active >= self.sessions.len() {
            return;
        }
        if self.live.is_none() {
            self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
            return;
        }
        if !self.active_session_has_worktree() {
            self.notice(
                self.theme.tr(
                    "This session is not using an isolated worktree.",
                    "当前会话未使用独立工作树。",
                ),
                cx,
            );
            return;
        }
        self.live_worktrees.mode = PanelMode::SessionWorktree;
        self.live_worktrees.visible = true;
        self.live_worktrees.owner = Some(self.active);
        self.live_worktrees.bind_row(self.active);
        self.live_worktrees.dirty = true;
        self.live_worktrees.open_remove_after_inspect = open_remove;
        self.close_turn_review(cx);
        self.show_pane(Some(Pane::Git), cx);
        self.focus_panel(window, cx);
        if open_remove {
            self.load_terminals(cx);
        }
        self.request_worktree_inspect(cx);
        cx.notify();
    }

    pub(crate) fn touch_live_project(&mut self, project_path: &str, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        let Some(handle) = self
            .live
            .as_ref()
            .and_then(|live| live.project_handle(project_path))
            .map(str::to_owned)
        else {
            return;
        };
        if let Some(token) = self.send_service(
            "projects",
            0,
            json!({ "action": "touch", "handle": handle }),
            cx,
        ) {
            self.live_worktrees.touch_tokens.insert(token);
        }
    }

    pub(crate) fn owns_worktree_project_token(&self, id: usize, token: u32) -> bool {
        id == 0 && self.live_worktrees.owns_project_token(token)
    }

    /// Routes `"projects"` service replies and `deepScanProgress` pushes belonging to
    /// `worktrees_live` (settings, project config, deep scan, icon detection, MCP,
    /// folder browser, and `projects.touch`). Returns `true` if handled.
    pub(crate) fn receive_worktree_project_event(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if id != 0 {
            return false;
        }
        if token == 0 {
            if let Ok(data) = &result
                && data["event"] == "deepScanProgress"
            {
                if self.live_worktrees.project.receive_deep_scan_progress(data) {
                    cx.notify();
                }
                return true;
            }
            return false;
        }
        if self.live_worktrees.touch_tokens.remove(&token) {
            return true;
        }
        if self.live_worktrees.settings.owns_token(token) {
            self.receive_worktree_settings_reply(token, result, cx);
            return true;
        }
        if self.live_worktrees.project.owns_token(token) {
            self.receive_project_config_reply(token, result, cx);
            return true;
        }
        if self.live_worktrees.folders.owns_token(token) {
            self.receive_folder_browser_reply(token, result, cx);
            return true;
        }
        false
    }

    pub(crate) fn render_live_worktree_info(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.live_worktrees.mode.clone() {
            PanelMode::SessionWorktree => {
                self.ensure_worktree_loaded(cx);
                view::render(self, width, height, cx)
            }
            PanelMode::WorktreeSettings {
                project_path,
                project_name,
            } => {
                self.sync_worktree_settings_inputs(window, cx);
                settings::render(self, &project_path, &project_name, width, height, cx)
            }
            PanelMode::ProjectConfig {
                project_path,
                project_name,
            } => {
                self.sync_project_config_inputs(window, cx);
                project::render(self, &project_path, &project_name, width, height, cx)
            }
            PanelMode::FolderBrowser => {
                self.sync_folder_browser_inputs(window, cx);
                folders::render(self, width, height, cx)
            }
        }
    }

    pub(crate) fn receive_worktrees(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id != self.active || self.live_worktrees.bound_row != Some(id) {
            return;
        }
        if token == 0 {
            if self.live_worktrees.receive_push(id, result) {
                if self.live_worktrees.visible
                    && matches!(self.live_worktrees.mode, PanelMode::SessionWorktree)
                    && self.live_worktrees.needs_inspect()
                {
                    self.request_worktree_inspect(cx);
                }
                cx.notify();
            }
            return;
        }
        if self.live_worktrees.inspect_token == Some(token) {
            if self.live_worktrees.receive_inspect(id, token, result) {
                cx.notify();
            }
            return;
        }
        if self
            .live_worktrees
            .action_pending
            .is_some_and(|pending| pending.token == token)
        {
            if let Some((action, outcome)) = self.live_worktrees.receive_action(id, token, result) {
                let t = self.theme;
                match outcome {
                    Ok(Some(removed)) => {
                        let deleted_branch =
                            removed.deleted_branch || removed.state == WorktreePhase::Gone;
                        let msg = if !removed.kept_reasons.is_empty() {
                            removed.kept_reasons.join("; ")
                        } else if deleted_branch {
                            if t.zh {
                                format!("已删除工作树及分支「{}」。", removed.branch)
                            } else {
                                format!("Removed worktree and branch “{}”.", removed.branch)
                            }
                        } else if action == WorktreeAction::RemoveDeleteBranch {
                            if t.zh {
                                format!("已删除工作树，分支「{}」已保留。", removed.branch)
                            } else {
                                format!("Removed worktree; kept branch “{}”.", removed.branch)
                            }
                        } else {
                            t.tr("Removed worktree folder.", "已删除工作树目录。")
                                .to_owned()
                        };
                        self.notice(msg, cx);
                        if self.live_git.is_bound_session(self.active) {
                            self.live_git.refresh();
                        }
                        self.request_worktree_inspect(cx);
                    }
                    Ok(None) => {
                        let msg = match action {
                            WorktreeAction::RetrySetup => {
                                t.tr("Retrying worktree setup…", "正在重新初始化工作树…")
                            }
                            WorktreeAction::SkipSetup => t.tr(
                                "Skipped setup. Session can continue.",
                                "已跳过初始化，会话可继续。",
                            ),
                            WorktreeAction::AddRepository => {
                                t.tr("Added repository to worktree.", "已将仓库加入当前工作树。")
                            }
                            WorktreeAction::RemoveKeepBranch
                            | WorktreeAction::RemoveDeleteBranch => {
                                t.tr("Worktree updated.", "工作树状态已更新。")
                            }
                        };
                        self.notice(msg, cx);
                        if action == WorktreeAction::AddRepository
                            && self.live_git.is_bound_session(self.active)
                        {
                            self.live_git.refresh_repositories();
                        }
                        if action == WorktreeAction::RetrySetup && self.live_worktrees.log_open {
                            self.live_worktrees.log_text = None;
                            self.live_worktrees.log_end = None;
                            self.live_worktrees.log_truncated = false;
                            self.live_worktrees.log_error = None;
                            self.request_worktree_setup_log(true, cx);
                        }
                    }
                    Err(code) => {
                        if code == "conflict"
                            && !matches!(
                                action,
                                WorktreeAction::RemoveKeepBranch
                                    | WorktreeAction::RemoveDeleteBranch
                            )
                        {
                            self.request_worktree_inspect(cx);
                        }
                    }
                }
                cx.notify();
            }
            return;
        }
        if self.live_worktrees.log_token == Some(token)
            && self.live_worktrees.receive_log(id, token, result)
        {
            cx.notify();
        }
    }

    pub(crate) fn ensure_worktree_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.active >= self.sessions.len() {
            return;
        }
        if self.live_worktrees.owner != Some(self.active)
            || self.live_worktrees.bound_row != Some(self.active)
        {
            self.live_worktrees.owner = Some(self.active);
            self.live_worktrees.bind_row(self.active);
        }
        if !self.services_ready() {
            return;
        }
        if !self.active_session_has_worktree() {
            self.live_worktrees.snapshot = Some(Snapshot::None);
            self.live_worktrees.error = None;
            self.live_worktrees.remove_confirm = None;
            self.live_worktrees.clear_log();
            return;
        }
        if self.live_worktrees.needs_inspect() {
            self.request_worktree_inspect(cx);
        }
    }

    pub(super) fn request_worktree_inspect(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.active_session_has_worktree() {
            return;
        }
        self.live_worktrees.bind_row(self.active);
        if let Some(token) =
            self.send_service("worktrees", self.active, json!({ "action": "inspect" }), cx)
        {
            self.live_worktrees.loading = true;
            self.live_worktrees.inspect_token = Some(token);
            self.live_worktrees.dirty = false;
            self.live_worktrees.action_error = None;
            if let Some(confirm) = &mut self.live_worktrees.remove_confirm {
                confirm.conflict = false;
                confirm.git_refused = None;
            }
            cx.notify();
        }
    }

    pub(super) fn close_live_worktree_info(&mut self, cx: &mut Context<Self>) {
        self.live_worktrees.visible = false;
        self.live_worktrees.remove_confirm = None;
        self.live_worktrees.mode = PanelMode::SessionWorktree;
        cx.notify();
    }

    /// Direct setup retry matching upstream `worktree-state.tsx` (no extra confirmation dialog).
    pub(super) fn retry_worktree_setup(&mut self, cx: &mut Context<Self>) {
        self.run_direct_setup_action(WorktreeAction::RetrySetup, cx);
    }

    /// Direct setup skip matching upstream `worktree-state.tsx` (no extra confirmation dialog).
    pub(super) fn skip_worktree_setup(&mut self, cx: &mut Context<Self>) {
        self.run_direct_setup_action(WorktreeAction::SkipSetup, cx);
    }

    fn run_direct_setup_action(&mut self, action: WorktreeAction, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_worktrees.action_pending.is_some()
        {
            return;
        }
        let version = self.live_worktrees.version;
        let allowed = self.live_worktrees.current_worktree().is_some_and(|wt| {
            version != 0
                && match action {
                    WorktreeAction::RetrySetup => wt.can_retry_setup,
                    WorktreeAction::SkipSetup => wt.can_skip_setup,
                    _ => false,
                }
        });
        if !allowed {
            return;
        }
        let wire_action = match action {
            WorktreeAction::RetrySetup => "retrySetup",
            WorktreeAction::SkipSetup => "skipSetup",
            _ => return,
        };
        let payload = json!({
            "action": wire_action,
            "version": version,
        });
        if let Some(token) = self.send_service("worktrees", self.active, payload, cx) {
            self.live_worktrees.action_pending = Some(PendingAction { token, action });
            self.live_worktrees.action_error = None;
            cx.notify();
        }
    }

    /// Opens the upstream-matching `RemoveWorktreeDialog` confirmation section and
    /// preloads active worktree terminals so they can be closed before removal.
    pub(super) fn open_remove_worktree_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_worktrees.action_pending.is_some()
            || self.live_worktrees.remove_killing_terminals
        {
            return;
        }
        let version = self.live_worktrees.version;
        let can_remove = self
            .live_worktrees
            .current_worktree()
            .is_some_and(|wt| wt.can_remove && version != 0);
        if !can_remove {
            return;
        }
        self.load_terminals(cx);
        self.live_worktrees.action_error = None;
        self.live_worktrees.remove_confirm = Some(RemoveConfirmState {
            version,
            stop_others: false,
            conflict: false,
            git_refused: None,
        });
        cx.notify();
    }

    pub(super) fn toggle_remove_stop_others(&mut self, checked: bool, cx: &mut Context<Self>) {
        if let Some(confirm) = &mut self.live_worktrees.remove_confirm {
            confirm.stop_others = checked;
            cx.notify();
        }
    }

    pub(super) fn cancel_remove_worktree_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_worktrees.action_pending.is_some()
            || self.live_worktrees.remove_killing_terminals
        {
            return;
        }
        self.live_worktrees.remove_confirm = None;
        self.live_worktrees.action_error = None;
        cx.notify();
    }

    /// Terminates live terminals attached to the active session's worktree or any other
    /// session row sharing that worktree folder, using existing `terminal_live` helpers.
    fn close_worktree_terminals_for_remove(&mut self, cx: &mut Context<Self>) -> bool {
        let active_row = self.active;
        let wt_path = self
            .sessions
            .get(active_row)
            .and_then(|s| s.worktree.as_ref())
            .map(|wt| wt.path.clone())
            .filter(|p| !p.trim().is_empty());

        let mut closed_any = matches!(
            self.close_all_live_terminals(None, false, true, cx),
            CloseAllOutcome::ClosedImmediate
        );

        let Some(wt_path) = wt_path else {
            return closed_any;
        };

        let other_targets: Vec<(usize, Vec<String>)> = self
            .live_terminal
            .panels
            .iter()
            .filter(|&(&row_id, _)| row_id != active_row)
            .filter_map(|(&row_id, panel)| {
                let row_in_worktree = panel.matches(&wt_path, false)
                    || self.sessions.get(row_id).is_some_and(|sess| {
                        sess.worktree.as_ref().is_some_and(|wt| wt.path == wt_path)
                            || sess.workspace_folder() == Some(wt_path.as_str())
                    });
                if !row_in_worktree {
                    return None;
                }
                let open_ids: Vec<String> = panel
                    .tabs
                    .iter()
                    .filter(|tab| tab.info.exit_code.is_none())
                    .map(|tab| tab.info.terminal.clone())
                    .collect();
                (!open_ids.is_empty()).then_some((row_id, open_ids))
            })
            .collect();

        for (row_id, terminals) in other_targets {
            if self
                .send_service(
                    "terminal",
                    row_id,
                    json!({
                        "action": "closeAll",
                        "project": wt_path,
                        "terminals": terminals,
                    }),
                    cx,
                )
                .is_some()
            {
                closed_any = true;
            }
        }
        closed_any
    }

    fn send_remove_worktree_request(
        &mut self,
        version: u32,
        delete_branch: bool,
        stop_others: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_worktrees.action_pending.is_some()
        {
            return;
        }
        let Some(wt) = self.live_worktrees.current_worktree() else {
            self.live_worktrees.remove_confirm = None;
            cx.notify();
            return;
        };
        if !wt.can_remove
            || version != self.live_worktrees.version
            || (wt.other_sessions > 0 && !stop_others)
        {
            return;
        }
        let branch_mode = if delete_branch { "delete" } else { "keep" };
        let action = if delete_branch {
            WorktreeAction::RemoveDeleteBranch
        } else {
            WorktreeAction::RemoveKeepBranch
        };
        let payload = json!({
            "action": "remove",
            "version": version,
            "branch": branch_mode,
            "stopOthers": stop_others,
        });
        if let Some(token) = self.send_service("worktrees", self.active, payload, cx) {
            self.live_worktrees.action_pending = Some(PendingAction { token, action });
            self.live_worktrees.action_error = None;
            if let Some(confirm) = &mut self.live_worktrees.remove_confirm {
                confirm.git_refused = None;
            }
            cx.notify();
        }
    }

    pub(super) fn submit_remove_worktree(&mut self, delete_branch: bool, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_worktrees.action_pending.is_some()
            || self.live_worktrees.remove_killing_terminals
        {
            return;
        }
        let Some(confirm) = self.live_worktrees.remove_confirm.clone() else {
            return;
        };
        if confirm.conflict {
            return;
        }
        let Some(wt) = self.live_worktrees.current_worktree() else {
            self.live_worktrees.remove_confirm = None;
            cx.notify();
            return;
        };
        if !wt.can_remove
            || confirm.version != self.live_worktrees.version
            || (wt.other_sessions > 0 && !confirm.stop_others)
        {
            return;
        }
        let closed_terminals = self.close_worktree_terminals_for_remove(cx);
        if !closed_terminals {
            self.send_remove_worktree_request(
                confirm.version,
                delete_branch,
                confirm.stop_others,
                cx,
            );
            return;
        }
        let target_row = self.active;
        let version = confirm.version;
        let stop_others = confirm.stop_others;
        self.live_worktrees.remove_killing_terminals = true;
        self.live_worktrees.action_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            // Brief yield so closed PTY processes release worktree folder locks (notably on Windows).
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = this.update(cx, |app, cx| {
                app.live_worktrees.remove_killing_terminals = false;
                if app.active == target_row && app.live_worktrees.version == version {
                    app.send_remove_worktree_request(version, delete_branch, stop_others, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn add_worktree_repository(&mut self, repo_handle: String, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_worktrees.action_pending.is_some()
            || self.live_worktrees.version == 0
        {
            return;
        }
        let payload = json!({
            "action": "addRepository",
            "version": self.live_worktrees.version,
            "repoHandle": repo_handle,
        });
        if let Some(token) = self.send_service("worktrees", self.active, payload, cx) {
            self.live_worktrees.action_pending = Some(PendingAction {
                token,
                action: WorktreeAction::AddRepository,
            });
            self.live_worktrees.action_error = None;
            cx.notify();
        }
    }

    pub(super) fn toggle_worktree_setup_log(&mut self, cx: &mut Context<Self>) {
        let Some(wt) = self.live_worktrees.current_worktree() else {
            return;
        };
        if !wt.can_view_setup_log {
            return;
        }
        if self.live_worktrees.log_open {
            self.live_worktrees.log_open = false;
            cx.notify();
            return;
        }
        self.live_worktrees.log_open = true;
        if self.live_worktrees.log_text.is_none() && !self.live_worktrees.log_loading {
            self.request_worktree_setup_log(true, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn request_worktree_setup_log(&mut self, full: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_worktrees.version == 0 {
            return;
        }
        let Some(wt) = self.live_worktrees.current_worktree() else {
            return;
        };
        if !wt.can_view_setup_log {
            return;
        }
        let payload = if !full
            && self.live_worktrees.log_error.is_none()
            && let Some(from) = self.live_worktrees.log_end
        {
            json!({
                "action": "setupLog",
                "version": self.live_worktrees.version,
                "from": from,
            })
        } else {
            json!({
                "action": "setupLog",
                "version": self.live_worktrees.version,
            })
        };
        if let Some(token) = self.send_service("worktrees", self.active, payload, cx) {
            self.live_worktrees.log_loading = true;
            self.live_worktrees.log_token = Some(token);
            self.live_worktrees.log_error = None;
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_worktree_json(version: u32, state: &str) -> Value {
        json!({
            "kind": "worktree",
            "version": version,
            "worktree": {
                "branch": "kettu/fix-auth",
                "base": "main",
                "baseOid": "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
                "pathDisplay": "~/repo/.kettu/worktrees/fix-auth",
                "state": state,
                "exists": true,
                "branchExists": true,
                "head": "f0e1d2c3b4a5968778695a4b3c2d1e0f11223344",
                "uncommitted": 0,
                "unpushed": 0,
                "merged": true,
                "unsavedHead": false,
                "unlisted": false,
                "otherSessions": 0,
                "otherSessionTitles": [],
                "canRetrySetup": state == "setup-failed",
                "canSkipSetup": state == "setup" || state == "setup-failed",
                "canViewSetupLog": state == "setup" || state == "setup-failed" || state == "ready",
                "canRemove": state == "ready" || state == "setup-failed" || state == "missing",
                "removalChoice": "branch",
                "failure": if state == "setup-failed" {
                    json!({
                        "stage": "setup",
                        "exitCode": 1,
                        "message": "setup failed",
                        "truncated": false
                    })
                } else {
                    Value::Null
                },
                "repositories": [],
                "repositoriesOmitted": 0,
                "addableRepositories": [
                    { "handle": "0123456789abcdef0123456789abcdef", "name": "backend", "location": "backend" }
                ],
                "keptCount": 0
            }
        })
    }

    #[test]
    fn phase_and_removal_choice_deserialize_all_wire_values() {
        let pairs = [
            ("creating", WorktreePhase::Creating),
            ("setup", WorktreePhase::Setup),
            ("setup-failed", WorktreePhase::SetupFailed),
            ("ready", WorktreePhase::Ready),
            ("missing", WorktreePhase::Missing),
            ("removed", WorktreePhase::Removed),
            ("gone", WorktreePhase::Gone),
        ];
        for (wire, expected) in pairs {
            let parsed: WorktreePhase = serde_json::from_value(json!(wire)).unwrap();
            assert_eq!(parsed, expected);
        }
        assert_eq!(
            serde_json::from_value::<RemovalChoice>(json!("branch")).unwrap(),
            RemovalChoice::Branch
        );
        assert_eq!(
            serde_json::from_value::<RemovalChoice>(json!("worktree")).unwrap(),
            RemovalChoice::Worktree
        );
        assert_eq!(
            serde_json::from_value::<RemovalChoice>(json!("atStake")).unwrap(),
            RemovalChoice::AtStake
        );
    }

    #[test]
    fn stale_row_and_token_responses_are_ignored() {
        let mut state = State::default();
        state.bind_row(1);
        state.loading = true;
        state.inspect_token = Some(10);

        assert!(!state.receive_inspect(2, 10, Ok(sample_worktree_json(1, "ready"))));
        assert!(!state.receive_inspect(1, 11, Ok(sample_worktree_json(1, "ready"))));
        assert!(state.snapshot.is_none());

        assert!(state.receive_inspect(1, 10, Ok(sample_worktree_json(1, "setup-failed"))));
        assert_eq!(state.version, 1);
        let wt = state.current_worktree().unwrap();
        assert_eq!(wt.state, WorktreePhase::SetupFailed);
        assert!(wt.can_remove);
        assert_eq!(wt.removal_choice, RemovalChoice::Branch);
        assert_eq!(wt.addable_repositories.len(), 1);

        state.remove_confirm = Some(RemoveConfirmState {
            version: 1,
            stop_others: true,
            conflict: false,
            git_refused: None,
        });
        state.bind_row(2);
        assert!(state.snapshot.is_none());
        assert!(state.remove_confirm.is_none());
        assert_eq!(state.version, 0);
    }

    #[test]
    fn remove_conflict_marks_confirm_conflict_and_dirty_for_recheck() {
        let mut state = State::default();
        state.bind_row(1);
        state.inspect_token = Some(4);
        assert!(state.receive_inspect(1, 4, Ok(sample_worktree_json(3, "ready"))));
        state.remove_confirm = Some(RemoveConfirmState {
            version: 3,
            stop_others: false,
            conflict: false,
            git_refused: None,
        });
        state.action_pending = Some(PendingAction {
            token: 9,
            action: WorktreeAction::RemoveDeleteBranch,
        });
        let outcome = state.receive_action(1, 9, Err("conflict".into()));
        assert!(matches!(
            outcome,
            Some((WorktreeAction::RemoveDeleteBranch, Err(ref code))) if code == "conflict"
        ));
        assert!(state.remove_confirm.as_ref().is_some_and(|c| c.conflict));
        assert!(state.dirty);
    }

    #[test]
    fn remove_git_refused_is_decoded_as_failure_preserving_confirm_for_retry() {
        let mut state = State::default();
        state.bind_row(1);
        state.inspect_token = Some(4);
        assert!(state.receive_inspect(1, 4, Ok(sample_worktree_json(3, "ready"))));
        state.remove_confirm = Some(RemoveConfirmState {
            version: 3,
            stop_others: false,
            conflict: false,
            git_refused: None,
        });
        state.action_pending = Some(PendingAction {
            token: 10,
            action: WorktreeAction::RemoveKeepBranch,
        });
        let outcome = state.receive_action(
            1,
            10,
            Ok(json!({
                "kind": "gitRefused",
                "message": "fatal: failed to delete directory: Permission denied",
                "truncated": true
            })),
        );
        assert!(matches!(
            outcome,
            Some((WorktreeAction::RemoveKeepBranch, Err(ref code))) if code == "git_refused"
        ));
        let confirm = state
            .remove_confirm
            .as_ref()
            .expect("confirm stays open for retry");
        assert!(!confirm.conflict);
        let refused = confirm
            .git_refused
            .as_ref()
            .expect("git_refused message saved");
        assert!(refused.message.contains("Permission denied"));
        assert!(refused.truncated);
        assert!(!state.dirty);
    }

    #[test]
    fn remove_success_clears_confirmation_and_returns_summary() {
        let mut state = State::default();
        state.bind_row(1);
        state.inspect_token = Some(5);
        assert!(state.receive_inspect(1, 5, Ok(sample_worktree_json(2, "ready"))));
        state.remove_confirm = Some(RemoveConfirmState {
            version: 2,
            stop_others: false,
            conflict: false,
            git_refused: None,
        });
        state.action_pending = Some(PendingAction {
            token: 12,
            action: WorktreeAction::RemoveDeleteBranch,
        });
        let outcome = state.receive_action(
            1,
            12,
            Ok(json!({
                "kind": "removed",
                "branch": "kettu/fix-auth",
                "state": "gone",
                "deletedBranch": true,
                "keptReasons": []
            })),
        );
        assert!(matches!(
            outcome,
            Some((
                WorktreeAction::RemoveDeleteBranch,
                Ok(Some(RemovedWorktreeSummary {
                    deleted_branch: true,
                    ..
                }))
            ))
        ));
        assert!(state.remove_confirm.is_none());
        assert!(state.dirty);
    }
}
