//! Live Tasks workbench state, host service dispatch, and GPUI view for `--live` mode (`tasks.*`).
mod drafts;
mod model;
mod view;

use std::time::Duration;

use gpui::{AnyElement, App, AppContext as _, Context, Entity, PathPromptOptions, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    settings::{SectionId, SubPage as SettingsSubPage},
    shell::toasts::Source,
};

use drafts::{InputSnapshot, PersonDraft, StepAttachmentDraft};
use model::{
    ActionKind, AutoModelCandidate, ConfirmAction, ConfirmKind, DetailTab, NoticeKind,
    PendingAction, PendingDetail, PendingList, PendingSessions, PendingStepSession, ReceiveOutcome,
    RoundState, StepBy, StepSessionRequestKind, StepSubPane, StuckReason, TaskNeed, error_label,
    is_live_round_state, latest_round_for_step,
};
pub(crate) use model::{
    SidebarTask, State, StepMode, StepState, TaskStatus, TaskStepSummary, TaskSummary,
};

const TASK_ARCHIVE_UNDO_DURATION: Duration = Duration::from_secs(6);

struct TaskActionRequest {
    task_id: String,
    step_id: Option<String>,
    round_id: Option<String>,
    from_retry_input: bool,
    kind: ActionKind,
    payload: Value,
}

impl TaskActionRequest {
    fn new(task_id: String, kind: ActionKind, payload: Value) -> Self {
        Self {
            task_id,
            step_id: None,
            round_id: None,
            from_retry_input: false,
            kind,
            payload,
        }
    }

    fn step(mut self, step_id: String) -> Self {
        self.step_id = Some(step_id);
        self
    }

    fn round(mut self, round_id: String) -> Self {
        self.round_id = Some(round_id);
        self
    }

    fn opt_round(mut self, round_id: Option<String>) -> Self {
        self.round_id = round_id;
        self
    }

    fn with_retry_input(mut self, value: bool) -> Self {
        self.from_retry_input = value;
        self
    }
}

impl Workbench {
    pub(crate) fn live_tasks_history_detail_id(&self) -> Option<&str> {
        self.live_tasks
            .selected_task_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }

    pub(crate) fn live_tasks_history_title(&self, task_id: &str) -> Option<&str> {
        self.live_tasks
            .task_title(task_id)
            .or_else(|| {
                self.live_tasks
                    .detail
                    .as_ref()
                    .filter(|d| d.summary.id == task_id)
                    .map(|d| d.summary.title.as_str())
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub(crate) fn live_tasks_history_status(&self, task_id: &str) -> crate::actions::DetailStatus {
        if self.live_tasks.loaded {
            if self
                .live_tasks
                .tasks
                .iter()
                .any(|t| !t.archived && t.id == task_id)
            {
                crate::actions::DetailStatus::Available
            } else {
                crate::actions::DetailStatus::Missing
            }
        } else if self
            .live_tasks
            .detail
            .as_ref()
            .is_some_and(|d| !d.summary.archived && d.summary.id == task_id)
        {
            crate::actions::DetailStatus::Available
        } else {
            crate::actions::DetailStatus::Unloaded
        }
    }

    pub(crate) fn flush_live_tasks_for_history(&mut self, cx: &App) {
        self.flush_live_tasks_inputs(cx);
        if let (Some(task_id), Some(step_id)) = (
            self.live_tasks.selected_task_id.clone(),
            self.live_tasks.selected_step_id.clone(),
        ) {
            self.live_tasks.drafts.remember_step(&task_id, &step_id);
        }
    }

    pub(crate) fn restore_live_task_detail(
        &mut self,
        target_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_tasks_inputs(window, cx);
        self.ensure_live_tasks_loaded(cx);
        match target_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(task_id) => {
                if self.live_tasks.selected_task_id.as_deref() == Some(task_id) {
                    self.live_tasks.confirm_action = None;
                    self.live_tasks.action_error = None;
                    self.sync_live_tasks_inputs(false, window, cx);
                    let needs_detail = self
                        .live_tasks
                        .detail
                        .as_ref()
                        .is_none_or(|d| d.summary.id != task_id);
                    if needs_detail && self.services_ready() {
                        self.request_live_task_detail(task_id.to_owned(), cx);
                    } else {
                        self.maybe_load_active_step_session(cx);
                    }
                    self.mark_live_task_read_if_unread(task_id, cx);
                } else {
                    self.apply_live_task_selection(task_id.to_owned(), window, cx);
                }
            }
            None => {
                if self.live_tasks.selected_task_id.is_some() {
                    self.clear_live_task_selection(window, cx);
                } else {
                    self.sync_live_tasks_inputs(false, window, cx);
                }
            }
        }
    }

    pub(crate) fn open_live_tasks(
        &mut self,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            self.navigate(Page::Overview, window, cx);
            return;
        }
        self.flush_live_tasks_for_history(cx);

        let target_id = target.and_then(|raw| {
            let trimmed = raw.trim().to_owned();
            (!trimmed.is_empty()).then_some(trimmed)
        });

        match target_id {
            Some(task_id) => {
                let same_selected =
                    self.live_tasks.selected_task_id.as_deref() == Some(task_id.as_str());
                self.navigate_subpage_detail(
                    Page::Overview,
                    crate::actions::SubPage::Tasks,
                    Some(crate::actions::DetailTarget::Task(task_id.clone())),
                    window,
                    cx,
                );
                if same_selected && self.services_ready() {
                    self.live_tasks.detail_error = None;
                    self.live_tasks.confirm_action = None;
                    self.live_tasks.action_error = None;
                    if self
                        .live_tasks
                        .pending_detail
                        .as_ref()
                        .is_none_or(|p| p.task_id != task_id)
                    {
                        self.request_live_task_detail(task_id, cx);
                    }
                }
            }
            None => {
                let reload_id = self.live_tasks.reconcile_selection_on_reentry();
                let desired = self
                    .live_tasks_history_detail_id()
                    .map(|id| crate::actions::DetailTarget::Task(id.to_owned()));
                self.navigate_subpage_detail(
                    Page::Overview,
                    crate::actions::SubPage::Tasks,
                    desired,
                    window,
                    cx,
                );
                if let Some(task_id) = reload_id
                    && self.services_ready()
                    && self
                        .live_tasks
                        .pending_detail
                        .as_ref()
                        .is_none_or(|p| p.task_id != task_id)
                {
                    self.request_live_task_detail(task_id, cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn render_live_tasks(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_live_tasks_loaded(cx);
        let created = self.ensure_live_tasks_inputs(window, cx);
        if created || self.live_tasks.active_inputs != self.live_tasks.desired_active_inputs() {
            self.sync_live_tasks_inputs(created, window, cx);
        }
        view::render_tasks_view(self, width, height, cx)
    }

    pub(crate) fn receive_tasks(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.receive_overview_inspector(true, id, token, &result, cx) {
            return;
        }
        self.flush_live_tasks_inputs(cx);
        let advance_batch = !self.live_tasks.overview_batch.is_empty()
            && self
                .live_tasks
                .pending_action
                .as_ref()
                .is_some_and(|p| p.id == id && p.token == token);
        let outcome = self
            .live_tasks
            .apply_response(id, token, self.active, result);
        if advance_batch {
            if id == self.active
                && matches!(
                    &outcome,
                    ReceiveOutcome::Updated {
                        notice: Some(NoticeKind::Archived | NoticeKind::Cancelled),
                        ..
                    }
                )
            {
                self.next_overview_task_action(cx);
            } else {
                self.live_tasks.overview_batch.clear();
                if id != self.active {
                    self.notice(
                        self.theme.tr(
                            "Task selection changed. Remaining actions cancelled.",
                            "任务选择已变更，已取消剩余操作。",
                        ),
                        cx,
                    );
                }
            }
        }
        let ReceiveOutcome::Updated {
            reload_detail,
            clear_inputs,
            notice,
        } = outcome
        else {
            return;
        };

        self.sync_live_tasks_inputs(clear_inputs, window, cx);

        if let Some(kind) = notice {
            let t = self.theme;
            match kind {
                NoticeKind::Archived => {
                    if let Some((tid, title)) = self.live_tasks.pending_archive_undo.take() {
                        self.show_task_archive_undo_toast(tid, title, cx);
                    }
                    self.refresh_settings_archived_tasks_if_open(cx);
                }
                NoticeKind::Restored => {
                    let project = self
                        .live_tasks
                        .last_restored_project
                        .take()
                        .filter(|p| !p.trim().is_empty())
                        .unwrap_or_else(|| t.tr("Tasks", "任务列表").to_owned());
                    let msg = if t.zh {
                        format!("已恢复任务到「{project}」")
                    } else {
                        format!("Restored task to {project}")
                    };
                    self.notice(msg, cx);
                    self.refresh_settings_archived_tasks_if_open(cx);
                }
                other => {
                    let text = match other {
                        NoticeKind::Refreshed => t.tr("Tasks refreshed.", "任务列表已刷新。"),
                        NoticeKind::ReviewApproved => t.tr("Step approved.", "步骤评审已通过。"),
                        NoticeKind::ReviewSentBack => {
                            t.tr("Sent back with note.", "已附备注打回重做。")
                        }
                        NoticeKind::Answered => t.tr("Input submitted.", "人工输入已提交。"),
                        NoticeKind::Retried => t.tr("Step retry started.", "已触发步骤重试。"),
                        NoticeKind::Cancelled => t.tr("Task cancelled.", "任务已取消。"),
                        NoticeKind::Deleted => t.tr("Task deleted.", "任务已删除。"),
                        NoticeKind::PinSaved => {
                            t.tr("Step pin updated.", "步骤模型固定已更新。")
                        }
                        NoticeKind::NoteAdded => t.tr("Note sent to task.", "任务备注已添加。"),
                        NoticeKind::Updated => t.tr("Task updated.", "任务状态已更新。"),
                        NoticeKind::StepCompleted => {
                            t.tr("Step completed and advanced.", "步骤已手动完成并推进。")
                        }
                        NoticeKind::StepRetriggered => {
                            t.tr("Step re-run started.", "已从此步骤重新触发执行。")
                        }
                        NoticeKind::AskingCleared => t.tr(
                            "Stale prompt cleared; step resumed.",
                            "已清除卡死提问并唤醒步骤。",
                        ),
                        NoticeKind::RoundReopened => {
                            t.tr("Round reopened.", "已原地重开当前轮次。")
                        }
                        NoticeKind::RunLocalStarted => t.tr(
                            "Step switched to run on this computer.",
                            "已切换该步骤在本机继续执行。",
                        ),
                        NoticeKind::SendBackExtended => t.tr(
                            "Extended send-back limit by 1 and resumed.",
                            "已追加 1 次退回上限并恢复推进。",
                        ),
                        NoticeKind::CircuitBreakerExtended => t.tr(
                            "Circuit breaker limit updated; task resumed.",
                            "已更新全局熔断上限并恢复执行。",
                        ),
                        NoticeKind::PlanLimitsIgnored => t.tr(
                            "Ignoring plan limits for this task; step resumed.",
                            "已为本次任务忽略套餐限额并恢复该步骤。",
                        ),
                        NoticeKind::AutoPoolUpdated => t.tr(
                            "Task Auto model pool updated.",
                            "已更新本次任务的自动选模候选池。",
                        ),
                        NoticeKind::SharedReviewAllowed => t.tr(
                            "Allowed same-model review for this step.",
                            "已允许该步骤使用同模型复核并继续。",
                        ),
                        NoticeKind::WorkflowSavedApproved => t.tr(
                            "Saved as a reusable workflow in your local library.",
                            "已保存为本地可复用工作流。",
                        ),
                        NoticeKind::WorkflowSavedUnapproved => t.tr(
                            "Workflow saved to your local library, pending approval in Workflows.",
                            "工作流已保存到本地库，请前往「工作流」页面查看批准状态。",
                        ),
                        NoticeKind::WorkflowPublishAsked => t.tr(
                            "Asked the originating session agent to prepare Marketplace publication.",
                            "已请源会话智能体准备发布到市场。",
                        ),
                        NoticeKind::StepSessionStopped => t.tr(
                            "Stopped current step session turn.",
                            "已停止当前步骤会话的执行。",
                        ),
                        NoticeKind::Conflict => error_label("conflict", t),
                        NoticeKind::ActionFailed => {
                            let code = self
                                .live_tasks
                                .action_error
                                .as_deref()
                                .unwrap_or("request_failed");
                            error_label(code, t)
                        }
                        NoticeKind::Archived | NoticeKind::Restored => "",
                    };
                    if !text.is_empty() {
                        self.notice(text, cx);
                    }
                }
            }
        }

        if let Some(task_id) = reload_detail
            && self.services_ready()
        {
            self.request_live_task_detail(task_id, cx);
        }
        if token == 0 {
            if let Some(session_id) = self.live_tasks_conversation_session_id().map(str::to_owned)
                && let Some(task_id) = self
                    .live_tasks
                    .detail
                    .as_ref()
                    .map(|d| d.summary.id.clone())
                && self.live_tasks.pending_step_session.is_none()
            {
                let live_synced = self.sessions.iter().any(|s| {
                    !s.archived
                        && s.live.session_key() == Some(session_id.as_str())
                        && s.live.current()
                });
                if !live_synced {
                    self.request_live_task_step_session(task_id, session_id, cx);
                }
            }
        } else {
            self.maybe_load_active_step_session(cx);
        }

        cx.notify();
    }

    pub(crate) fn ensure_live_tasks_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.live_tasks.needs_initial_load() {
            return;
        }
        self.request_live_tasks_list(false, cx);
    }

    pub(crate) fn refresh_live_tasks(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            self.notice(
                self.theme.tr(
                    "Local host is disconnected. Cannot refresh tasks.",
                    "本机主机已断开，无法刷新任务。",
                ),
                cx,
            );
            return;
        }
        self.live_tasks.list_error = None;
        self.live_tasks.detail_error = None;
        self.live_tasks.action_error = None;
        self.request_live_tasks_list(true, cx);
        if let Some(task_id) = self.live_tasks.selected_task_id.clone() {
            self.request_live_task_detail(task_id, cx);
        }
    }

    pub(crate) fn request_live_tasks_list(&mut self, manual: bool, cx: &mut Context<Self>) {
        let id = self.active;
        if let Some(token) = self.send_service("tasks", id, json!({ "action": "list" }), cx) {
            self.live_tasks.list_attempted = true;
            self.live_tasks.pending_list = Some(PendingList { id, token, manual });
            cx.notify();
        }
    }

    pub(super) fn select_live_task(
        &mut self,
        task_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task_id = task_id.trim().to_owned();
        if task_id.is_empty() {
            return;
        }
        self.flush_live_tasks_for_history(cx);
        self.record_live_detail_transition(
            Page::Overview,
            crate::actions::SubPage::Tasks,
            Some(crate::actions::DetailTarget::Task(task_id.clone())),
        );
        self.apply_live_task_selection(task_id, window, cx);
    }

    fn apply_live_task_selection(
        &mut self,
        task_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_live_tasks_inputs(cx);
        let changed = self.live_tasks.selected_task_id.as_deref() != Some(task_id.as_str());
        if changed {
            if let (Some(prev_tid), Some(prev_sid)) = (
                self.live_tasks.selected_task_id.clone(),
                self.live_tasks.selected_step_id.clone(),
            ) {
                self.live_tasks.drafts.remember_step(&prev_tid, &prev_sid);
            }
            self.live_tasks.selected_task_id = Some(task_id.clone());
            self.live_tasks.detail_error = None;
            self.live_tasks.detail = None;
            self.live_tasks.sessions.clear();
            self.live_tasks.step_session = None;
            self.live_tasks.step_session_error = None;
            self.live_tasks.pending_step_session = None;
            self.live_tasks.selected_step_id = self
                .live_tasks
                .drafts
                .saved_step(&task_id)
                .map(str::to_owned);
            self.live_tasks.detail_tab = DetailTab::Steps;
            self.live_tasks.step_sub_pane = StepSubPane::Conversation;
            self.live_tasks.renaming_task_id = None;
            self.live_tasks.pin_step_id = None;
            self.live_tasks.pin_agent_id = None;
            self.live_tasks.reset_step_drafts();
            self.sync_live_tasks_inputs(true, window, cx);
            set_input_if_changed(&self.live_tasks.pin_model_input, String::new(), window, cx);
            set_input_if_changed(&self.live_tasks.pin_effort_input, String::new(), window, cx);
        } else {
            self.live_tasks.detail_error = None;
            self.live_tasks.confirm_action = None;
            self.live_tasks.action_error = None;
            self.sync_live_tasks_inputs(false, window, cx);
        }
        if self.services_ready() {
            self.mark_live_task_read_if_unread(&task_id, cx);
            self.request_live_task_detail(task_id, cx);
        }
        cx.notify();
    }

    pub(crate) fn open_overview_task_step(
        &mut self,
        task_id: String,
        step_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .live_tasks
            .summary_by_id(&task_id)
            .is_some_and(|task| !task.archived && task.steps.iter().any(|step| step.id == step_id))
        {
            self.notice(
                self.theme
                    .tr("Step no longer available.", "该步骤已不可用。"),
                cx,
            );
            return;
        }
        self.open_live_tasks(Some(task_id.clone()), window, cx);
        if self.live_tasks.visible && self.live_tasks.selected_task_id() == Some(task_id.as_str()) {
            self.select_live_task_step(step_id, Some(DetailTab::Steps), window, cx);
        }
    }

    pub(crate) fn mark_live_task_read_if_unread(&mut self, task_id: &str, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || !self.live_tasks.task_should_auto_mark_read(task_id)
        {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "unread": false,
        });
        let _ = self.send_service("tasks", id, payload, cx);
    }

    pub(super) fn start_live_task_rename(
        &mut self,
        task_id: String,
        current_title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_live_tasks_inputs(window, cx);
        self.live_tasks.renaming_task_id = Some(task_id);
        set_input_if_changed(&self.live_tasks.rename_input, current_title, window, cx);
        cx.notify();
    }

    pub(super) fn cancel_live_task_rename(&mut self, cx: &mut Context<Self>) {
        self.live_tasks.renaming_task_id = None;
        cx.notify();
    }

    pub(super) fn commit_live_task_rename(&mut self, task_id: String, cx: &mut Context<Self>) {
        let title = self
            .live_tasks
            .rename_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        self.live_tasks.renaming_task_id = None;
        if title.is_empty() {
            cx.notify();
            return;
        }
        if self.live_tasks.task_title(&task_id) == Some(title.as_str()) {
            cx.notify();
            return;
        }
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "title": title,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Update, payload),
            cx,
        );
    }

    pub(super) fn toggle_live_task_unread(
        &mut self,
        task_id: String,
        unread: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "unread": unread,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Update, payload),
            cx,
        );
    }

    fn select_live_task_step(
        &mut self,
        step_id: String,
        tab: Option<DetailTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_live_tasks_inputs(cx);
        self.live_tasks.selected_step_id = Some(step_id.clone());
        if let Some(task_id) = self.live_tasks.selected_task_id.clone() {
            self.live_tasks.drafts.remember_step(&task_id, &step_id);
        }
        if let Some(next_tab) = tab {
            self.live_tasks.detail_tab = next_tab;
        }
        self.live_tasks.confirm_action = None;
        self.live_tasks.action_error = None;
        self.live_tasks.step_session_error = None;
        if self.live_tasks.detail_tab == DetailTab::Pin {
            self.prepare_pin_editor(step_id, window, cx);
        }
        self.sync_live_tasks_inputs(false, window, cx);
        self.maybe_load_active_step_session(cx);
        cx.notify();
    }

    fn set_live_task_step_sub_pane(&mut self, pane: StepSubPane, cx: &mut Context<Self>) {
        self.live_tasks.step_sub_pane = pane;
        if pane == StepSubPane::Conversation {
            self.live_tasks.step_session_error = None;
            self.maybe_load_active_step_session(cx);
        }
        cx.notify();
    }

    pub(super) fn focus_live_task_step_reply(
        &mut self,
        step_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_live_task_step(step_id, Some(DetailTab::Steps), window, cx);
        self.set_live_task_step_sub_pane(StepSubPane::Conversation, cx);
        self.ensure_live_tasks_inputs(window, cx);
        if let Some(input) = self.live_tasks.step_chat_input.clone() {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    /// Resolves the session ID targeted by `step_chat_input` Enter-to-send: either the embedded
    /// step conversation pane or an active inline question reply card on the Needs/Details view.
    fn live_tasks_reply_session_id(&self) -> Option<String> {
        if let Some(sid) = self.live_tasks_conversation_session_id() {
            return Some(sid.to_owned());
        }
        if self.page != Page::Overview || !self.live_tasks.visible {
            return None;
        }
        let detail = self.live_tasks.detail.as_ref()?;
        let step_id = self.live_tasks.effective_step_id(detail)?;
        detail.needs.iter().find_map(|need| match need {
            model::TaskNeed::Asking {
                step_id: need_step_id,
                session_id,
                question: Some(q),
                ..
            } if need_step_id == step_id && !q.trim().is_empty() => Some(session_id.clone()),
            _ => None,
        })
    }

    /// Returns the host session ID currently shown in the Tasks embedded conversation pane
    /// (for non-archived sessions) so `sync_live_sessions` can keep its live stream subscribed.
    pub(crate) fn live_tasks_conversation_session_id(&self) -> Option<&str> {
        if self.page != Page::Overview
            || !self.live_tasks.visible
            || self.live_tasks.detail_tab != DetailTab::Steps
            || self.live_tasks.step_sub_pane != StepSubPane::Conversation
        {
            return None;
        }
        let detail = self.live_tasks.detail.as_ref()?;
        let step_id = self.live_tasks.effective_step_id(detail)?;
        let session_id = latest_round_for_step(detail, step_id)?
            .session_id
            .as_deref()?;
        if self
            .live_tasks
            .step_session
            .as_ref()
            .is_some_and(|s| s.session_id == session_id && s.archived)
        {
            return None;
        }
        Some(session_id)
    }

    fn maybe_load_active_step_session(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_tasks.detail_tab != DetailTab::Steps
            || self.live_tasks.step_sub_pane != StepSubPane::Conversation
            || self.live_tasks.pending_step_session.is_some()
        {
            return;
        }
        let session_id = self
            .live_tasks_conversation_session_id()
            .map(str::to_owned)
            .or_else(|| {
                let detail = self.live_tasks.detail.as_ref()?;
                let step_id = self.live_tasks.effective_step_id(detail)?;
                latest_round_for_step(detail, step_id).and_then(|r| r.session_id.clone())
            });
        let Some(session_id) = session_id else {
            return;
        };
        let Some(task_id) = self
            .live_tasks
            .detail
            .as_ref()
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        let already_loaded = self
            .live_tasks
            .step_session
            .as_ref()
            .is_some_and(|s| s.task_id == task_id && s.session_id == session_id);
        if !already_loaded && self.live_tasks.step_session_error.is_none() {
            self.request_live_task_step_session(task_id, session_id, cx);
        }
    }

    pub(super) fn request_live_task_step_session(
        &mut self,
        task_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "readStepSession",
            "taskId": task_id,
            "sessionId": session_id,
        });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.step_session_error = None;
            self.live_tasks.pending_step_session = Some(PendingStepSession {
                id,
                token,
                task_id,
                session_id,
                kind: StepSessionRequestKind::Read,
            });
            cx.notify();
        }
    }

    pub(super) fn send_live_task_step_prompt(
        &mut self,
        task_id: String,
        session_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_tasks.pending_step_session.is_some()
        {
            return;
        }
        let Some(input) = self.live_tasks.step_chat_input.clone() else {
            return;
        };
        let text = input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "promptStepSession",
            "taskId": task_id,
            "sessionId": session_id,
            "text": text,
        });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.syncing_inputs = true;
            input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
            self.live_tasks.syncing_inputs = false;
            self.live_tasks.step_session_error = None;
            self.live_tasks.pending_step_session = Some(PendingStepSession {
                id,
                token,
                task_id,
                session_id,
                kind: StepSessionRequestKind::Prompt,
            });
            cx.notify();
        }
    }

    pub(super) fn cancel_live_task_step_session(
        &mut self,
        task_id: String,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_tasks.pending_step_session.is_some()
        {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "cancelStepSession",
            "taskId": task_id,
            "sessionId": session_id,
        });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.step_session_error = None;
            self.live_tasks.pending_step_session = Some(PendingStepSession {
                id,
                token,
                task_id,
                session_id,
                kind: StepSessionRequestKind::Cancel,
            });
            cx.notify();
        }
    }

    fn select_live_task_tab(
        &mut self,
        tab: DetailTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_live_tasks_inputs(cx);
        self.live_tasks.detail_tab = tab;
        if tab == DetailTab::Pin
            && let Some(detail) = self.live_tasks.detail.clone()
        {
            let step = self
                .live_tasks
                .effective_step_id(&detail)
                .map(str::to_owned)
                .or_else(|| {
                    detail
                        .workflow_steps
                        .iter()
                        .find(|s| s.by == StepBy::Agent)
                        .map(|s| s.id.clone())
                });
            if let Some(sid) = step {
                self.prepare_pin_editor(sid, window, cx);
            }
        }
        self.sync_live_tasks_inputs(false, window, cx);
        if tab == DetailTab::Steps {
            self.maybe_load_active_step_session(cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_live_task_input_choice(&mut self, choice: String, cx: &mut Context<Self>) {
        if self.live_tasks.input_choice.as_deref() == Some(choice.as_str()) {
            self.live_tasks.input_choice = None;
        } else {
            self.live_tasks.input_choice = Some(choice);
        }
        self.flush_live_tasks_inputs(cx);
        cx.notify();
    }

    pub(super) fn request_live_task_detail(&mut self, task_id: String, cx: &mut Context<Self>) {
        let id = self.active;
        let payload = json!({ "action": "get", "taskId": task_id });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.pending_detail = Some(PendingDetail {
                id,
                token,
                task_id: task_id.clone(),
            });
            self.live_tasks.detail_error = None;
            self.request_live_task_sessions(task_id, cx);
            cx.notify();
        }
    }

    fn request_live_task_sessions(&mut self, task_id: String, cx: &mut Context<Self>) {
        let id = self.active;
        let payload = json!({ "action": "sessions", "taskId": task_id });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.pending_sessions = Some(PendingSessions { id, token, task_id });
        }
    }

    pub(super) fn close_live_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_live_tasks_inputs(cx);
        self.live_tasks.confirm_action = None;
        self.navigate(Page::Overview, window, cx);
    }

    pub(super) fn back_to_live_tasks_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_live_tasks_for_history(cx);
        self.record_live_detail_transition(Page::Overview, crate::actions::SubPage::Tasks, None);
        self.clear_live_task_selection(window, cx);
    }

    fn clear_live_task_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_live_tasks_for_history(cx);
        self.live_tasks.selected_task_id = None;
        self.live_tasks.detail = None;
        self.live_tasks.sessions.clear();
        self.live_tasks.step_session = None;
        self.live_tasks.step_session_error = None;
        self.live_tasks.pending_step_session = None;
        self.live_tasks.detail_error = None;
        self.live_tasks.selected_step_id = None;
        self.live_tasks.pin_step_id = None;
        self.live_tasks.pin_agent_id = None;
        self.live_tasks.reset_step_drafts();
        self.sync_live_tasks_inputs(true, window, cx);
        cx.notify();
    }

    pub(super) fn submit_live_task_review(
        &mut self,
        task_id: String,
        step_id: String,
        round_id: String,
        approve: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let valid_round = self.live_tasks.detail.as_ref().is_some_and(|view| {
            view.summary.id == task_id
                && view.summary.status == TaskStatus::Running
                && !view.circuit_breaker_tripped
                && latest_round_for_step(view, &step_id)
                    .is_some_and(|r| r.id == round_id && r.state == RoundState::Reviewing)
        });
        if !valid_round {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        }

        let note = self
            .current_review_note(&task_id, &step_id, &round_id, cx)
            .trim()
            .to_owned();
        if !approve && note.is_empty() {
            self.live_tasks.action_error = Some("empty_text".into());
            self.notice(
                self.theme.tr(
                    "Add a review note explaining what to fix before sending back.",
                    "打回重做前请先填写修改备注说明。",
                ),
                cx,
            );
            cx.notify();
            return;
        }

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("review"));
        payload.insert("taskId".into(), json!(task_id));
        payload.insert("stepId".into(), json!(step_id));
        payload.insert("roundId".into(), json!(round_id));
        payload.insert("approve".into(), json!(approve));
        if !approve {
            payload.insert("note".into(), json!(note));
        }

        self.send_live_task_action(
            TaskActionRequest::new(
                task_id,
                if approve {
                    ActionKind::ReviewApprove
                } else {
                    ActionKind::ReviewSendBack
                },
                Value::Object(payload),
            )
            .step(step_id)
            .round(round_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_person(
        &mut self,
        task_id: String,
        step_id: String,
        round_id: String,
        outcome: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let step_info = self.live_tasks.detail.as_ref().and_then(|view| {
            if view.summary.id != task_id
                || view.summary.status != TaskStatus::Running
                || view.circuit_breaker_tripped
            {
                return None;
            }
            let latest = latest_round_for_step(view, &step_id)?;
            if latest.id != round_id || latest.state != RoundState::Person {
                return None;
            }
            let step = view.workflow_steps.iter().find(|s| s.id == step_id)?;
            Some((
                step.input.is_some(),
                step.input.as_ref().is_some_and(|cfg| cfg.required),
                step.outcomes
                    .first()
                    .map(|o| o.name.clone())
                    .unwrap_or_default(),
                step.outcomes.len(),
            ))
        });

        let Some((has_input_cfg, input_required, first_outcome, outcome_count)) = step_info else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };

        let person_draft = self.current_person_draft(&task_id, &step_id, &round_id, cx);
        let text = person_draft.text.trim().to_owned();
        let choice = person_draft.choice;
        let attachments = self
            .live_tasks
            .drafts
            .attachments(&task_id, &step_id)
            .to_vec();
        let has_attachments = !attachments.is_empty();

        let use_trigger_input =
            has_input_cfg || choice.is_some() || has_attachments || outcome_count <= 1;
        if use_trigger_input
            && input_required
            && text.is_empty()
            && choice.is_none()
            && !has_attachments
        {
            self.live_tasks.action_error = Some("empty_text".into());
            self.notice(error_label("empty_text", self.theme), cx);
            cx.notify();
            return;
        }

        let fallback_outcome =
            (outcome_count == 1 && !first_outcome.is_empty()).then_some(first_outcome);
        let resolved_outcome = outcome.or(fallback_outcome);
        let Some(chosen_outcome) = resolved_outcome else {
            self.live_tasks.action_error = Some("invalid_request".into());
            self.notice(error_label("invalid_request", self.theme), cx);
            cx.notify();
            return;
        };

        let mut payload = serde_json::Map::new();
        let kind = if use_trigger_input {
            payload.insert("action".into(), json!("triggerInput"));
            payload.insert("taskId".into(), json!(task_id));
            payload.insert("stepId".into(), json!(step_id));
            payload.insert("roundId".into(), json!(round_id));
            payload.insert("outcome".into(), json!(chosen_outcome));
            if !text.is_empty() {
                payload.insert("text".into(), json!(text));
            }
            if let Some(c) = choice {
                payload.insert("choice".into(), json!(c));
            }
            if has_attachments {
                payload.insert("attachments".into(), step_attachments_to_json(&attachments));
            }
            ActionKind::TriggerInput
        } else {
            payload.insert("action".into(), json!("answer"));
            payload.insert("taskId".into(), json!(task_id));
            payload.insert("stepId".into(), json!(step_id));
            payload.insert("roundId".into(), json!(round_id));
            payload.insert("outcome".into(), json!(chosen_outcome));
            if !text.is_empty() {
                payload.insert("note".into(), json!(text));
            }
            ActionKind::Answer
        };

        self.send_live_task_action(
            TaskActionRequest::new(task_id, kind, Value::Object(payload))
                .step(step_id)
                .round(round_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_retry(
        &mut self,
        task_id: String,
        step_id: String,
        round_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let check = self.live_tasks.detail.as_ref().and_then(|view| {
            if view.summary.id != task_id
                || view.summary.status != TaskStatus::Running
                || view.circuit_breaker_tripped
            {
                return None;
            }
            for need in &view.needs {
                match need {
                    TaskNeed::Stuck {
                        step_id: sid,
                        round_id: rid,
                        reason,
                        ..
                    } if sid == &step_id => {
                        if *reason == StuckReason::SendBackLimit {
                            return Some(Err("operation_restricted"));
                        }
                        if round_id.as_deref() == Some(rid.as_str()) {
                            return Some(Ok(Some(rid.clone())));
                        }
                        return Some(Err("conflict"));
                    }
                    TaskNeed::Blocked { step_id: sid, .. }
                    | TaskNeed::EndMerge { step_id: sid, .. }
                        if sid == &step_id =>
                    {
                        return Some(Ok(round_id.clone()));
                    }
                    _ => {}
                }
            }
            None
        });

        let bound_round = match check {
            Some(Ok(rid)) => rid,
            Some(Err(code)) => {
                self.live_tasks.action_error = Some(code.into());
                self.notice(error_label(code, self.theme), cx);
                cx.notify();
                return;
            }
            None => {
                self.live_tasks.action_error = Some("conflict".into());
                self.notice(error_label("conflict", self.theme), cx);
                self.request_live_task_detail(task_id, cx);
                return;
            }
        };

        let note = self
            .current_retry_note(&task_id, &step_id, bound_round.as_deref(), cx)
            .trim()
            .to_owned();

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("retry"));
        payload.insert("taskId".into(), json!(task_id));
        payload.insert("stepId".into(), json!(step_id));
        if let Some(rid) = bound_round.clone() {
            payload.insert("roundId".into(), json!(rid));
        }
        if !note.is_empty() {
            payload.insert("note".into(), json!(note));
        }

        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Retry, Value::Object(payload))
                .step(step_id)
                .opt_round(bound_round)
                .with_retry_input(true),
            cx,
        );
    }

    pub(super) fn stage_cancel_task(&mut self, task_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        self.live_tasks.confirm_action = Some(ConfirmAction {
            kind: ConfirmKind::Cancel,
            task_id,
        });
        cx.notify();
    }

    pub(super) fn stage_delete_task(&mut self, task_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        self.live_tasks.confirm_action = Some(ConfirmAction {
            kind: ConfirmKind::Delete,
            task_id,
        });
        cx.notify();
    }

    pub(super) fn confirm_live_task_action(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let Some(action) = self.live_tasks.confirm_action.clone() else {
            return;
        };
        let (payload, kind) = match action.kind {
            ConfirmKind::Cancel => (
                json!({
                    "action": "cancel",
                    "taskId": action.task_id,
                    "confirmed": true,
                }),
                ActionKind::Cancel,
            ),
            ConfirmKind::Delete => (
                json!({
                    "action": "delete",
                    "taskId": action.task_id,
                    "confirmed": true,
                }),
                ActionKind::Delete,
            ),
        };
        self.send_live_task_action(TaskActionRequest::new(action.task_id, kind, payload), cx);
    }

    fn send_live_task_action(&mut self, req: TaskActionRequest, cx: &mut Context<Self>) -> bool {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return false;
        }
        let id = self.active;
        if let Some(token) = self.send_service("tasks", id, req.payload, cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.confirm_action = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id: req.task_id,
                step_id: req.step_id,
                round_id: req.round_id,
                from_retry_input: req.from_retry_input,
                kind: req.kind,
            });
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn submit_live_task_save_workflow(
        &mut self,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let Some(view) = self
            .live_tasks
            .detail
            .as_ref()
            .filter(|v| v.summary.id == task_id)
        else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };
        if view.save_workflow.saved.is_some() {
            self.notice(
                self.theme.tr(
                    "This workflow is already saved in your local library.",
                    "该工作流已保存在本地工作流库中，无需重复保存。",
                ),
                cx,
            );
            return;
        }
        let Some(hash) = view.save_workflow.workflow_hash.clone() else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };
        let payload = json!({
            "action": "saveWorkflow",
            "taskId": task_id,
            "expectedWorkflowHash": hash,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::SaveWorkflow, payload),
            cx,
        );
    }

    pub(super) fn prompt_live_task_attachments(
        &mut self,
        task_id: String,
        step_id: String,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    let items: Vec<StepAttachmentDraft> = paths
                        .into_iter()
                        .filter_map(|p| {
                            let path_str = p.to_string_lossy().trim().to_owned();
                            if path_str.is_empty() {
                                return None;
                            }
                            let name = p
                                .file_name()
                                .map(|n| n.to_string_lossy().trim().to_owned())
                                .filter(|n| !n.is_empty())
                                .unwrap_or_else(|| path_str.clone());
                            let (kind, mime_type) = infer_step_attachment_kind_and_mime(&p);
                            Some(StepAttachmentDraft {
                                kind: kind.to_owned(),
                                name,
                                path: path_str,
                                mime_type: mime_type.map(str::to_owned),
                            })
                        })
                        .collect();
                    this.live_tasks
                        .drafts
                        .add_attachments(&task_id, &step_id, items);
                    cx.notify();
                }
                Ok(Ok(None)) => {}
                Ok(Err(_)) | Err(_) => {
                    this.notice(
                        this.theme.tr(
                            "Could not open the attachment picker.",
                            "无法打开附件选择器。",
                        ),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn remove_live_task_attachment(
        &mut self,
        task_id: String,
        step_id: String,
        idx: usize,
        cx: &mut Context<Self>,
    ) {
        self.live_tasks
            .drafts
            .remove_attachment(&task_id, &step_id, idx);
        cx.notify();
    }

    pub(super) fn submit_live_task_publish_workflow(
        &mut self,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "publishWorkflow",
            "taskId": task_id,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::PublishWorkflow, payload),
            cx,
        );
    }

    pub(super) fn submit_live_task_complete_step(
        &mut self,
        task_id: String,
        step_id: String,
        round_id: String,
        outcome: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let chosen = self.live_tasks.detail.as_ref().and_then(|view| {
            if view.summary.id != task_id
                || view.summary.status != TaskStatus::Running
                || view.circuit_breaker_tripped
            {
                return None;
            }
            let step = view.workflow_steps.iter().find(|s| s.id == step_id)?;
            if step.mode != StepMode::Collab {
                return None;
            }
            let round = latest_round_for_step(view, &step_id)?;
            if round.id != round_id || !is_live_round_state(round.state) {
                return None;
            }
            if let Some(ref name) = outcome {
                step.outcomes.iter().find(|o| &o.name == name)
            } else if step.outcomes.len() == 1 {
                step.outcomes.first()
            } else {
                None
            }
            .map(|o| o.name.clone())
        });
        let Some(outcome_name) = chosen else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };
        let note = self
            .current_step_action(&task_id, &step_id, Some(round_id.as_str()), cx)
            .trim()
            .to_owned();
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("completeStep"));
        payload.insert("taskId".into(), json!(task_id));
        payload.insert("stepId".into(), json!(step_id));
        payload.insert("roundId".into(), json!(round_id));
        payload.insert("outcome".into(), json!(outcome_name));
        if !note.is_empty() {
            payload.insert("note".into(), json!(note));
        }
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::CompleteStep, Value::Object(payload))
                .step(step_id)
                .round(round_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_retrigger_step(
        &mut self,
        task_id: String,
        step_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let info = self.live_tasks.detail.as_ref().and_then(|view| {
            if view.summary.id != task_id || view.circuit_breaker_tripped {
                return None;
            }
            let step = view.workflow_steps.iter().find(|s| s.id == step_id)?;
            let latest = latest_round_for_step(view, &step_id);
            Some((
                step.by,
                step.input.as_ref().is_some_and(|cfg| cfg.required),
                latest.map(|r| r.id.clone()),
            ))
        });
        let Some((by, input_required, expected_round_id)) = info else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };
        let text = self
            .current_step_action(&task_id, &step_id, expected_round_id.as_deref(), cx)
            .trim()
            .to_owned();
        let attachments = self
            .live_tasks
            .drafts
            .attachments(&task_id, &step_id)
            .to_vec();
        let has_attachments = !attachments.is_empty();
        if (by == StepBy::Agent || input_required) && text.is_empty() && !has_attachments {
            self.live_tasks.action_error = Some("empty_text".into());
            self.notice(
                self.theme.tr(
                    "Enter new instructions or attach a file before re-running from this step.",
                    "重新触发此步骤前请先输入新的指示或添加附件。",
                ),
                cx,
            );
            cx.notify();
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("retriggerStep"));
        payload.insert("taskId".into(), json!(task_id));
        payload.insert("stepId".into(), json!(step_id));
        payload.insert("expectedRoundId".into(), json!(expected_round_id));
        if !text.is_empty() {
            payload.insert("text".into(), json!(text));
        }
        if has_attachments {
            payload.insert("attachments".into(), step_attachments_to_json(&attachments));
        }
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::RetriggerStep, Value::Object(payload))
                .step(step_id)
                .opt_round(expected_round_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_clear_asking(
        &mut self,
        task_id: String,
        step_id: String,
        round_id: String,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "clearAsking",
            "taskId": task_id,
            "stepId": step_id,
            "roundId": round_id,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::ClearAsking, payload)
                .step(step_id)
                .round(round_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_reopen_round(
        &mut self,
        task_id: String,
        step_id: String,
        round_id: String,
        from_retry_input: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let raw = if from_retry_input {
            self.current_retry_note(&task_id, &step_id, Some(round_id.as_str()), cx)
        } else {
            self.current_step_action(&task_id, &step_id, Some(round_id.as_str()), cx)
        };
        let trimmed = raw.trim().to_owned();
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("reopenRound"));
        payload.insert("taskId".into(), json!(task_id));
        payload.insert("stepId".into(), json!(step_id));
        payload.insert("roundId".into(), json!(round_id));
        if !trimmed.is_empty() {
            payload.insert("note".into(), json!(trimmed));
        }
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::ReopenRound, Value::Object(payload))
                .step(step_id)
                .round(round_id)
                .with_retry_input(from_retry_input),
            cx,
        );
    }

    pub(super) fn submit_live_task_run_local(
        &mut self,
        task_id: String,
        step_id: String,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "runLocal",
            "taskId": task_id,
            "stepId": step_id,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::RunLocal, payload).step(step_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_extend_send_back_limit(
        &mut self,
        task_id: String,
        step_id: String,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "extendSendBackLimit",
            "taskId": task_id,
            "stepId": step_id,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::ExtendSendBackLimit, payload).step(step_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_extend_circuit_breaker(
        &mut self,
        task_id: String,
        add_rounds: Option<u32>,
        add_duration_minutes: Option<u32>,
        unlimited: bool,
        cx: &mut Context<Self>,
    ) {
        let note = self
            .live_tasks
            .cb_note_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .filter(|s| !s.is_empty());
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("extendCircuitBreaker"));
        payload.insert("taskId".into(), json!(task_id));
        if let Some(r) = add_rounds {
            payload.insert("addRounds".into(), json!(r));
        }
        if let Some(m) = add_duration_minutes {
            payload.insert("addDurationMinutes".into(), json!(m));
        }
        if unlimited {
            payload.insert("unlimited".into(), json!(true));
        }
        if let Some(n) = note {
            payload.insert("note".into(), json!(n));
        }
        self.send_live_task_action(
            TaskActionRequest::new(
                task_id,
                ActionKind::ExtendCircuitBreaker,
                Value::Object(payload),
            ),
            cx,
        );
    }

    pub(super) fn submit_live_task_ignore_plan_limits(
        &mut self,
        task_id: String,
        step_id: String,
        cx: &mut Context<Self>,
    ) {
        let note = self
            .current_retry_note(&task_id, &step_id, None, cx)
            .trim()
            .to_owned();
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("ignorePlanLimits"));
        payload.insert("taskId".into(), json!(task_id));
        payload.insert("stepId".into(), json!(step_id));
        if !note.is_empty() {
            payload.insert("note".into(), json!(note));
        }
        self.send_live_task_action(
            TaskActionRequest::new(
                task_id,
                ActionKind::IgnorePlanLimits,
                Value::Object(payload),
            )
            .step(step_id)
            .with_retry_input(true),
            cx,
        );
    }

    pub(super) fn submit_live_task_reset_auto_pool(
        &mut self,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        self.submit_live_task_set_auto_pool(task_id, None, cx);
    }

    fn submit_live_task_set_auto_pool(
        &mut self,
        task_id: String,
        pool: Option<Vec<AutoModelCandidate>>,
        cx: &mut Context<Self>,
    ) {
        let pool_val = match pool {
            None => Value::Null,
            Some(items) => Value::Array(
                items
                    .into_iter()
                    .map(|c| {
                        json!({
                            "agentId": c.agent_id,
                            "model": c.model,
                        })
                    })
                    .collect(),
            ),
        };
        let payload = json!({
            "action": "setAutoPool",
            "taskId": task_id,
            "pool": pool_val,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::SetAutoPool, payload),
            cx,
        );
    }

    pub(super) fn add_live_task_auto_pool_candidate(
        &mut self,
        task_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(agent_id) = self.live_tasks.pool_add_agent_id.clone().or_else(|| {
            self.live
                .as_ref()
                .and_then(|live| live.agents().first().map(|a| a.id.clone()))
        }) else {
            return;
        };
        let model = self
            .live_tasks
            .pool_model_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        if model.is_empty() {
            self.notice(
                self.theme.tr(
                    "Enter a model ID to add to the Auto pool.",
                    "请输入要加入自动候选池的模型 ID。",
                ),
                cx,
            );
            return;
        }
        let mut next = self
            .live_tasks
            .detail
            .as_ref()
            .filter(|d| d.summary.id == task_id)
            .and_then(|d| d.auto_pool.clone())
            .unwrap_or_default();
        if !next
            .iter()
            .any(|c| c.agent_id == agent_id && c.model == model)
        {
            next.push(AutoModelCandidate { agent_id, model });
        }
        set_input_if_changed(&self.live_tasks.pool_model_input, String::new(), window, cx);
        self.submit_live_task_set_auto_pool(task_id, Some(next), cx);
    }

    pub(super) fn remove_live_task_auto_pool_candidate(
        &mut self,
        task_id: String,
        idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(mut next) = self
            .live_tasks
            .detail
            .as_ref()
            .filter(|d| d.summary.id == task_id)
            .and_then(|d| d.auto_pool.clone())
        else {
            return;
        };
        if idx >= next.len() {
            return;
        }
        next.remove(idx);
        self.submit_live_task_set_auto_pool(task_id, Some(next), cx);
    }

    pub(super) fn submit_live_task_allow_shared_review(
        &mut self,
        task_id: String,
        step_id: String,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "allowSharedReview",
            "taskId": task_id,
            "stepId": step_id,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::AllowSharedReview, payload).step(step_id),
            cx,
        );
    }

    // Tasks accepts one mutation at a time. Advance only on a matching successful reply.
    pub(crate) fn batch_overview_tasks(
        &mut self,
        ids: Vec<String>,
        stop: bool,
        cx: &mut Context<Self>,
    ) {
        if ids.is_empty() {
            return;
        }
        if self.live_tasks.action_busy() || !self.services_ready() {
            self.notice(
                self.theme
                    .tr("Tasks unavailable. Try again.", "任务暂不可用，请重试。"),
                cx,
            );
            return;
        }
        self.live_tasks.overview_batch = ids
            .into_iter()
            .map(|id| {
                (
                    id,
                    if stop {
                        ActionKind::Cancel
                    } else {
                        ActionKind::Archive
                    },
                )
            })
            .collect();
        self.next_overview_task_action(cx);
    }

    fn next_overview_task_action(&mut self, cx: &mut Context<Self>) {
        let Some((task_id, kind)) = self.live_tasks.overview_batch.pop_front() else {
            return;
        };
        let stop = kind == ActionKind::Cancel;
        let valid = self
            .live_tasks
            .summary_by_id(&task_id)
            .is_some_and(|task| !task.archived && (task.status == TaskStatus::Running) == stop);
        let payload = if stop {
            json!({"action":"cancel", "taskId":task_id, "confirmed":true})
        } else {
            json!({"action":"update", "taskId":task_id, "archived":true})
        };
        if !valid || !self.send_live_task_action(TaskActionRequest::new(task_id, kind, payload), cx)
        {
            self.live_tasks.overview_batch.clear();
            self.notice(
                self.theme.tr(
                    "Task unavailable. Remaining actions cancelled.",
                    "任务已不可用，已取消剩余操作。",
                ),
                cx,
            );
        }
    }

    pub(crate) fn archive_live_task(&mut self, task_id: String, cx: &mut Context<Self>) {
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "archived": true,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Archive, payload),
            cx,
        );
    }

    pub(crate) fn restore_live_task(&mut self, task_id: String, cx: &mut Context<Self>) -> bool {
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "archived": false,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Restore, payload),
            cx,
        )
    }

    pub(crate) fn show_task_archive_undo_toast(
        &mut self,
        task_id: String,
        title: String,
        cx: &mut Context<Self>,
    ) {
        let serial = self.live_tasks.archive_undo.push(task_id, title);
        self.show_toast(Source::Task(serial), TASK_ARCHIVE_UNDO_DURATION, cx);
    }

    pub(crate) fn task_archive_title(&self, serial: u64) -> Option<String> {
        let toast = self
            .live_tasks
            .archive_undo
            .active()
            .filter(|t| t.serial == serial)?;
        Some(if self.theme.zh {
            format!("已归档任务“{}”", toast.title)
        } else {
            format!("Archived “{}”", toast.title)
        })
    }

    pub(crate) fn dismiss_task_archive(&mut self, serial: u64) {
        self.live_tasks.archive_undo.dismiss_serial(serial);
    }

    pub(crate) fn undo_archived_task(&mut self, serial: u64, cx: &mut Context<Self>) -> bool {
        let Some(toast) = self
            .live_tasks
            .archive_undo
            .active()
            .filter(|t| t.serial == serial)
        else {
            return false;
        };
        if self.live_tasks.action_busy() {
            self.notice(
                self.theme.tr(
                    "Another task action is in progress. Try again shortly.",
                    "另一项任务操作正在进行，请稍后重试。",
                ),
                cx,
            );
            return false;
        }
        if !self.services_ready() || self.active >= self.sessions.len() {
            self.notice(
                self.theme.tr(
                    "Host unavailable. Request was not sent.",
                    "主机暂时不可用，请求未发送。",
                ),
                cx,
            );
            return false;
        }
        if !self.restore_live_task(toast.task_id.clone(), cx) {
            return false;
        }
        self.live_tasks.archive_undo.dismiss_serial(serial)
    }

    pub(super) fn open_settings_archived_tasks(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_settings_host(window, cx);
        self.settings.open_section(SectionId::Storage);
        self.settings.subpage = Some(SettingsSubPage::ArchivedSessions);
        self.settings.scroll_epoch += 1;
        self.navigate(Page::Settings, window, cx);
        self.refresh_settings_archived_tasks_if_open(cx);
        cx.notify();
    }

    pub(super) fn update_live_task_permission_mode(
        &mut self,
        task_id: String,
        permission_mode: &'static str,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "permissionMode": permission_mode,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Update, payload),
            cx,
        );
    }

    pub(super) fn submit_live_task_pin(
        &mut self,
        task_id: String,
        step_id: String,
        clear: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let can_pin = self.live_tasks.detail.as_ref().is_some_and(|view| {
            view.summary.id == task_id
                && view
                    .workflow_steps
                    .iter()
                    .any(|s| s.id == step_id && s.by == StepBy::Agent)
        });
        if !can_pin {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            cx.notify();
            return;
        }

        let pick = if clear {
            Value::Null
        } else {
            let Some(agent_id) = self.live_tasks.pin_agent_id.clone() else {
                self.live_tasks.action_error = Some("invalid_request".into());
                self.notice(
                    self.theme.tr(
                        "Choose an agent before saving the step pin.",
                        "保存步骤 Pin 前请先选择一个智能体。",
                    ),
                    cx,
                );
                cx.notify();
                return;
            };
            let model = self
                .live_tasks
                .pin_model_input
                .as_ref()
                .map(|inp| inp.read(cx).value().trim().to_owned())
                .filter(|s| !s.is_empty());
            let effort = self
                .live_tasks
                .pin_effort_input
                .as_ref()
                .map(|inp| inp.read(cx).value().trim().to_owned())
                .filter(|s| !s.is_empty());
            json!({
                "agentId": agent_id,
                "model": model,
                "effort": effort,
            })
        };

        let payload = json!({
            "action": "pin",
            "taskId": task_id,
            "stepId": step_id,
            "pick": pick,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Pin, payload).step(step_id),
            cx,
        );
    }

    pub(super) fn submit_live_task_note(&mut self, task_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let text = self.current_task_note(&task_id, cx).trim().to_owned();
        if text.is_empty() {
            self.live_tasks.action_error = Some("empty_text".into());
            self.notice(error_label("empty_text", self.theme), cx);
            cx.notify();
            return;
        }
        let payload = json!({
            "action": "note",
            "taskId": task_id,
            "text": text,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Note, payload),
            cx,
        );
    }

    pub(super) fn toggle_live_task_pinned(
        &mut self,
        task_id: String,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "pinned": pinned,
        });
        self.send_live_task_action(
            TaskActionRequest::new(task_id, ActionKind::Update, payload),
            cx,
        );
    }

    pub(super) fn open_live_task_session(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_live_tasks_inputs(cx);
        self.live_tasks.confirm_action = None;
        let known_archived = self
            .sessions
            .iter()
            .any(|s| s.archived && s.live.session_key() == Some(session_id))
            || self
                .live_tasks
                .step_session
                .as_ref()
                .is_some_and(|s| s.session_id == session_id && s.archived);
        if known_archived {
            // Match upstream: browse archived session history read-only without unarchiving.
            self.live_tasks.detail_tab = DetailTab::Steps;
            self.live_tasks.step_sub_pane = StepSubPane::Conversation;
            if let Some(task_id) = self.live_tasks.selected_task_id.clone() {
                self.request_live_task_step_session(task_id, session_id.to_owned(), cx);
            }
            cx.notify();
            return;
        }
        if self.open_linked_session(session_id, window, cx) {
            return;
        }
        self.notice(
            self.theme
                .tr("Could not open this step session.", "无法打开该步骤会话。"),
            cx,
        );
    }

    pub(super) fn open_live_task_artifact(
        &mut self,
        artifact_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = artifact_id.trim();
        if trimmed.is_empty() {
            return;
        }
        self.flush_live_tasks_for_history(cx);
        self.live_tasks.confirm_action = None;
        if self.live_artifacts_has_unsaved_draft(Some(trimmed), cx) {
            self.navigate(Page::Artifacts, window, cx);
            self.notice(
                self.theme.tr(
                    "Save or cancel your unsaved artifact edit before opening another artifact.",
                    "打开其他产物前，请先保存或取消当前未保存的编辑或评论。",
                ),
                cx,
            );
            return;
        }
        self.navigate(Page::Artifacts, window, cx);
        self.open_live_artifact(trimmed.to_owned(), cx);
    }

    pub(super) fn prepare_pin_editor(
        &mut self,
        step_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self
            .live_tasks
            .detail
            .as_ref()
            .and_then(|d| d.pins.get(&step_id))
            .cloned();
        let fallback_agent = existing.as_ref().map(|p| p.agent_id.clone()).or_else(|| {
            self.live
                .as_ref()
                .and_then(|live| live.agents().first().map(|a| a.id.clone()))
        });
        self.live_tasks.pin_step_id = Some(step_id);
        self.live_tasks.pin_agent_id = fallback_agent;
        let model_val = existing
            .as_ref()
            .and_then(|p| p.model.clone())
            .unwrap_or_default();
        let effort_val = existing
            .as_ref()
            .and_then(|p| p.effort.clone())
            .unwrap_or_default();
        if let Some(inp) = self.live_tasks.pin_model_input.clone() {
            inp.update(cx, |state, cx| state.set_value(model_val, window, cx));
        }
        if let Some(inp) = self.live_tasks.pin_effort_input.clone() {
            inp.update(cx, |state, cx| state.set_value(effort_val, window, cx));
        }
        cx.notify();
    }

    fn ensure_live_tasks_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let t = self.theme;
        let mut created = false;
        if self.live_tasks.review_note_input.is_none() {
            let ph = t.tr(
                "Note for sending back (required to send back)…",
                "打回重做说明（打回时必填）…",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.review_note_input = Some(entity);
            created = true;
        }
        if self.live_tasks.person_input.is_none() {
            let ph = t.tr("Enter your instructions or answer…", "输入您的指示或答复…");
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.person_input = Some(entity);
            created = true;
        }
        if self.live_tasks.retry_note_input.is_none() {
            let ph = t.tr("Optional guidance for retry…", "可选的重试补充说明…");
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.retry_note_input = Some(entity);
            created = true;
        }
        if self.live_tasks.step_action_input.is_none() {
            let ph = t.tr(
                "Note for completing/reopening, or new instructions to re-run step…",
                "完成/重开备注，或重新触发此步骤的新指令…",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.step_action_input = Some(entity);
            created = true;
        }
        if self.live_tasks.task_note_input.is_none() {
            let ph = t.tr(
                "Add a note for running & upcoming steps…",
                "给当前及后续步骤补充备注…",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.task_note_input = Some(entity);
            created = true;
        }
        if self.live_tasks.pin_model_input.is_none() {
            let ph = t.tr(
                "Optional model ID (leave blank for default)",
                "可选模型 ID（留空则默认）",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.pin_model_input = Some(entity);
            created = true;
        }
        if self.live_tasks.pin_effort_input.is_none() {
            let ph = t.tr(
                "Optional effort (e.g. medium / high)",
                "可选推理强度（如 medium / high）",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.pin_effort_input = Some(entity);
            created = true;
        }
        if self.live_tasks.rename_input.is_none() {
            let ph = t.tr("Task title…", "输入任务标题…");
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.rename_input = Some(entity);
            created = true;
        }
        if self.live_tasks.cb_note_input.is_none() {
            let ph = t.tr(
                "Optional note when extending circuit breaker…",
                "解除或追加熔断上限时的可选备注…",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.cb_note_input = Some(entity);
            created = true;
        }
        if self.live_tasks.pool_model_input.is_none() {
            let ph = t.tr(
                "Model ID to add to Auto pool (e.g. gpt-5.4)",
                "要加入候选池的模型 ID（如 gpt-5.4）",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.pool_model_input = Some(entity);
            created = true;
        }
        if self.live_tasks.step_chat_input.is_none() {
            let ph = t.tr(
                "Send a message to this step's session…",
                "向当前步骤会话发送消息…",
            );
            let entity = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
            let sub = cx.subscribe_in(
                &entity,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change if !this.live_tasks.syncing_inputs => {
                        this.flush_live_tasks_inputs(cx);
                        cx.notify();
                    }
                    InputEvent::PressEnter {
                        secondary: false, ..
                    } if !state.read(cx).is_composing() => {
                        if let Some(session_id) = this.live_tasks_reply_session_id()
                            && let Some(task_id) = this
                                .live_tasks
                                .detail
                                .as_ref()
                                .map(|d| d.summary.id.clone())
                        {
                            this.send_live_task_step_prompt(task_id, session_id, window, cx);
                        }
                    }
                    _ => {}
                },
            );
            self.live_tasks.subscriptions.push(sub);
            self.live_tasks.step_chat_input = Some(entity);
            created = true;
        }
        created
    }

    fn make_task_input(
        &mut self,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let entity = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(
            &entity,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) && !this.live_tasks.syncing_inputs {
                    this.flush_live_tasks_inputs(cx);
                    cx.notify();
                }
            },
        );
        self.live_tasks.subscriptions.push(sub);
        entity
    }

    fn capture_live_tasks_inputs(&self, cx: &App) -> InputSnapshot {
        let read_val = |slot: &Option<Entity<InputState>>| {
            slot.as_ref()
                .map(|inp| inp.read(cx).value().to_string())
                .unwrap_or_default()
        };
        InputSnapshot {
            review_note: read_val(&self.live_tasks.review_note_input),
            person_text: read_val(&self.live_tasks.person_input),
            person_choice: self.live_tasks.input_choice.clone(),
            retry_note: read_val(&self.live_tasks.retry_note_input),
            step_action: read_val(&self.live_tasks.step_action_input),
            task_note: read_val(&self.live_tasks.task_note_input),
        }
    }

    fn flush_live_tasks_inputs(&mut self, cx: &App) {
        if self.live_tasks.syncing_inputs {
            return;
        }
        let snapshot = self.capture_live_tasks_inputs(cx);
        self.live_tasks
            .drafts
            .flush(&self.live_tasks.active_inputs, &snapshot);
    }

    fn sync_live_tasks_inputs(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.live_tasks.active_inputs.clone();
        let next = self.live_tasks.desired_active_inputs();
        let restored = self.live_tasks.drafts.restore(&next);
        self.live_tasks.active_inputs = next.clone();
        self.live_tasks.syncing_inputs = true;

        if force || prev.review != next.review {
            set_input_if_changed(
                &self.live_tasks.review_note_input,
                restored.review_note,
                window,
                cx,
            );
        }
        if force || prev.person != next.person {
            set_input_if_changed(
                &self.live_tasks.person_input,
                restored.person_text,
                window,
                cx,
            );
            self.live_tasks.input_choice = restored.person_choice;
        }
        if force || prev.retry != next.retry {
            set_input_if_changed(
                &self.live_tasks.retry_note_input,
                restored.retry_note,
                window,
                cx,
            );
        }
        if force || prev.step_action != next.step_action {
            set_input_if_changed(
                &self.live_tasks.step_action_input,
                restored.step_action,
                window,
                cx,
            );
        }
        if force || prev.task_note != next.task_note {
            set_input_if_changed(
                &self.live_tasks.task_note_input,
                restored.task_note,
                window,
                cx,
            );
        }

        self.live_tasks.syncing_inputs = false;
    }

    fn current_review_note(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: &str,
        cx: &App,
    ) -> String {
        if self
            .live_tasks
            .active_inputs
            .matches_review(task_id, step_id, round_id)
        {
            return self
                .live_tasks
                .review_note_input
                .as_ref()
                .map(|inp| inp.read(cx).value().to_string())
                .unwrap_or_default();
        }
        self.live_tasks
            .drafts
            .review_note(task_id, step_id, round_id)
    }

    fn current_person_draft(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: &str,
        cx: &App,
    ) -> PersonDraft {
        if self
            .live_tasks
            .active_inputs
            .matches_person(task_id, step_id, round_id)
        {
            return PersonDraft {
                text: self
                    .live_tasks
                    .person_input
                    .as_ref()
                    .map(|inp| inp.read(cx).value().to_string())
                    .unwrap_or_default(),
                choice: self.live_tasks.input_choice.clone(),
            };
        }
        self.live_tasks
            .drafts
            .person_draft(task_id, step_id, round_id)
    }

    fn current_retry_note(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: Option<&str>,
        cx: &App,
    ) -> String {
        if self
            .live_tasks
            .active_inputs
            .matches_retry(task_id, step_id, round_id)
        {
            return self
                .live_tasks
                .retry_note_input
                .as_ref()
                .map(|inp| inp.read(cx).value().to_string())
                .unwrap_or_default();
        }
        self.live_tasks
            .drafts
            .retry_note(task_id, step_id, round_id)
    }

    fn current_step_action(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: Option<&str>,
        cx: &App,
    ) -> String {
        if self
            .live_tasks
            .active_inputs
            .matches_step_action(task_id, step_id, round_id)
        {
            return self
                .live_tasks
                .step_action_input
                .as_ref()
                .map(|inp| inp.read(cx).value().to_string())
                .unwrap_or_default();
        }
        self.live_tasks
            .drafts
            .step_action(task_id, step_id, round_id)
    }

    fn current_task_note(&self, task_id: &str, cx: &App) -> String {
        if self.live_tasks.active_inputs.matches_task_note(task_id) {
            return self
                .live_tasks
                .task_note_input
                .as_ref()
                .map(|inp| inp.read(cx).value().to_string())
                .unwrap_or_default();
        }
        self.live_tasks.drafts.task_note(task_id)
    }
}

fn infer_step_attachment_kind_and_mime(
    path: &std::path::Path,
) -> (&'static str, Option<&'static str>) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => ("image", Some("image/png")),
        Some("jpg" | "jpeg") => ("image", Some("image/jpeg")),
        Some("webp") => ("image", Some("image/webp")),
        Some("gif") => ("image", Some("image/gif")),
        Some("svg") => ("image", Some("image/svg+xml")),
        Some("bmp") => ("image", Some("image/bmp")),
        Some("pdf") => ("file", Some("application/pdf")),
        Some("json") => ("file", Some("application/json")),
        Some("yaml" | "yml") => ("file", Some("application/yaml")),
        Some("md" | "markdown") => ("file", Some("text/markdown")),
        Some("txt" | "log") => ("file", Some("text/plain")),
        Some("csv") => ("file", Some("text/csv")),
        _ => ("file", None),
    }
}

fn step_attachments_to_json(items: &[StepAttachmentDraft]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|a| {
                let mut obj = serde_json::Map::new();
                obj.insert("kind".into(), json!(a.kind));
                obj.insert("name".into(), json!(a.name));
                obj.insert("path".into(), json!(a.path));
                if let Some(mime) = &a.mime_type {
                    obj.insert("mimeType".into(), json!(mime));
                }
                Value::Object(obj)
            })
            .collect(),
    )
}

fn set_input_if_changed(
    slot: &Option<Entity<InputState>>,
    next: String,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    if let Some(inp) = slot.clone()
        && inp.read(cx).value().as_str() != next.as_str()
    {
        inp.update(cx, |state, cx| state.set_value(next, window, cx));
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::{
        ActionKind, PendingStepSession, ReceiveOutcome, State, StepAttachmentDraft, StepBy,
        StepMode, StepSessionRequestKind, TaskActionRequest, infer_step_attachment_kind_and_mime,
        model, step_attachments_to_json,
    };

    #[test]
    fn task_action_request_builder_populates_target_metadata() {
        let req = TaskActionRequest::new(
            "t-1".into(),
            ActionKind::ReopenRound,
            json!({ "action": "reopenRound", "taskId": "t-1" }),
        )
        .step("review".into())
        .round("r-2".into())
        .with_retry_input(true);

        assert_eq!(req.task_id, "t-1");
        assert_eq!(req.step_id.as_deref(), Some("review"));
        assert_eq!(req.round_id.as_deref(), Some("r-2"));
        assert!(req.from_retry_input);
        assert_eq!(req.kind, ActionKind::ReopenRound);

        let cleared = TaskActionRequest::new(
            "t-2".into(),
            ActionKind::RetriggerStep,
            json!({ "action": "retriggerStep", "taskId": "t-2" }),
        )
        .step("plan".into())
        .opt_round(None);
        assert_eq!(cleared.round_id, None);
        assert!(!cleared.from_retry_input);
    }

    #[test]
    fn step_attachments_infer_mime_and_serialize_cleanly() {
        assert_eq!(
            infer_step_attachment_kind_and_mime(Path::new("shot.PNG")),
            ("image", Some("image/png"))
        );
        assert_eq!(
            infer_step_attachment_kind_and_mime(Path::new("spec.yaml")),
            ("file", Some("application/yaml"))
        );
        assert_eq!(
            infer_step_attachment_kind_and_mime(Path::new("blob.bin")),
            ("file", None)
        );

        let serialized = step_attachments_to_json(&[
            StepAttachmentDraft {
                kind: "image".into(),
                name: "shot.png".into(),
                path: "/tmp/shot.png".into(),
                mime_type: Some("image/png".into()),
            },
            StepAttachmentDraft {
                kind: "file".into(),
                name: "blob.bin".into(),
                path: "/tmp/blob.bin".into(),
                mime_type: None,
            },
        ]);
        assert_eq!(
            serialized,
            json!([
                {
                    "kind": "image",
                    "name": "shot.png",
                    "path": "/tmp/shot.png",
                    "mimeType": "image/png"
                },
                {
                    "kind": "file",
                    "name": "blob.bin",
                    "path": "/tmp/blob.bin"
                }
            ])
        );
    }

    #[test]
    fn workflow_parallel_stages_groups_fanout_and_ignores_back_edges() {
        let make_step = |id: &str, to: Vec<&str>| model::WorkflowStep {
            id: id.into(),
            name: id.into(),
            prefix: None,
            mode: StepMode::Auto,
            by: StepBy::Agent,
            prompt: String::new(),
            outcomes: vec![model::WorkflowOutcome {
                name: "done".into(),
                label: "Done".into(),
                to: to.into_iter().map(str::to_owned).collect(),
                end: None,
            }],
            input: None,
            host: None,
        };
        let steps = vec![
            make_step("plan", vec!["code", "docs"]),
            make_step("code", vec!["review"]),
            make_step("docs", vec!["review"]),
            make_step("review", vec!["plan"]),
        ];
        let stages = model::workflow_parallel_stages(&steps);
        assert_eq!(stages, vec![vec![0], vec![1, 2], vec![3]]);

        let mut state = State {
            selected_task_id: Some("task-1".into()),
            pending_step_session: Some(PendingStepSession {
                id: 0,
                token: 77,
                task_id: "task-1".into(),
                session_id: "sess-1".into(),
                kind: StepSessionRequestKind::Read,
            }),
            ..State::default()
        };
        let outcome = state.apply_response(
            0,
            77,
            0,
            Ok(json!({
                "action": "readStepSession",
                "revision": 5,
                "taskId": "task-1",
                "sessionId": "sess-1",
                "title": "01 Plan",
                "status": "working",
                "totalEntries": 2,
                "entries": [
                    { "id": "m1", "role": "kettu", "text": "Start step" },
                    { "id": "m2", "role": "assistant", "text": "Drafting plan", "streaming": true }
                ]
            })),
        );
        assert!(matches!(outcome, ReceiveOutcome::Updated { .. }));
        let snap = state.step_session.as_ref().expect("step session loaded");
        assert_eq!(snap.session_id, "sess-1");
        assert!(!snap.archived);
        assert_eq!(snap.entries.len(), 2);
        assert!(snap.entries[1].streaming);

        // Archived step session snapshot preserves read-only flag.
        state.pending_step_session = Some(PendingStepSession {
            id: 0,
            token: 78,
            task_id: "task-1".into(),
            session_id: "sess-arch".into(),
            kind: StepSessionRequestKind::Read,
        });
        let archived_outcome = state.apply_response(
            0,
            78,
            0,
            Ok(json!({
                "action": "readStepSession",
                "revision": 6,
                "taskId": "task-1",
                "sessionId": "sess-arch",
                "title": "01 Plan (Archived)",
                "status": "ready",
                "archived": true,
                "totalEntries": 1,
                "entries": [
                    { "id": "m1", "role": "assistant", "text": "Historical result" }
                ]
            })),
        );
        assert!(matches!(archived_outcome, ReceiveOutcome::Updated { .. }));
        let arch_snap = state.step_session.as_ref().expect("archived snap loaded");
        assert!(arch_snap.archived);

        // Archive action verifies host archived==true, clears open selection, and queues undo toast;
        // a spoofed/unarchived response must be treated as failure (never fake success).
        let mut arch_state = State {
            selected_task_id: Some("task-1".into()),
            pending_action: Some(model::PendingAction {
                id: 0,
                token: 81,
                task_id: "task-1".into(),
                step_id: None,
                round_id: None,
                from_retry_input: false,
                kind: ActionKind::Archive,
            }),
            ..State::default()
        };
        let fail_outcome = arch_state.apply_response(
            0,
            81,
            0,
            Ok(json!({
                "action": "update",
                "revision": 7,
                "task": {
                    "id": "task-1",
                    "projectName": "Orbit",
                    "title": "Ship feature",
                    "workflowName": "Delivery",
                    "status": "done",
                    "stepTotal": 1,
                    "stepDone": 1,
                    "needsYou": false,
                    "error": false,
                    "pinned": false,
                    "archived": false,
                    "unread": false,
                    "updatedAt": 100
                }
            })),
        );
        assert!(matches!(
            fail_outcome,
            ReceiveOutcome::Updated {
                notice: Some(model::NoticeKind::ActionFailed),
                ..
            }
        ));
        assert!(arch_state.pending_archive_undo.is_none());

        arch_state.pending_action = Some(model::PendingAction {
            id: 0,
            token: 82,
            task_id: "task-1".into(),
            step_id: None,
            round_id: None,
            from_retry_input: false,
            kind: ActionKind::Archive,
        });
        let ok_outcome = arch_state.apply_response(
            0,
            82,
            0,
            Ok(json!({
                "action": "update",
                "revision": 8,
                "task": {
                    "id": "task-1",
                    "projectName": "Orbit",
                    "title": "Ship feature",
                    "workflowName": "Delivery",
                    "status": "done",
                    "stepTotal": 1,
                    "stepDone": 1,
                    "needsYou": false,
                    "error": false,
                    "pinned": false,
                    "archived": true,
                    "archivedAt": 200,
                    "unread": false,
                    "updatedAt": 200
                }
            })),
        );
        assert!(matches!(
            ok_outcome,
            ReceiveOutcome::Updated {
                notice: Some(model::NoticeKind::Archived),
                ..
            }
        ));
        assert!(arch_state.selected_task_id.is_none());
        assert_eq!(
            arch_state.pending_archive_undo,
            Some(("task-1".into(), "Ship feature".into()))
        );
    }

    #[test]
    fn prompt_step_session_reloads_detail_and_clear_asking_clears_question_state() {
        let mut state = State {
            selected_task_id: Some("task-q".into()),
            pending_step_session: Some(PendingStepSession {
                id: 0,
                token: 90,
                task_id: "task-q".into(),
                session_id: "sess-q".into(),
                kind: StepSessionRequestKind::Prompt,
            }),
            ..State::default()
        };
        let prompt_outcome = state.apply_response(
            0,
            90,
            0,
            Ok(json!({
                "action": "promptStepSession",
                "revision": 10,
                "taskId": "task-q",
                "sessionId": "sess-q",
                "title": "01 Design",
                "status": "working",
                "totalEntries": 1,
                "entries": [
                    { "id": "u-1", "role": "user", "text": "Use PostgreSQL." }
                ]
            })),
        );
        assert_eq!(
            prompt_outcome,
            ReceiveOutcome::Updated {
                reload_detail: Some("task-q".into()),
                clear_inputs: false,
                notice: None,
            }
        );

        state.pending_action = Some(model::PendingAction {
            id: 0,
            token: 91,
            task_id: "task-q".into(),
            step_id: Some("design".into()),
            round_id: Some("r-1".into()),
            from_retry_input: false,
            kind: ActionKind::ClearAsking,
        });
        let clear_outcome = state.apply_response(
            0,
            91,
            0,
            Ok(json!({
                "action": "clearAsking",
                "revision": 11,
                "task": {
                    "id": "task-q",
                    "projectName": "Orbit",
                    "title": "Database choice",
                    "workflowName": "Delivery",
                    "status": "running",
                    "stepTotal": 1,
                    "stepDone": 0,
                    "needsYou": false,
                    "needKinds": [],
                    "error": false,
                    "running": true,
                    "pinned": false,
                    "archived": false,
                    "unread": false,
                    "updatedAt": 300,
                    "steps": [
                        { "id": "design", "name": "Design", "mode": "collab", "state": "running", "rounds": 1 }
                    ],
                    "workflowSteps": [
                        {
                            "id": "design",
                            "name": "Design",
                            "mode": "collab",
                            "by": "agent",
                            "prompt": "Design schema",
                            "outcomes": []
                        }
                    ],
                    "rounds": [
                        {
                            "id": "r-1",
                            "stepId": "design",
                            "n": 1,
                            "state": "working",
                            "queuedAt": 100,
                            "asking": false,
                            "awaitingUser": false
                        }
                    ],
                    "needs": []
                }
            })),
        );
        assert_eq!(
            clear_outcome,
            ReceiveOutcome::Updated {
                reload_detail: None,
                clear_inputs: false,
                notice: Some(model::NoticeKind::AskingCleared),
            }
        );
        assert!(!state.task_has_question("task-q"));
        assert!(state.task_question("task-q").is_none());
        let detail = state.detail.as_ref().expect("detail applied");
        assert!(!detail.rounds[0].asking);
        assert!(!detail.rounds[0].awaiting_user);
        assert!(detail.rounds[0].question.is_none());
    }
}
