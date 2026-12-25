mod custom;
mod picker;
mod pool;

use gpui::{AnyElement, Context, Div, Entity, Window, div, prelude::*, px};
use gpui_component::input::{Input, InputEvent, InputState};

use super::{Agent, Change, Choices, FirstRead, ModelError, StepAgent};
use crate::{
    Workbench,
    settings::controls::{
        card, first_group_head, ghost_btn, group_head, inline_select_menu, page_header,
        secondary_btn, select_trigger, select_trigger_lead, setting_block_row, setting_row,
        switch_btn,
    },
    ui::{Theme, col, row},
};

impl Workbench {
    fn workflow_read_status(
        &self,
        agent: &Agent,
        slot: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        match self.live_settings.workflow_choices.reads.get(&agent.id)? {
            FirstRead::Reading => {
                Some(message(t, t.setting("general.lightModel.reading").into(), false).p(px(6.)))
            }
            FirstRead::Done => None,
            FirstRead::Failed => {
                let id = agent.id.clone();
                Some(
                    row()
                        .p(px(6.))
                        .gap(px(6.))
                        .flex_wrap()
                        .child(message(
                            t,
                            t.setting("agents.workflow.auto.readFailed").into(),
                            true,
                        ))
                        .child(ghost_btn(
                            t,
                            slot,
                            t.tr("Retry", "重试"),
                            cx,
                            move |app, _, cx| {
                                app.live_settings.workflow_choices.reads.remove(&id);
                                app.prepare_workflow_models(cx);
                                cx.notify();
                            },
                        )),
                )
            }
        }
    }

    fn workflow_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let editor = &mut self.settings.workflow_editor;
        if editor.locale == Some(t.zh) {
            return;
        }
        editor.locale = Some(t.zh);
        for (slot, text, pin) in [
            (
                &mut editor.model,
                t.setting("agents.workflow.customModels.placeholder"),
                false,
            ),
            (
                &mut editor.pin_model,
                t.setting("agents.workflow.defaultStepAgent.customModelPlaceholder"),
                true,
            ),
            (
                &mut editor.effort,
                t.setting("agents.workflow.defaultStepAgent.effortPlaceholder"),
                true,
            ),
        ] {
            if let Some(field) = slot {
                field.update(cx, |state, cx| state.set_placeholder(text, window, cx));
                continue;
            }
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(text));
            editor.subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if input.read(cx).is_composing() {
                        return;
                    }
                    match event {
                        InputEvent::Change | InputEvent::Focus => {
                            let editor = &mut this.settings.workflow_editor;
                            if pin {
                                editor.pin_error = None;
                            } else {
                                editor.suggesting = true;
                                editor.highlighted = None;
                                editor.error = None;
                                editor
                                    .suggestion_scroll
                                    .set_offset(gpui::point(px(0.), px(0.)));
                            }
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } => {
                            if !pin
                                && this.settings.workflow_editor.suggesting
                                && this.settings.workflow_editor.highlighted.is_some()
                            {
                                this.choose_workflow_suggestion(window, cx);
                            } else {
                                this.save_workflow_model(pin, window, cx);
                            }
                        }
                        _ => {}
                    }
                },
            ));
            *slot = Some(input);
        }
    }

    fn save_workflow_model(&mut self, pin: bool, window: &mut Window, cx: &mut Context<Self>) {
        let editor = &mut self.settings.workflow_editor;
        let (input, agent) = if pin {
            (&editor.pin_model, &editor.pin_agent)
        } else {
            (&editor.model, &editor.selected)
        };
        let (Some(input), Some(effort), Some(agent)) = (input, &editor.effort, agent) else {
            return;
        };
        if input.read(cx).is_composing() || effort.read(cx).is_composing() {
            return;
        }
        if self.live.is_some()
            && !self
                .live_settings
                .workflow_choices
                .models
                .as_ref()
                .is_some_and(|list| list.iter().any(|a| &a.id == agent && a.custom_allowed))
        {
            return;
        }
        let value = input.read(cx).value();
        if value.trim().is_empty() {
            return;
        }
        let result = self
            .settings
            .workflow
            .save(agent, &value, pin, &effort.read(cx).value());
        if pin {
            editor.pin_error = result.err();
        } else {
            editor.error = result.err();
        }
        if result.is_ok() {
            input.update(cx, |field, cx| field.clean(window, cx));
            if pin {
                effort.update(cx, |field, cx| field.clean(window, cx));
                self.settings.open_menu = None;
                self.settings.select_anchor.restore_focus(window, cx);
                editor.pin_agent = None;
            }
            editor.suggesting = false;
            self.sync_live_settings(cx);
        }
        cx.notify();
    }

    fn render_workflow_defaults(
        &self,
        agents: &[Agent],
        choices: Option<&Choices>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let s = &self.settings;
        let state = s.row_state();
        let policy = &s.workflow;
        let first = setting_row(
            t,
            "workflows-skills",
            state,
            true,
            t.setting("agents.workflow.enabled.name"),
            Some(t.setting("agents.workflow.enabled.description")),
            switch_btn(
                t,
                "sw-wf-enabled",
                policy.enabled,
                false,
                cx,
                |this, _, cx| {
                    this.settings.workflow.enabled = !this.settings.workflow.enabled;
                    if !this.settings.workflow.enabled {
                        this.composer.disable_workflows();
                    }
                    this.sync_live_settings(cx);
                    cx.notify();
                },
            ),
        );
        if !policy.enabled {
            return card(t, false).child(first);
        }
        let suggest = if let Some(settings) = choices {
            let enabled = settings.suggest;
            switch_btn(
                t,
                "sw-wf-suggest",
                enabled,
                self.live_settings.workflow_choices.pending.is_some(),
                cx,
                move |this, _, cx| {
                    this.request_workflow_choices(Some(Change::Suggest(!enabled)), cx);
                },
            )
            .into_any_element()
        } else {
            div()
                .w(px(32.))
                .h(px(20.))
                .rounded(px(6.))
                .bg(t.c("shell-chip"))
                .into_any_element()
        };
        let mut group = card(t, false)
            .child(first)
            .child(setting_row(
                t,
                "workflows-suggest",
                state,
                false,
                t.setting("agents.workflow.suggest.name"),
                Some(t.setting("agents.workflow.suggest.description")),
                suggest,
            ))
            .child(setting_row(
                t,
                "workflows-steps",
                state,
                false,
                t.setting("agents.workflow.steps.name"),
                Some(t.setting("agents.workflow.steps.description")),
                select_trigger(
                    t,
                    "wf-steps",
                    s.open_menu,
                    None,
                    &policy.max_working_steps.to_string(),
                    cx,
                ),
            ));
        if s.open_menu == Some("wf-steps") {
            let labels: Vec<_> = (1..=12).map(|n| n.to_string()).collect();
            let options: Vec<_> = labels
                .iter()
                .enumerate()
                .map(|(i, v)| (i as u8 + 1, v.as_str(), None))
                .collect();
            group = group.child(inline_select_menu(
                t,
                "wf-steps-opt",
                policy.max_working_steps,
                &options,
                cx,
                |this, value, _, cx| {
                    this.settings.workflow.max_working_steps = value;
                    this.sync_live_settings(cx);
                },
            ));
        }
        let selected = match &policy.default_step_agent {
            StepAgent::Session => t
                .setting("agents.workflow.defaultStepAgent.session")
                .to_owned(),
            StepAgent::Auto => t
                .setting("agents.workflow.defaultStepAgent.auto")
                .to_owned(),
            StepAgent::Pinned {
                agent_id,
                model,
                effort,
            } => {
                let agent = agents.iter().find(|a| a.id == *agent_id);
                let display = agent.map_or(agent_id.as_str(), |a| &a.name);
                let label = agent
                    .and_then(|a| a.models.iter().find(|m| m.id == *model))
                    .map_or(model.as_str(), |m| &m.name);
                let effort = effort.as_ref().map_or(String::new(), |e| format!(" · {e}"));
                format!("{display} · {label}{effort}")
            }
        };
        let lead = match &policy.default_step_agent {
            StepAgent::Pinned { agent_id, .. } => Some(picker::mark(t, agent_id)),
            _ => None,
        };
        group = group.child(setting_row(
            t,
            "workflows-default-agent",
            state,
            false,
            t.setting("agents.workflow.defaultStepAgent.name"),
            Some(t.setting("agents.workflow.defaultStepAgent.description")),
            select_trigger_lead(t, "wf-default", s.open_menu, lead, &selected, cx),
        ));
        if s.open_menu == Some("wf-default") {
            group = group.child(self.workflow_picker(agents, cx));
        }
        if let StepAgent::Pinned { agent_id, .. } = &policy.default_step_agent
            && !agents.iter().any(|a| &a.id == agent_id)
            && (self.live.is_none() || self.live_settings.workflow_choices.models.is_some())
        {
            group = group.child(message(
                t,
                t.setting("agents.workflow.defaultStepAgent.unavailableAgent")
                    .replace("{{agent}}", agent_id),
                true,
            ));
        }
        group.child(setting_block_row(
            t,
            ("workflows-custom-models", state, false),
            (
                t.setting("agents.workflow.customModels.name"),
                Some(t.setting("agents.workflow.customModels.description")),
            ),
            None,
            self.custom_models(agents, cx),
        ))
    }
}

fn model_error(t: Theme, error: ModelError) -> String {
    match error {
        ModelError::Invalid => t.setting("agents.workflow.customModels.invalidId").into(),
        ModelError::Duplicate => t
            .setting("agents.workflow.customModels.alreadyAdded")
            .into(),
        ModelError::Full => t
            .setting("agents.workflow.customModels.limitReached")
            .replace("{{max}}", "100"),
        ModelError::Long => t
            .setting("agents.workflow.customModels.tooLong")
            .replace("{{max}}", "200"),
        ModelError::Effort => t
            .tr(
                "Use up to 64 characters for effort.",
                "思考深度最多 64 个字符。",
            )
            .into(),
    }
}

fn message(t: Theme, text: String, error: bool) -> Div {
    div()
        .text_size(px(t.ui - 1.))
        .line_height(px(18.))
        .text_color(if error {
            t.c("danger")
        } else {
            t.c("shell-muted")
        })
        .child(text)
}

fn input(t: Theme, field: &Entity<InputState>) -> Div {
    row()
        .min_w(px(120.))
        .flex_1()
        .h(px(32.))
        .px(px(9.))
        .rounded(px(8.))
        .bg(t.c("shell-card"))
        .border(px(0.5))
        .border_color(t.c("shell-line-strong"))
        .child(
            Input::new(field)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        )
}

pub(in crate::settings) fn render(
    this: &mut Workbench,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let enabled = this.settings.workflow.enabled;
    let mut page = col()
        .child(page_header(
            t,
            t.setting("sections.workflows"),
            t.setting("pages.workflows"),
        ))
        .child(first_group_head(
            t,
            t.setting("agents.workflow.group"),
            None,
            None,
            None,
        ));
    if enabled {
        this.workflow_inputs(window, cx);
        let agents = this.workflow_agents(cx);
        let editor = &mut this.settings.workflow_editor;
        if this.settings.open_menu != Some("wf-default") {
            editor.pin_agent = None;
            editor.pin_error = None;
        }
        if !agents
            .iter()
            .any(|a| Some(&a.id) == editor.selected.as_ref())
        {
            editor.selected = agents.first().map(|a| a.id.clone());
        }
        custom::refresh_suggestions(editor, &this.settings.workflow, &agents, cx);
        this.prepare_workflow_models(cx);
        let choices = if this.live.is_some() {
            this.live_settings.workflow_choices.saved.as_ref()
        } else {
            this.settings.workflow_editor.preview.as_ref()
        };
        let reset: Option<AnyElement> = choices.filter(|c| c.changed()).map(|_| {
            ghost_btn(
                t,
                "wf-reset",
                t.setting("agents.workflow.auto.reset"),
                cx,
                |this, _, cx| {
                    this.request_workflow_choices(Some(Change::Reset), cx);
                },
            )
            .into_any_element()
        });
        page = page
            .child(this.render_workflow_defaults(&agents, choices, cx))
            .child(group_head(
                t,
                t.setting("agents.workflow.auto.group"),
                None,
                reset,
                None,
            ))
            .child(pool::render(this, &agents, choices, cx))
            .child(message(t, t.setting("agents.workflow.auto.note").into(), false).mt(px(8.)))
            .child(message(t, t.setting("agents.workflow.auto.apiKeys").into(), false).mt(px(4.)));
    } else {
        page = page.child(this.render_workflow_defaults(&[], None, cx));
    }
    page.child(super::super::bots::render_bots_group(this, window, cx))
}
