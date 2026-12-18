//! Live Tasks workbench state, host service dispatch, and GPUI view for `--live` mode (`tasks.*`).
mod model;
mod view;

use gpui::{AnyElement, AppContext as _, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState};
use serde_json::{Value, json};

use crate::{Page, Workbench};

pub(crate) use model::State;
use model::{
    ActionKind, DetailTab, NoticeKind, PendingAction, PendingDetail, PendingList, ReceiveOutcome,
    RoundState, StepBy, StuckReason, TaskNeed, TaskStatus, error_label, latest_round_for_step,
};

impl Workbench {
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
        self.navigate_subpage(Page::Overview, crate::actions::SubPage::Tasks, window, cx);

        let target_id = target.and_then(|raw| {
            let trimmed = raw.trim().to_owned();
            (!trimmed.is_empty()).then_some(trimmed)
        });

        match target_id {
            Some(task_id) => {
                self.select_live_task(task_id, window, cx);
                self.ensure_live_tasks_loaded(cx);
            }
            None => {
                self.live_tasks.selected_task_id = None;
                self.live_tasks.detail = None;
                self.live_tasks.detail_error = None;
                self.live_tasks.selected_step_id = None;
                self.live_tasks.reset_step_drafts();
                self.ensure_live_tasks_loaded(cx);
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
        self.ensure_live_tasks_inputs(window, cx);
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

        if clear_inputs {
            self.clear_live_tasks_draft_inputs(window, cx);
        }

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

    pub(super) fn ensure_live_tasks_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !self.live_tasks.needs_initial_load() {
            return;
        }
        self.request_live_tasks_list(false, cx);
    }

    pub(super) fn refresh_live_tasks(&mut self, cx: &mut Context<Self>) {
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
        let changed = self.live_tasks.selected_task_id.as_deref() != Some(task_id.as_str());
        self.live_tasks.selected_task_id = Some(task_id.clone());
        self.live_tasks.detail_error = None;
        if changed {
            self.live_tasks.detail = None;
            self.live_tasks.selected_step_id = None;
            self.live_tasks.detail_tab = DetailTab::Steps;
            self.live_tasks.pin_step_id = None;
            self.live_tasks.pin_agent_id = None;
            self.live_tasks.reset_step_drafts();
            self.clear_live_tasks_draft_inputs(window, cx);
        }
        if self.services_ready() {
            self.request_live_task_detail(task_id, cx);
        }
        cx.notify();
    }

    pub(super) fn request_live_task_detail(&mut self, task_id: String, cx: &mut Context<Self>) {
        let id = self.active;
        let payload = json!({ "action": "get", "taskId": task_id });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.pending_detail = Some(PendingDetail { id, token, task_id });
            self.live_tasks.detail_error = None;
            cx.notify();
        }
    }

    pub(super) fn close_live_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.live_tasks.confirm_cancel_task_id = None;
        self.navigate(Page::Overview, window, cx);
    }

    pub(super) fn back_to_live_tasks_list(&mut self, cx: &mut Context<Self>) {
        self.live_tasks.selected_task_id = None;
        self.live_tasks.detail = None;
        self.live_tasks.detail_error = None;
        self.live_tasks.selected_step_id = None;
        self.live_tasks.reset_step_drafts();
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
            .live_tasks
            .review_note_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();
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

        let text = self
            .live_tasks
            .person_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let choice = self.live_tasks.input_choice.clone();

        let use_trigger_input = has_input_cfg || choice.is_some() || outcome_count <= 1;
        if use_trigger_input && input_required && text.is_empty() && choice.is_none() {
            self.live_tasks.action_error = Some("empty_text".into());
            self.notice(error_label("empty_text", self.theme), cx);
            cx.notify();
            return;
        }

        let resolved_outcome = outcome.or_else(|| {
            if outcome_count == 1 && !first_outcome.is_empty() {
                Some(first_outcome)
            } else {
                None
            }
        });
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
            .live_tasks
            .retry_note_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("retry"));
        payload.insert("taskId".into(), json!(task_id));
        payload.insert("stepId".into(), json!(step_id));
        if let Some(rid) = bound_round {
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
                kind: ActionKind::Retry,
            });
            cx.notify();
        }
    }

    pub(super) fn submit_live_task_cancel(&mut self, task_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        if self.live_tasks.confirm_cancel_task_id.as_deref() != Some(task_id.as_str()) {
            self.live_tasks.confirm_cancel_task_id = Some(task_id);
            cx.notify();
            return;
        }
        let id = self.active;
        let payload = json!({
            "action": "cancel",
            "taskId": task_id,
            "confirmed": true,
        });
        if let Some(token) = self.send_service("tasks", id, payload, cx) {
            self.live_tasks.action_error = None;
            self.live_tasks.pending_action = Some(PendingAction {
                id,
                token,
                task_id,
                kind: ActionKind::Cancel,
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
                kind: ActionKind::Pin,
            });
            cx.notify();
        }
    }

    pub(super) fn submit_live_task_note(&mut self, task_id: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || self.live_tasks.action_busy() {
            return;
        }
        let text = self
            .live_tasks
            .task_note_input
            .as_ref()
            .map(|inp| inp.read(cx).value().trim().to_owned())
            .unwrap_or_default();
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
        self.navigate(Page::Artifacts, window, cx);
        self.open_live_artifact(artifact_id, cx);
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

    fn ensure_live_tasks_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if self.live_tasks.review_note_input.is_none() {
            let ph = t.tr(
                "Note for sending back (required to send back)…",
                "打回重做说明（打回时必填）…",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.review_note_input = Some(entity);
        }
        if self.live_tasks.person_input.is_none() {
            let ph = t.tr("Enter your instructions or answer…", "输入您的指示或答复…");
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.person_input = Some(entity);
        }
        if self.live_tasks.retry_note_input.is_none() {
            let ph = t.tr("Optional guidance for retry…", "可选的重试补充说明…");
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.retry_note_input = Some(entity);
        }
        if self.live_tasks.task_note_input.is_none() {
            let ph = t.tr(
                "Add a note for running & upcoming steps…",
                "给当前及后续步骤补充备注…",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.task_note_input = Some(entity);
        }
        if self.live_tasks.pin_model_input.is_none() {
            let ph = t.tr(
                "Optional model ID (leave blank for default)",
                "可选模型 ID（留空则默认）",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.pin_model_input = Some(entity);
        }
        if self.live_tasks.pin_effort_input.is_none() {
            let ph = t.tr(
                "Optional effort (e.g. medium / high)",
                "可选推理强度（如 medium / high）",
            );
            let entity = self.make_task_input(ph, window, cx);
            self.live_tasks.pin_effort_input = Some(entity);
        }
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
            |_this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );
        self.live_tasks.subscriptions.push(sub);
        entity
    }

    fn clear_live_tasks_draft_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for slot in [
            self.live_tasks.review_note_input.clone(),
            self.live_tasks.person_input.clone(),
            self.live_tasks.retry_note_input.clone(),
            self.live_tasks.task_note_input.clone(),
        ]
        .into_iter()
        .flatten()
        {
            slot.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        }
    }
}
