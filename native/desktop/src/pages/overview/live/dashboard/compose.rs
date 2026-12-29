//! A task inspection must not replace the selection or drafts in the Tasks workbench.
use super::super::flow;
use super::*;
use crate::tasks_live::{TaskStatus, TaskSummary};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Target {
    Session(String),
    Step(String, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Queue,
    Retrigger,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Retrigger => "retrigger",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Output {
    pub(super) title: Option<String>,
    pub(super) detail: Option<String>,
    pub(super) artifact_id: Option<String>,
    pub(super) url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DetailStep {
    pub(super) id: String,
    round_id: Option<String>,
    mode: Option<Mode>,
    pub(super) note: Option<String>,
    pub(super) problem: Option<String>,
    pub(super) outcome: Option<String>,
    pub(super) document: Option<Output>,
}

#[derive(Deserialize)]
pub(super) struct Detail {
    pub(super) task: TaskSummary,
    pub(super) text: String,
    pub(super) outputs: Vec<Output>,
    pub(super) steps: Vec<DetailStep>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Editor {
    target: Target,
    step_action: Option<(Mode, Option<String>)>,
}

struct Loading {
    row: usize,
    token: u32,
    task: String,
    at: i64,
}

struct Sending {
    row: usize,
    token: u32,
    editor: Editor,
    sent: String,
    target_id: String,
}

#[derive(Default)]
pub(super) struct Inspector {
    loading: Option<Loading>,
    failed: Option<(String, i64)>,
    detail: Option<Detail>,
    drafts: HashMap<Target, Entity<InputState>>,
    active: Option<Editor>,
    sending: Option<Sending>,
}

impl Inspector {
    pub(super) fn detail(&self, task: &TaskSummary) -> Option<&Detail> {
        self.detail
            .as_ref()
            .filter(|d| d.task.id == task.id && d.task.updated_at >= task.updated_at)
    }

    fn loading(&self, task: &TaskSummary) -> bool {
        self.loading.as_ref().is_some_and(|q| q.task == task.id)
    }

    fn failed(&self, task: &TaskSummary) -> bool {
        self.failed
            .as_ref()
            .is_some_and(|(id, stamp)| id == &task.id && *stamp == task.updated_at)
    }
}

fn note_placeholder(t: Theme, tasks: &crate::tasks_live::State, target: &Target) -> String {
    match target {
        Target::Session(_) => t.tr("Add a note…", "补一句…").to_owned(),
        Target::Step(id, sid) => {
            let label = tasks
                .summary_by_id(id)
                .and_then(|task| task.steps.iter().find(|s| &s.id == sid))
                .map(flow::label)
                .unwrap_or(sid);
            if t.zh {
                format!("给「{label}」补充要求…")
            } else {
                format!("Add instructions for {label}…")
            }
        }
    }
}

impl Workbench {
    pub(crate) fn refresh_overview_message_placeholders(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui = &self.pages.overview.live;
        for (id, input) in &ui.reply_inputs {
            if let Some(item) = self.live_inbox.item(id) {
                let ph = reply_placeholder(self.theme, item.view_mode());
                input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
            }
        }
        for input in ui
            .dashboard
            .drafts
            .values()
            .filter_map(|draft| draft.input.as_ref())
        {
            let ph = self.theme.tr("Your answer…", "输入你的回答…");
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
        for (target, input) in &ui.dashboard.inspector.drafts {
            let ph = note_placeholder(self.theme, &self.live_tasks, target);
            input.update(cx, |state, cx| state.set_placeholder(ph, window, cx));
        }
    }

    pub(super) fn prepare_overview_inspector(
        &mut self,
        model: &Model,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ready = self.services_ready();
        let ui = &mut self.pages.overview.live.dashboard;
        let inspector = &mut ui.inspector;
        inspector.active = None;
        if ui.pick {
            return;
        }
        let Some(w) = ui.selected.as_ref().and_then(|key| model.work.get(key)) else {
            return;
        };
        let t = self.theme;
        let editor = match &w.key {
            Key::Task(id) => {
                let Some(task) = self.live_tasks.summary_by_id(id) else {
                    return;
                };
                if inspector.detail(task).is_none() {
                    if !inspector.loading(task) && !inspector.failed(task) && ready {
                        let stamp = task.updated_at;
                        let row = self.active;
                        let token = self.send_service(
                            "tasks",
                            row,
                            json!({"action":"overviewDetail","taskId":id}),
                            cx,
                        );
                        let inspector = &mut self.pages.overview.live.dashboard.inspector;
                        if let Some(token) = token {
                            inspector.loading = Some(Loading {
                                row,
                                token,
                                task: id.clone(),
                                at: stamp,
                            });
                        } else {
                            inspector.failed = Some((id.clone(), stamp));
                        }
                    }
                    return;
                }
                let Some(detail) = inspector
                    .detail(task)
                    .filter(|d| d.task.status != TaskStatus::Cancelled)
                else {
                    return;
                };
                let Some(step) = ui
                    .step
                    .as_ref()
                    .and_then(|id| detail.task.steps.iter().find(|s| &s.id == id))
                    .or_else(|| flow::default_step(&detail.task))
                else {
                    return;
                };
                let Some(action) = detail.steps.iter().find(|d| d.id == step.id) else {
                    return;
                };
                let Some(mode) = action.mode else { return };
                Editor {
                    target: Target::Step(id.clone(), step.id.clone()),
                    step_action: Some((mode, action.round_id.clone())),
                }
            }
            Key::Session(sid)
                if w.phase != Phase::Idle
                    && self.sessions.iter().any(|s| {
                        s.session_available()
                            && s.live.session_key() == Some(sid.as_str())
                            && !s.subagent_read_only()
                            && s.live.source.origin.as_deref() != Some("bot_work")
                            && s.live.live_handle().is_some()
                    }) =>
            {
                Editor {
                    target: Target::Session(sid.clone()),
                    step_action: None,
                }
            }
            _ => return,
        };
        let placeholder = note_placeholder(t, &self.live_tasks, &editor.target);
        inspector
            .drafts
            .entry(editor.target.clone())
            .or_insert_with(|| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                let target = editor.target.clone();
                cx.subscribe_in(
                    &input,
                    window,
                    move |this, state, event: &InputEvent, window, cx| {
                        if let InputEvent::PressEnter {
                            secondary: false, ..
                        } = event
                            && !state.read(cx).is_composing()
                            && this.page == Page::Overview
                            && !this.live_tasks.visible
                            && !this.pages.overview.live.dashboard.inbox
                            && !this.pages.overview.live.dashboard.review_tools
                            && let Some(editor) =
                                this.pages.overview.live.dashboard.inspector.active.clone()
                            && editor.target == target
                        {
                            this.submit_overview_note(&editor, window, cx);
                        }
                    },
                )
                .detach();
                input
            });
        inspector.active = Some(editor);
    }

    pub(super) fn overview_inspector_status(
        &self,
        task: &TaskSummary,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let info = &self.pages.overview.live.dashboard.inspector;
        if info.failed(task) {
            Some(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .text_color(t.c("danger"))
                    .child(t.tr("Couldn't load step details.", "无法加载步骤详情。"))
                    .child(
                        action_btn(
                            "ov-retry-detail",
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pages.overview.live.dashboard.inspector.failed = None;
                            cx.notify();
                        })),
                    ),
            )
        } else if info.loading(task) {
            Some(
                row()
                    .gap(px(8.))
                    .child(icon("Clock01Icon", 14., t.c("icon-default")))
                    .child(t.tr("Loading step details…", "正在加载步骤详情…")),
            )
        } else {
            None
        }
    }

    pub(super) fn overview_composer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let inspector = &self.pages.overview.live.dashboard.inspector;
        let editor = inspector.active.clone()?;
        let input = inspector.drafts.get(&editor.target)?;
        let sending = inspector
            .sending
            .as_ref()
            .is_some_and(|p| p.editor.target == editor.target);
        let retrigger = matches!(editor.step_action, Some((Mode::Retrigger, _)));
        let button = if retrigger {
            t.tr("Rerun", "重跑")
        } else {
            t.tr("Send", "发送")
        };
        let mut card = col()
            .flex_none()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(t.c("border-subtle"));
        if sending {
            return Some(
                card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Sending…", "正在发送…")),
                ),
            );
        }
        if retrigger {
            card = card.child(
                div()
                    .whitespace_normal()
                    .text_size(px(11.5))
                    .text_color(t.c("warning"))
                    .child(t.tr(
                        "Rerunning this step stops downstream work.",
                        "重跑此步骤会停止下游正在进行的工作。",
                    )),
            );
        }
        let disabled = inspector.sending.is_some() || !self.services_ready();
        Some(
            card.child(
                row()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(Input::new(input).w_full().text_size(px(12.5))),
                    )
                    .child(
                        action_btn("ov-send-note", Some("ArrowUpRight01Icon"), button, true, t)
                            .when(disabled, |e| e.opacity(0.5))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.submit_overview_note(&editor, window, cx)
                            })),
                    ),
            ),
        )
    }

    pub(super) fn inspector_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let inspector = &self.pages.overview.live.dashboard.inspector;
        let editor = inspector.active.clone()?;
        let input = inspector.drafts.get(&editor.target)?.read(cx);
        if !input.focus_handle(cx).is_focused(window) {
            return None;
        }
        if input.is_composing() {
            return Some(false);
        }
        if matches_binding(&event.keystroke, "Esc") {
            self.focus.focus(window, cx);
            return Some(true);
        }
        if matches_binding(&event.keystroke, "Enter")
            || matches_binding(&event.keystroke, "Mod+Enter")
        {
            if !event.is_held {
                self.submit_overview_note(&editor, window, cx);
            }
            return Some(true);
        }
        Some(false)
    }

    fn submit_overview_note(
        &mut self,
        editor: &Editor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inspector = &self.pages.overview.live.dashboard.inspector;
        if !self.services_ready()
            || inspector.active.as_ref() != Some(editor)
            || inspector.sending.is_some()
        {
            return;
        }
        let Some(input) = inspector.drafts.get(&editor.target) else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let sent = input.read(cx).value().to_string();
        if sent.trim().is_empty() {
            self.notice(self.theme.tr("Write a note first.", "请先输入内容。"), cx);
            return;
        }
        let (service, row, target_id, payload) = match &editor.target {
            Target::Session(sid) => {
                let Some(row) = self.session_index_by_key(sid) else {
                    return;
                };
                let s = &self.sessions[row];
                if !s.session_available()
                    || s.subagent_read_only()
                    || s.live.source.origin.as_deref() == Some("bot_work")
                {
                    return;
                }
                let Some(handle) = s.live.live_handle() else {
                    return;
                };
                (
                    "inbox",
                    row,
                    handle.to_owned(),
                    json!({"action":"sessionNote","handle":handle,"text":sent}),
                )
            }
            Target::Step(id, sid) => {
                let Some((mode, round)) = &editor.step_action else {
                    return;
                };
                if !self
                    .live_tasks
                    .summary_by_id(id)
                    .is_some_and(|task| !task.archived && inspector.detail(task).is_some())
                {
                    return;
                }
                (
                    "tasks",
                    self.active,
                    id.clone(),
                    json!({"action":"overviewStep","taskId":id,"stepId":sid,
                    "mode":mode.name(),"roundId":round,"text":sent}),
                )
            }
        };
        if let Some(token) = self.send_service(service, row, payload, cx) {
            self.pages.overview.live.dashboard.inspector.sending = Some(Sending {
                row,
                token,
                editor: editor.clone(),
                sent,
                target_id,
            });
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            self.notice(error_label("request_failed", self.theme), cx);
        }
    }

    pub(crate) fn receive_overview_inspector(
        &mut self,
        tasks: bool,
        row: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            return false;
        }
        let info = &mut self.pages.overview.live.dashboard.inspector;
        if tasks && let Some(query) = info.loading.take_if(|p| p.row == row && p.token == token) {
            if let Ok(value) = result
                && let Ok(detail) = Detail::deserialize(value)
                && detail.task.id == query.task
                && !detail.task.archived
                && detail.task.updated_at >= query.at
            {
                info.detail = Some(detail);
                info.failed = None;
            } else {
                info.failed = Some((query.task, query.at));
            }
            cx.notify();
            return true;
        }
        let Some(sent) = info.sending.take_if(|p| {
            p.row == row && p.token == token && tasks == p.editor.step_action.is_some()
        }) else {
            return false;
        };
        let valid = result
            .as_ref()
            .is_ok_and(|value| match &sent.editor.target {
                Target::Session(_) => {
                    value["action"] == "sessionNote"
                        && value["id"].as_str() == Some(sent.target_id.as_str())
                }
                Target::Step(id, sid) => {
                    value["action"] == "overviewStep"
                        && value["taskId"].as_str() == Some(id.as_str())
                        && value["stepId"].as_str() == Some(sid.as_str())
                        && value["mode"].as_str()
                            == sent
                                .editor
                                .step_action
                                .as_ref()
                                .map(|(mode, _)| mode.name())
                }
            });
        let t = self.theme;
        if tasks
            && info
                .detail
                .as_ref()
                .is_some_and(|d| d.task.id == sent.target_id)
        {
            info.detail = None;
        }
        let message = if valid {
            if info
                .drafts
                .get(&sent.editor.target)
                .is_some_and(|input| input.read(cx).value().as_ref() == sent.sent.as_str())
            {
                info.drafts.remove(&sent.editor.target);
            }
            if matches!(sent.editor.step_action, Some((Mode::Retrigger, _))) {
                t.tr("Step restarted.", "步骤已重新开始。")
            } else if result.as_ref().is_ok_and(|v| v["queued"] == true) {
                t.tr("Reply queued in the session.", "回复已放入会话队列。")
            } else {
                t.tr("Message sent.", "已发送。")
            }
        } else {
            error_label(
                result
                    .as_ref()
                    .err()
                    .map(String::as_str)
                    .unwrap_or("invalid_response"),
                t,
            )
        };
        self.notice(message, cx);
        cx.notify();
        true
    }
}
