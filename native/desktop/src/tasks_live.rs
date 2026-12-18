//! Live Tasks workbench state, host service dispatch, and GPUI view for `--live` mode (`tasks.*`).
mod drafts;
mod model;
mod view;

use gpui::{AnyElement, App, AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::{Page, Workbench};

use drafts::{InputSnapshot, PersonDraft};
use model::{
    ActionKind, ConfirmAction, ConfirmKind, DetailTab, NoticeKind, PendingAction, PendingDetail,
    PendingList, PendingSessions, ReceiveOutcome, RoundState, StepBy, StepMode, StuckReason,
    TaskNeed, TaskStatus, error_label, is_live_round_state, is_reopenable_round_state,
    latest_round_for_step, step_mode_label,
};
pub(crate) use model::{SidebarTask, State};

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
                    }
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
        self.flush_live_tasks_inputs(cx);
        let outcome = self
            .live_tasks
            .apply_response(id, token, self.active, result);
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
            let text = match kind {
                NoticeKind::Refreshed => t.tr("Tasks refreshed.", "任务列表已刷新。"),
                NoticeKind::ReviewApproved => t.tr("Step approved.", "步骤评审已通过。"),
                NoticeKind::ReviewSentBack => t.tr("Sent back with note.", "已附备注打回重做。"),
                NoticeKind::Answered => t.tr("Input submitted.", "人工输入已提交。"),
                NoticeKind::Retried => t.tr("Step retry started.", "已触发步骤重试。"),
                NoticeKind::Cancelled => t.tr("Task cancelled.", "任务已取消。"),
                NoticeKind::PinSaved => t.tr("Step pin updated.", "步骤模型固定已更新。"),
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
                NoticeKind::RoundReopened => t.tr("Round reopened.", "已原地重开当前轮次。"),
                NoticeKind::WorkflowSavedApproved => t.tr(
                    "Saved and approved as a reusable workflow in your local library (not started or published).",
                    "已保存并批准为本地可复用工作流（未自动运行或发布）。",
                ),
                NoticeKind::WorkflowSavedUnapproved => t.tr(
                    "Workflow saved to your local library, but it is not approved/usable yet. Review it in Workflows.",
                    "工作流已保存到本地库，但尚未处于批准可用状态，请前往「工作流」页面核对。",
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
            };
            self.notice(text, cx);
        }

        if let Some(task_id) = reload_detail
            && self.services_ready()
        {
            self.request_live_task_detail(task_id, cx);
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

    pub(super) fn request_live_tasks_list(&mut self, manual: bool, cx: &mut Context<Self>) {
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
            self.live_tasks.selected_step_id = self
                .live_tasks
                .drafts
                .saved_step(&task_id)
                .map(str::to_owned);
            self.live_tasks.detail_tab = DetailTab::Steps;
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
            self.request_live_task_detail(task_id, cx);
        }
        cx.notify();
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
        if self.live_tasks.detail_tab == DetailTab::Pin {
            self.prepare_pin_editor(step_id, window, cx);
        }
        self.sync_live_tasks_inputs(false, window, cx);
        cx.notify();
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

        let id = self.active;
        if let Some(token) = self.send_service("tasks", id, Value::Object(payload), cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id,
                step_id: Some(step_id),
                round_id: Some(round_id),
                from_retry_input: false,
                kind: if approve {
                    ActionKind::ReviewApprove
                } else {
                    ActionKind::ReviewSendBack
                },
            });
            cx.notify();
        }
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

        let use_trigger_input = has_input_cfg || choice.is_some() || outcome_count <= 1;
        if use_trigger_input && input_required && text.is_empty() && choice.is_none() {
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

        let id = self.active;
        if let Some(token) = self.send_service("tasks", id, Value::Object(payload), cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id,
                step_id: Some(step_id),
                round_id: Some(round_id),
                from_retry_input: false,
                kind,
            });
            cx.notify();
        }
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

        let id = self.active;
        if let Some(token) = self.send_service("tasks", id, Value::Object(payload), cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id,
                step_id: Some(step_id),
                round_id: bound_round,
                from_retry_input: true,
                kind: ActionKind::Retry,
            });
            cx.notify();
        }
    }

    pub(super) fn stage_cancel_task(&mut self, task_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        self.live_tasks.confirm_action = Some(ConfirmAction {
            kind: ConfirmKind::Cancel,
            task_id,
            step_id: None,
            round_id: None,
            round_n: None,
            outcome: None,
            outcome_label: None,
            text: None,
            workflow_hash: None,
            restarts_ended: false,
            from_retry_input: false,
        });
        cx.notify();
    }

    pub(super) fn stage_save_workflow(&mut self, task_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        enum SaveCheck {
            Ready { hash: String, desc: Option<String> },
            AlreadySaved,
            Conflict,
        }
        let t = self.theme;
        let check = match self.live_tasks.detail.as_ref() {
            Some(view) if view.summary.id == task_id => {
                if view.save_workflow.saved.is_some() {
                    SaveCheck::AlreadySaved
                } else if view.summary.status == TaskStatus::Done
                    && view.save_workflow.eligible
                    && !view.workflow_steps.is_empty()
                    && !view.summary.workflow_name.trim().is_empty()
                    && let Some(hash) = view.save_workflow.workflow_hash.clone()
                {
                    let steps_preview = view
                        .workflow_steps
                        .iter()
                        .take(5)
                        .enumerate()
                        .map(|(idx, step)| {
                            format!(
                                "{:02} {} ({})",
                                idx + 1,
                                step.name,
                                step_mode_label(step.mode, t)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" → ");
                    let steps_line = if view.workflow_steps.len() > 5 {
                        if t.zh {
                            format!("{steps_preview} 等 {} 步", view.workflow_steps.len())
                        } else {
                            format!("{steps_preview} (+{} more)", view.workflow_steps.len() - 5)
                        }
                    } else {
                        steps_preview
                    };
                    let mut parts = Vec::new();
                    if let Some(desc) = view
                        .save_workflow
                        .workflow_description
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                    {
                        parts.push(desc.trim().to_owned());
                    }
                    parts.push(if t.zh {
                        format!("步骤：{steps_line}")
                    } else {
                        format!("Steps: {steps_line}")
                    });
                    SaveCheck::Ready {
                        hash,
                        desc: Some(parts.join(" · ")),
                    }
                } else {
                    SaveCheck::Conflict
                }
            }
            _ => SaveCheck::Conflict,
        };
        match check {
            SaveCheck::Ready { hash, desc } => {
                self.live_tasks.confirm_action = Some(ConfirmAction {
                    kind: ConfirmKind::SaveWorkflow,
                    task_id,
                    step_id: None,
                    round_id: None,
                    round_n: None,
                    outcome: None,
                    outcome_label: None,
                    text: desc,
                    workflow_hash: Some(hash),
                    restarts_ended: false,
                    from_retry_input: false,
                });
                self.live_tasks.action_error = None;
                cx.notify();
            }
            SaveCheck::AlreadySaved => {
                self.notice(
                    self.theme.tr(
                        "This workflow is already saved in your local library.",
                        "该工作流已保存在本地工作流库中，无需重复保存。",
                    ),
                    cx,
                );
            }
            SaveCheck::Conflict => {
                self.live_tasks.action_error = Some("conflict".into());
                self.notice(error_label("conflict", self.theme), cx);
                self.request_live_task_detail(task_id, cx);
            }
        }
    }

    pub(super) fn stage_complete_step(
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
        let info = self.live_tasks.detail.as_ref().and_then(|view| {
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
            let chosen = if let Some(ref name) = outcome {
                step.outcomes.iter().find(|o| &o.name == name)
            } else if step.outcomes.len() == 1 {
                step.outcomes.first()
            } else {
                None
            }?;
            Some((round.n, chosen.name.clone(), chosen.label.clone()))
        });
        let Some((round_n, outcome_name, outcome_label)) = info else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };
        let note = self
            .current_step_action(&task_id, &step_id, Some(round_id.as_str()), cx)
            .trim()
            .to_owned();
        let note = (!note.is_empty()).then_some(note);
        self.live_tasks.confirm_action = Some(ConfirmAction {
            kind: ConfirmKind::CompleteStep,
            task_id,
            step_id: Some(step_id),
            round_id: Some(round_id),
            round_n: Some(round_n),
            outcome: Some(outcome_name),
            outcome_label: Some(outcome_label),
            text: note,
            workflow_hash: None,
            restarts_ended: false,
            from_retry_input: false,
        });
        self.live_tasks.action_error = None;
        cx.notify();
    }

    pub(super) fn stage_retrigger_step(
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
                latest.map(|r| r.n),
                view.summary.status != TaskStatus::Running,
            ))
        });
        let Some((by, input_required, expected_round_id, round_n, restarts_ended)) = info else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };
        let text = self
            .current_step_action(&task_id, &step_id, expected_round_id.as_deref(), cx)
            .trim()
            .to_owned();
        if (by == StepBy::Agent || input_required) && text.is_empty() {
            self.live_tasks.action_error = Some("empty_text".into());
            self.notice(
                self.theme.tr(
                    "Enter new instructions before re-running from this step.",
                    "重新触发此步骤前请先输入新的指示或说明。",
                ),
                cx,
            );
            cx.notify();
            return;
        }
        self.live_tasks.confirm_action = Some(ConfirmAction {
            kind: ConfirmKind::RetriggerStep,
            task_id,
            step_id: Some(step_id),
            round_id: expected_round_id,
            round_n,
            outcome: None,
            outcome_label: None,
            text: (!text.is_empty()).then_some(text),
            workflow_hash: None,
            restarts_ended,
            from_retry_input: false,
        });
        self.live_tasks.action_error = None;
        cx.notify();
    }

    pub(super) fn stage_clear_asking(
        &mut self,
        task_id: String,
        step_id: String,
        round_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let round_n = self.live_tasks.detail.as_ref().and_then(|view| {
            if view.summary.id != task_id
                || view.summary.status != TaskStatus::Running
                || view.circuit_breaker_tripped
            {
                return None;
            }
            let latest = latest_round_for_step(view, &step_id)?;
            if latest.id != round_id {
                return None;
            }
            Some(latest.n)
        });
        let Some(round_n) = round_n else {
            self.live_tasks.action_error = Some("conflict".into());
            self.notice(error_label("conflict", self.theme), cx);
            self.request_live_task_detail(task_id, cx);
            return;
        };
        self.live_tasks.confirm_action = Some(ConfirmAction {
            kind: ConfirmKind::ClearAsking,
            task_id,
            step_id: Some(step_id),
            round_id: Some(round_id),
            round_n: Some(round_n),
            outcome: None,
            outcome_label: None,
            text: None,
            workflow_hash: None,
            restarts_ended: false,
            from_retry_input: false,
        });
        self.live_tasks.action_error = None;
        cx.notify();
    }

    pub(super) fn stage_reopen_round(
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
        let check = self.live_tasks.detail.as_ref().and_then(|view| {
            if view.summary.id != task_id
                || view.summary.status != TaskStatus::Running
                || view.circuit_breaker_tripped
            {
                return None;
            }
            let latest = latest_round_for_step(view, &step_id)?;
            if latest.id != round_id || !is_reopenable_round_state(latest.state) {
                return None;
            }
            if latest
                .stuck
                .as_ref()
                .is_some_and(|s| s.reason == StuckReason::SendBackLimit)
            {
                return Some(Err("operation_restricted"));
            }
            Some(Ok(latest.n))
        });
        let round_n = match check {
            Some(Ok(n)) => n,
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
        let raw = if from_retry_input {
            self.current_retry_note(&task_id, &step_id, Some(round_id.as_str()), cx)
        } else {
            self.current_step_action(&task_id, &step_id, Some(round_id.as_str()), cx)
        };
        let trimmed = raw.trim().to_owned();
        let note = (!trimmed.is_empty()).then_some(trimmed);
        self.live_tasks.confirm_action = Some(ConfirmAction {
            kind: ConfirmKind::ReopenRound,
            task_id,
            step_id: Some(step_id),
            round_id: Some(round_id),
            round_n: Some(round_n),
            outcome: None,
            outcome_label: None,
            text: note,
            workflow_hash: None,
            restarts_ended: false,
            from_retry_input,
        });
        self.live_tasks.action_error = None;
        cx.notify();
    }

    pub(super) fn confirm_live_task_action(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let Some(action) = self.live_tasks.confirm_action.clone() else {
            return;
        };
        let pending_step = action.step_id.clone();
        let pending_round = action.round_id.clone();
        let from_retry_input = action.from_retry_input;
        let mut payload = serde_json::Map::new();
        let kind = match action.kind {
            ConfirmKind::Cancel => {
                payload.insert("action".into(), json!("cancel"));
                payload.insert("taskId".into(), json!(action.task_id));
                payload.insert("confirmed".into(), json!(true));
                ActionKind::Cancel
            }
            ConfirmKind::CompleteStep => {
                let (Some(step_id), Some(round_id)) = (action.step_id, action.round_id) else {
                    return;
                };
                payload.insert("action".into(), json!("completeStep"));
                payload.insert("taskId".into(), json!(action.task_id));
                payload.insert("stepId".into(), json!(step_id));
                payload.insert("roundId".into(), json!(round_id));
                if let Some(outcome) = action.outcome {
                    payload.insert("outcome".into(), json!(outcome));
                }
                if let Some(note) = action.text {
                    payload.insert("note".into(), json!(note));
                }
                payload.insert("confirmed".into(), json!(true));
                ActionKind::CompleteStep
            }
            ConfirmKind::RetriggerStep => {
                let Some(step_id) = action.step_id else {
                    return;
                };
                payload.insert("action".into(), json!("retriggerStep"));
                payload.insert("taskId".into(), json!(action.task_id));
                payload.insert("stepId".into(), json!(step_id));
                payload.insert("expectedRoundId".into(), json!(action.round_id));
                if let Some(text) = action.text {
                    payload.insert("text".into(), json!(text));
                }
                payload.insert("confirmed".into(), json!(true));
                ActionKind::RetriggerStep
            }
            ConfirmKind::ClearAsking => {
                let (Some(step_id), Some(round_id)) = (action.step_id, action.round_id) else {
                    return;
                };
                payload.insert("action".into(), json!("clearAsking"));
                payload.insert("taskId".into(), json!(action.task_id));
                payload.insert("stepId".into(), json!(step_id));
                payload.insert("roundId".into(), json!(round_id));
                payload.insert("confirmed".into(), json!(true));
                ActionKind::ClearAsking
            }
            ConfirmKind::ReopenRound => {
                let (Some(step_id), Some(round_id)) = (action.step_id, action.round_id) else {
                    return;
                };
                payload.insert("action".into(), json!("reopenRound"));
                payload.insert("taskId".into(), json!(action.task_id));
                payload.insert("stepId".into(), json!(step_id));
                payload.insert("roundId".into(), json!(round_id));
                if let Some(note) = action.text {
                    payload.insert("note".into(), json!(note));
                }
                payload.insert("confirmed".into(), json!(true));
                ActionKind::ReopenRound
            }
            ConfirmKind::SaveWorkflow => {
                let Some(expected_hash) = action.workflow_hash else {
                    return;
                };
                let valid = self.live_tasks.detail.as_ref().is_some_and(|view| {
                    view.summary.id == action.task_id
                        && view.summary.status == TaskStatus::Done
                        && view.save_workflow.eligible
                        && !view.workflow_steps.is_empty()
                        && !view.summary.workflow_name.trim().is_empty()
                        && view.save_workflow.saved.is_none()
                        && view.save_workflow.workflow_hash.as_deref()
                            == Some(expected_hash.as_str())
                });
                if !valid {
                    self.live_tasks.confirm_action = None;
                    self.live_tasks.action_error = Some("conflict".into());
                    self.notice(error_label("conflict", self.theme), cx);
                    self.request_live_task_detail(action.task_id, cx);
                    return;
                }
                payload.insert("action".into(), json!("saveWorkflow"));
                payload.insert("taskId".into(), json!(action.task_id));
                payload.insert("expectedWorkflowHash".into(), json!(expected_hash));
                payload.insert("confirmed".into(), json!(true));
                ActionKind::SaveWorkflow
            }
        };

        let id = self.active;
        if let Some(token) = self.send_service("tasks", id, Value::Object(payload), cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id: action.task_id,
                step_id: pending_step,
                round_id: pending_round,
                from_retry_input,
                kind,
            });
            cx.notify();
        }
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

        let id = self.active;
        let payload = json!({
            "action": "pin",
            "taskId": task_id,
            "stepId": step_id,
            "pick": pick,
        });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id,
                step_id: Some(step_id),
                round_id: None,
                from_retry_input: false,
                kind: ActionKind::Pin,
            });
            cx.notify();
        }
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
        let id = self.active;
        let payload = json!({
            "action": "note",
            "taskId": task_id,
            "text": text,
        });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id,
                step_id: None,
                round_id: None,
                from_retry_input: false,
                kind: ActionKind::Note,
            });
            cx.notify();
        }
    }

    pub(super) fn toggle_live_task_pinned(
        &mut self,
        task_id: String,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "update",
            "taskId": task_id,
            "pinned": pinned,
        });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id,
                step_id: None,
                round_id: None,
                from_retry_input: false,
                kind: ActionKind::Update,
            });
            cx.notify();
        }
    }

    pub(super) fn open_live_task_session(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_live_tasks_inputs(cx);
        self.live_tasks.confirm_action = None;
        if let Some(index) = self
            .sessions
            .iter()
            .position(|s| !s.archived && s.live.session_key() == Some(session_id))
        {
            self.open_session(index, window, cx);
            return;
        }
        self.notice(
            self.theme.tr(
                "This step session is archived or not loaded in the sidebar.",
                "该步骤会话已归档或尚未加载到侧栏中。",
            ),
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
