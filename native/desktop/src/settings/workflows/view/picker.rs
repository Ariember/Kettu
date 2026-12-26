use gpui::{AnyElement, Context, Div, KeyDownEvent, Role, Stateful, Window, div, prelude::*, px};

use super::{Agent, StepAgent, input, message, model_error, secondary_btn};
use crate::{
    Workbench,
    settings::select,
    ui::{Theme, col, icon, row},
};

pub(super) fn mark(t: Theme, id: &str) -> AnyElement {
    crate::settings::agents_page::agent_mark(id, 15., t)
}

fn option(t: Theme, id: (&'static str, usize), label: &str, active: bool) -> Stateful<Div> {
    let row = row();
    #[cfg(feature = "visual-tests")]
    let row = crate::ui::test_target(row, &format!("{}-{}", id.0, id.1));
    row.id(id)
        .role(Role::MenuItem)
        .aria_label(label.to_owned())
        .aria_selected(active)
        .min_h(px(30.))
        .flex_shrink_0()
        .px(px(8.))
        .py(px(5.))
        .gap(px(8.))
        .rounded(px(6.))
        .text_size(px(t.ui))
        .text_color(t.c("shell-ink"))
        .cursor_pointer()
        .hover(|s| s.bg(t.c("shell-hover")))
        .focus_visible(|s| s.bg(t.c("shell-hover")))
}

fn tick(t: Theme, active: bool) -> Div {
    div().w(px(14.)).flex_shrink_0().when(active, |el| {
        el.child(icon("Tick02Icon", 14., t.c("control-on")))
    })
}

impl Workbench {
    fn set_step_agent(&mut self, value: StepAgent, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.workflow.default_step_agent != value {
            self.settings.workflow.default_step_agent = value;
            self.sync_live_settings(cx);
        }
        self.settings.open_menu = None;
        self.settings.select_anchor.restore_focus(window, cx);
        cx.notify();
    }

    fn show_workflow_agent(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        let editor = &mut self.settings.workflow_editor;
        if editor.pin_agent.as_deref() != id {
            editor.pin_agent = id.map(str::to_owned);
            editor.pin_error = None;
            cx.notify();
        }
    }

    pub(super) fn workflow_picker(&self, agents: &[Agent], cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let editor = &self.settings.workflow_editor;
        let current = &self.settings.workflow.default_step_agent;
        let mut items = Vec::new();
        let mut selected = 0;
        for (i, (value, name, hint)) in [
            (
                StepAgent::Session,
                t.setting("agents.workflow.defaultStepAgent.session"),
                t.setting("agents.workflow.defaultStepAgent.sessionHint"),
            ),
            (
                StepAgent::Auto,
                t.setting("agents.workflow.defaultStepAgent.auto"),
                t.setting("agents.workflow.defaultStepAgent.autoHint"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let active = current == &value;
            if active {
                selected = i;
            }
            items.push(
                option(t, ("wf-mode", i), name, active)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_step_agent(value.clone(), window, cx)
                    }))
                    .on_hover(cx.listener(|this, hovered, _, cx| {
                        if *hovered {
                            this.show_workflow_agent(None, cx)
                        }
                    }))
                    .child(tick(t, active))
                    .child(col().min_w_0().flex_1().child(name).child(message(
                        t,
                        hint.into(),
                        false,
                    ))),
            );
        }
        for (i, agent) in agents.iter().enumerate() {
            let active = matches!(current,StepAgent::Pinned{agent_id,..} if agent_id==&agent.id);
            if active {
                selected = items.len();
            }
            let id = agent.id.clone();
            let hover = id.clone();
            let key = id.clone();
            let open = editor.pin_agent.as_ref() == Some(&id);
            items.push(
                option(t, ("wf-mode", i + 2), &agent.name, active)
                    .aria_expanded(open)
                    .when(open, |el| el.bg(t.c("shell-hover")))
                    .on_hover(cx.listener(move |this, hovered, _, cx| {
                        if *hovered && !this.settings.narrow_page {
                            this.show_workflow_agent(Some(&hover), cx)
                        }
                    }))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.show_workflow_agent(Some(&id), cx)),
                    )
                    .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                        if e.keystroke.key == "right" {
                            this.show_workflow_agent(Some(&key), cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    }))
                    .child(mark(t, &agent.id))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(agent.name.clone()),
                    )
                    .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
            );
        }
        let mut enabled = vec![true; items.len()];
        if agents.is_empty() {
            enabled.push(false);
            let label = if self.live_settings.workflow_choices.models_pending.is_some() {
                t.setting("general.lightModel.reading")
            } else {
                t.setting("agents.workflow.defaultStepAgent.noStepAgents")
            };
            items.push(
                option(t, ("wf-mode", 2), label, false)
                    .opacity(0.6)
                    .cursor_default()
                    .child(label),
            );
        }
        let sub = agents
            .iter()
            .find(|a| Some(&a.id) == editor.pin_agent.as_ref())
            .map(|agent| self.pin_panel(agent, cx));
        select::menu_with_panel(t, "wf-default-opt", items, selected, enabled, sub, cx)
    }

    fn pin_panel(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let editor = &self.settings.workflow_editor;
        let mut body = col()
            .id("wf-models")
            .role(Role::Menu)
            .occlude()
            .overflow_y_scroll()
            .max_h(px(340.))
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(t.c("popover"))
            .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")));
        if self.settings.narrow_page {
            body = body.child(
                option(t, ("wf-up", 0), &agent.name, false)
                    .focusable()
                    .tab_stop(true)
                    .on_click(cx.listener(|this, _, _, cx| this.show_workflow_agent(None, cx)))
                    .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
                    .child(agent.name.clone()),
            );
        }
        let saved = self.settings.workflow.models(&agent.id);
        for custom in [true, false] {
            let matches = agent
                .models
                .iter()
                .enumerate()
                .filter(|(_, m)| saved.contains(&m.id) == custom);
            if custom && matches.clone().next().is_some() {
                body = body.child(
                    message(
                        t,
                        t.setting("agents.workflow.defaultStepAgent.customGroup")
                            .into(),
                        false,
                    )
                    .px(px(8.)),
                );
            }
            for (i, model) in matches {
                let active = matches!(&self.settings.workflow.default_step_agent,StepAgent::Pinned{agent_id,model:m,..} if agent_id==&agent.id && m==&model.id);
                let value = StepAgent::Pinned {
                    agent_id: agent.id.clone(),
                    model: model.id.clone(),
                    effort: None,
                };
                body = body.child(
                    option(t, ("wf-model", i), &model.name, active)
                        .focusable()
                        .tab_stop(true)
                        .child(tick(t, active))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(model.name.clone()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_step_agent(value.clone(), window, cx)
                        })),
                );
            }
        }
        if let Some(status) = self.workflow_read_status(agent, "wf-read-pin", cx) {
            body = body.child(status);
        } else if agent.models.is_empty() {
            body = body.child(
                message(t, t.setting("general.lightModel.noModels").into(), false).p(px(8.)),
            );
        }
        if agent.custom_allowed
            && let (Some(model), Some(effort)) = (&editor.pin_model, &editor.effort)
        {
            let value = model.read(cx).value();
            let suggested = agent
                .models
                .iter()
                .find(|m| m.id == value.trim())
                .map(|m| &m.efforts);
            body = body.child(
                col()
                    .flex_shrink_0()
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .mt(px(3.))
                    .gap(px(6.))
                    .p(px(8.))
                    .child(row().child(input(t, model)))
                    .child(
                        row().gap(px(6.)).child(input(t, effort)).child(
                            secondary_btn(
                                t,
                                "wf-pin",
                                t.setting("agents.workflow.defaultStepAgent.applyCustom"),
                                None,
                                cx,
                                |this, window, cx| this.save_workflow_model(true, window, cx),
                            )
                            .when(value.trim().is_empty(), |el| {
                                el.opacity(0.5).cursor_default()
                            }),
                        ),
                    )
                    .when_some(suggested.filter(|v| !v.is_empty()), |el, levels| {
                        let mut list = row().gap(px(4.)).flex_wrap();
                        for (i, name) in levels.iter().enumerate() {
                            let value = name.clone();
                            list = list.child(super::ghost_btn(
                                t,
                                ("wf-effort", i),
                                name,
                                cx,
                                move |this, window, cx| {
                                    if let Some(field) = &this.settings.workflow_editor.effort {
                                        field.update(cx, |s, cx| {
                                            s.set_value(value.clone(), window, cx)
                                        });
                                    }
                                },
                            ));
                        }
                        el.child(list)
                    })
                    .when_some(editor.pin_error, |el, e| {
                        el.child(message(t, model_error(t, e), true))
                    }),
            );
        }
        div().child(body)
    }
}
