//! Live session worktree inspection, redacted on-demand setup log viewer, and
//! confirmed setup recovery actions (`worktrees.inspect`, `worktrees.setupLog`,
//! `worktrees.retrySetup`, `worktrees.skipSetup`) for GPUI `--live` mode.
mod view;

use crate::{Pane, Workbench, ui::Theme};
use gpui::{AnyElement, Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_CLIENT_LOG_CHARS: usize = 24_000;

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
    pub other_sessions: usize,
    pub can_retry_setup: bool,
    pub can_skip_setup: bool,
    pub can_view_setup_log: bool,
    pub failure: Option<WorktreeFailure>,
    #[serde(default)]
    pub repositories: Vec<WorktreeRepo>,
    #[serde(default)]
    pub repositories_omitted: usize,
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
pub(super) enum SetupAction {
    Retry,
    Skip,
}

impl SetupAction {
    fn wire_name(self) -> &'static str {
        match self {
            Self::Retry => "retrySetup",
            Self::Skip => "skipSetup",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConfirmTarget {
    pub action: SetupAction,
    pub version: u32,
    pub branch: String,
    pub phase: WorktreePhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PendingAction {
    pub token: u32,
    pub action: SetupAction,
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
    pub(super) bound_row: Option<usize>,
    pub(super) loading: bool,
    inspect_token: Option<u32>,
    dirty: bool,
    pub(super) version: u32,
    pub(super) snapshot: Option<Snapshot>,
    pub(super) error: Option<String>,
    pub(super) action_pending: Option<PendingAction>,
    pub(super) action_error: Option<String>,
    pub(super) confirm: Option<ConfirmTarget>,
    pub(super) log_open: bool,
    pub(super) log_loading: bool,
    log_token: Option<u32>,
    pub(super) log_error: Option<String>,
    pub(super) log_text: Option<String>,
    log_end: Option<u32>,
    pub(super) log_truncated: bool,
}

impl State {
    fn reset_row_data(&mut self) {
        self.loading = false;
        self.inspect_token = None;
        self.dirty = false;
        self.version = 0;
        self.snapshot = None;
        self.error = None;
        self.action_pending = None;
        self.action_error = None;
        self.confirm = None;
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
                self.confirm = None;
                self.clear_log();
            }
            InspectResponse::Worktree { version, worktree } => {
                if let Some(confirm) = &self.confirm {
                    let still_matches = confirm.version == version
                        && confirm.branch == worktree.branch
                        && confirm.phase == worktree.state;
                    if !still_matches {
                        self.confirm = None;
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
        self.confirm = None;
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
    ) -> Option<(SetupAction, Result<(), String>)> {
        if self.bound_row != Some(id) {
            return None;
        }
        let pending = self.action_pending?;
        if pending.token != token {
            return None;
        }
        self.action_pending = None;
        match result {
            Ok(value) => match serde_json::from_value::<InspectResponse>(value) {
                Ok(parsed) => {
                    self.confirm = None;
                    self.apply_inspect_payload(parsed);
                    Some((pending.action, Ok(())))
                }
                Err(_) => {
                    let code = "request_failed".to_owned();
                    self.action_error = Some(code.clone());
                    Some((pending.action, Err(code)))
                }
            },
            Err(code) => {
                if code == "conflict" {
                    self.confirm = None;
                    self.dirty = true;
                }
                self.action_error = Some(code.clone());
                Some((pending.action, Err(code)))
            }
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
            "Worktree state changed. Refreshed the latest status; review before retrying.",
            "工作树状态已变化，已重新获取最新状态，请确认后再操作。",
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
            "This worktree action is not permitted in the current state.",
            "当前状态下不允许执行此工作树操作。",
        ),
        other => crate::host::live::label(other, t),
    }
}

impl Workbench {
    fn active_session_has_worktree(&self) -> bool {
        self.sessions.get(self.active).is_some_and(|session| {
            session
                .worktree
                .as_ref()
                .is_some_and(|wt| !wt.path.is_empty() && !wt.branch.is_empty())
        })
    }

    pub(crate) fn open_live_worktree_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        self.live_worktrees.visible = true;
        self.live_worktrees.owner = Some(self.active);
        self.live_worktrees.bind_row(self.active);
        self.live_worktrees.dirty = true;
        self.close_turn_review(cx);
        self.show_pane(Some(Pane::Git), cx);
        self.focus_panel(window, cx);
        self.request_worktree_inspect(cx);
        cx.notify();
    }

    pub(crate) fn render_live_worktree_info(
        &mut self,
        width: f32,
        height: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_worktree_loaded(cx);
        view::render(self, width, height, cx)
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
                if self.live_worktrees.visible && self.live_worktrees.needs_inspect() {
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
                match outcome {
                    Ok(()) => {
                        let msg = match action {
                            SetupAction::Retry => self
                                .theme
                                .tr("Retrying worktree setup…", "正在重新初始化工作树…"),
                            SetupAction::Skip => self.theme.tr(
                                "Skipped setup. Session can continue.",
                                "已跳过初始化，会话可继续。",
                            ),
                        };
                        self.notice(msg, cx);
                        if action == SetupAction::Retry && self.live_worktrees.log_open {
                            self.live_worktrees.log_text = None;
                            self.live_worktrees.log_end = None;
                            self.live_worktrees.log_truncated = false;
                            self.live_worktrees.log_error = None;
                            self.request_worktree_setup_log(true, cx);
                        }
                    }
                    Err(code) => {
                        if code == "conflict" {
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

    fn ensure_worktree_loaded(&mut self, cx: &mut Context<Self>) {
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
            self.live_worktrees.confirm = None;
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
            cx.notify();
        }
    }

    pub(super) fn close_live_worktree_info(&mut self, cx: &mut Context<Self>) {
        self.live_worktrees.visible = false;
        self.live_worktrees.confirm = None;
        cx.notify();
    }

    pub(super) fn begin_worktree_confirm(&mut self, action: SetupAction, cx: &mut Context<Self>) {
        if self.live_worktrees.action_pending.is_some() {
            return;
        }
        let (branch, phase) = {
            let Some(wt) = self.live_worktrees.current_worktree() else {
                return;
            };
            let allowed = match action {
                SetupAction::Retry => wt.can_retry_setup,
                SetupAction::Skip => wt.can_skip_setup,
            };
            if !allowed || self.live_worktrees.version == 0 {
                return;
            }
            (wt.branch.clone(), wt.state)
        };
        self.live_worktrees.action_error = None;
        self.live_worktrees.confirm = Some(ConfirmTarget {
            action,
            version: self.live_worktrees.version,
            branch,
            phase,
        });
        cx.notify();
    }

    pub(super) fn cancel_worktree_confirm(&mut self, cx: &mut Context<Self>) {
        if self.live_worktrees.action_pending.is_some() {
            return;
        }
        self.live_worktrees.confirm = None;
        cx.notify();
    }

    pub(super) fn confirm_worktree_action(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_worktrees.action_pending.is_some()
        {
            return;
        }
        let Some(target) = self.live_worktrees.confirm.clone() else {
            return;
        };
        let Some(wt) = self.live_worktrees.current_worktree() else {
            self.live_worktrees.confirm = None;
            cx.notify();
            return;
        };
        if target.version != self.live_worktrees.version
            || target.branch != wt.branch
            || target.phase != wt.state
        {
            self.live_worktrees.confirm = None;
            self.request_worktree_inspect(cx);
            cx.notify();
            return;
        }
        let payload = json!({
            "action": target.action.wire_name(),
            "version": target.version,
            "confirmed": true,
        });
        if let Some(token) = self.send_service("worktrees", self.active, payload, cx) {
            self.live_worktrees.action_pending = Some(PendingAction {
                token,
                action: target.action,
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
                "uncommitted": 2,
                "unpushed": 1,
                "merged": false,
                "otherSessions": 0,
                "canRetrySetup": state == "setup-failed",
                "canSkipSetup": state == "setup" || state == "setup-failed",
                "canViewSetupLog": state == "setup" || state == "setup-failed" || state == "ready",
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
                "keptCount": 0
            }
        })
    }

    #[test]
    fn phase_deserializes_all_wire_states() {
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
    }

    #[test]
    fn stale_row_and_token_responses_are_ignored() {
        let mut state = State::default();
        state.bind_row(1);
        state.loading = true;
        state.inspect_token = Some(10);

        // Wrong row and wrong token must be ignored.
        assert!(!state.receive_inspect(2, 10, Ok(sample_worktree_json(1, "ready"))));
        assert!(!state.receive_inspect(1, 11, Ok(sample_worktree_json(1, "ready"))));
        assert!(state.snapshot.is_none());

        // Exact row + token updates snapshot.
        assert!(state.receive_inspect(1, 10, Ok(sample_worktree_json(1, "setup-failed"))));
        assert_eq!(state.version, 1);
        assert_eq!(
            state.current_worktree().unwrap().state,
            WorktreePhase::SetupFailed
        );

        // Switching row clears previous row's snapshot and pending confirmation.
        state.confirm = Some(ConfirmTarget {
            action: SetupAction::Retry,
            version: 1,
            branch: "kettu/fix-auth".into(),
            phase: WorktreePhase::SetupFailed,
        });
        state.bind_row(2);
        assert!(state.snapshot.is_none());
        assert!(state.confirm.is_none());
        assert_eq!(state.version, 0);
    }

    #[test]
    fn action_conflict_clears_confirmation_and_marks_dirty() {
        let mut state = State::default();
        state.bind_row(1);
        state.inspect_token = Some(4);
        assert!(state.receive_inspect(1, 4, Ok(sample_worktree_json(3, "setup-failed"))));
        state.confirm = Some(ConfirmTarget {
            action: SetupAction::Retry,
            version: 3,
            branch: "kettu/fix-auth".into(),
            phase: WorktreePhase::SetupFailed,
        });
        state.action_pending = Some(PendingAction {
            token: 5,
            action: SetupAction::Retry,
        });

        let outcome = state.receive_action(1, 5, Err("conflict".into()));
        assert_eq!(
            outcome,
            Some((SetupAction::Retry, Err("conflict".to_owned())))
        );
        assert!(state.confirm.is_none());
        assert!(state.dirty);
        assert_eq!(state.action_error.as_deref(), Some("conflict"));
    }

    #[test]
    fn setup_log_rejects_stale_version_and_caps_buffer() {
        let mut state = State::default();
        state.bind_row(1);
        state.inspect_token = Some(1);
        assert!(state.receive_inspect(1, 1, Ok(sample_worktree_json(2, "setup"))));
        state.log_open = true;
        state.log_loading = true;
        state.log_token = Some(2);

        // Stale version response is ignored without overwriting text.
        assert!(state.receive_log(
            1,
            2,
            Ok(json!({
                "version": 1,
                "log": "old output",
                "end": 10,
                "reset": true,
                "truncated": false
            })),
        ));
        assert!(state.log_text.is_none());

        // Matching version appends and caps keeping tail.
        let huge = "x".repeat(MAX_CLIENT_LOG_CHARS + 50) + "TAIL";
        state.log_loading = true;
        state.log_token = Some(3);
        assert!(state.receive_log(
            1,
            3,
            Ok(json!({
                "version": 2,
                "log": huge,
                "end": 30000,
                "reset": true,
                "truncated": false
            })),
        ));
        let text = state.log_text.as_deref().unwrap();
        assert_eq!(text.chars().count(), MAX_CLIENT_LOG_CHARS);
        assert!(text.ends_with("TAIL"));
        assert!(state.log_truncated);
    }
}
