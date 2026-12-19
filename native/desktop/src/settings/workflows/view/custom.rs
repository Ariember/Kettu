use std::rc::Rc;

use gpui::{
    Anchor, Context, Div, Focusable, KeyDownEvent, Role, Window, anchored, deferred, div, point,
    prelude::*, px,
};

use super::{
    Agent, Workbench, inline_select_menu, input, message, model_error, picker, secondary_btn,
    select_trigger,
};
use crate::{
    settings::{
        controls::select_button,
        select,
        workflows::{Editor, Policy, Tier, custom_id},
    },
    ui::{col, icon, row},
};

pub(super) fn refresh_suggestions(
    editor: &mut Editor,
    policy: &Policy,
    agents: &[Agent],
    cx: &Context<Workbench>,
) {
    editor.suggestions.clear();
    let Some(agent) = agents
        .iter()
        .find(|a| Some(&a.id) == editor.selected.as_ref() && a.custom_allowed)
    else {
        editor.suggesting = false;
        return;
    };
    if !editor.suggesting {
        return;
    }
    let Some(model) = &editor.model else {
        return;
    };
    let typed = model.read(cx).value();
    let raw = typed.trim();
    let query = raw.to_lowercase();
    for model in &agent.models {
        if !custom_id(&model.id)
            || policy
                .models(&agent.id)
                .iter()
                .any(|m| m.trim() == model.id)
        {
            continue;
        }
        let haystack = format!("{} {}", model.id, model.name).to_lowercase();
        if query.split_whitespace().all(|v| haystack.contains(v))
            && !editor.suggestions.iter().any(|(id, _)| id == &model.id)
        {
            editor.suggestions.push((model.id.clone(), false));
        }
    }
    if policy.validate(&agent.id, raw, false, "").is_ok()
        && !editor.suggestions.iter().any(|(id, _)| id == raw)
    {
        editor.suggestions.push((raw.into(), true));
    }
    editor.highlighted = editor.highlighted.filter(|i| *i < editor.suggestions.len());
}

impl Workbench {
    pub(super) fn choose_workflow_suggestion(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = &mut self.settings.workflow_editor;
        let Some((id, custom)) = editor
            .highlighted
            .and_then(|i| editor.suggestions.get(i))
            .cloned()
        else {
            return;
        };
        if custom {
            self.save_workflow_model(false, window, cx);
            return;
        }
        if let Some(field) = &editor.model {
            field.update(cx, |state, cx| state.set_value(id, window, cx));
        }
        editor.suggesting = false;
        editor.highlighted = None;
        editor.error = None;
        cx.notify();
    }

    fn workflow_suggestions(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let editor = &self.settings.workflow_editor;
        let mut list = col()
            .id("wf-model-suggestions")
            .role(Role::ListBox)
            .occlude()
            .track_scroll(&editor.suggestion_scroll)
            .overflow_y_scroll()
            .max_h(px(216.))
            .w(px(if self.settings.narrow_page {
                236.
            } else {
                312.
            }))
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(t.c("popover"))
            .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")))
            .on_any_mouse_down(|_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.settings.workflow_editor.suggesting = false;
                this.settings.workflow_editor.highlighted = None;
                cx.notify();
            }));
        if let Some(status) = self.workflow_read_status(agent, "wf-read-custom", cx) {
            list = list.child(status);
        } else if editor.suggestions.is_empty() {
            let text = if self.live_settings.workflow_choices.models_pending.is_some() {
                t.setting("general.lightModel.reading")
            } else if !agent.models.is_empty()
                && !self.settings.workflow.models(&agent.id).is_empty()
                && editor
                    .model
                    .as_ref()
                    .is_none_or(|m| m.read(cx).value().trim().is_empty())
            {
                t.setting("agents.workflow.customModels.allSaved")
            } else {
                t.setting("agents.workflow.customModels.noModels")
            };
            list = list.child(message(t, text.into(), false).p(px(8.)));
        }
        for (i, (id, custom)) in editor.suggestions.iter().enumerate() {
            let name = if *custom {
                t.setting("agents.workflow.customModels.useCustom")
                    .replace("{{id}}", id)
            } else {
                agent
                    .models
                    .iter()
                    .find(|m| m.id == *id)
                    .map_or_else(|| id.clone(), |m| m.name.clone())
            };
            let active = editor.highlighted == Some(i);
            list = list.child(
                row()
                    .id(("wf-suggestion", i))
                    .role(Role::ListBoxOption)
                    .aria_selected(active)
                    .aria_label(name.clone())
                    .min_h(px(30.))
                    .flex_shrink_0()
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-ink"))
                    .cursor_pointer()
                    .when(active, |el| el.bg(t.c("shell-hover")))
                    .hover(|el| el.bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.settings.workflow_editor.highlighted = Some(i);
                        this.choose_workflow_suggestion(window, cx)
                    }))
                    .when(*custom, |el| {
                        el.child(icon("Add01Icon", 14., t.c("shell-muted")))
                    })
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .when(!*custom && &name != id, |el| {
                        el.child(
                            div()
                                .max_w(px(126.))
                                .truncate()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(id.clone()),
                        )
                    }),
            );
        }
        div().absolute().bottom_0().left_0().child(
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .offset(point(px(0.), px(5.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(list),
            )
            .with_priority(120),
        )
    }

    fn workflow_model_field(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let editor = &self.settings.workflow_editor;
        let model = editor.model.as_ref().unwrap();
        row()
            .relative()
            .flex_1()
            .min_w_0()
            .child(input(t, model).min_w_0().pr(px(27.)))
            .child(
                row()
                    .id("wf-model-toggle")
                    .role(Role::Button)
                    .aria_label(t.setting("agents.workflow.customModels.name"))
                    .absolute()
                    .right(px(4.))
                    .size(px(24.))
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        let editor = &mut this.settings.workflow_editor;
                        if let Some(input) = &editor.model {
                            input.read(cx).focus_handle(cx).focus(window, cx);
                        }
                        editor.suggesting = true;
                        cx.notify();
                    }))
                    .child(icon("ArrowDown01Icon", 14., t.c("shell-faint"))),
            )
            .when(editor.suggesting, |el| {
                el.child(self.workflow_suggestions(agent, cx))
            })
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let editor = &mut this.settings.workflow_editor;
                if editor
                    .model
                    .as_ref()
                    .is_some_and(|m| m.read(cx).is_composing())
                {
                    return;
                }
                let count = editor.suggestions.len();
                match e.keystroke.key.as_str() {
                    "down" | "up" => {
                        editor.suggesting = true;
                        if count > 0 {
                            let next = if e.keystroke.key == "down" {
                                editor.highlighted.map_or(0, |i| (i + 1) % count)
                            } else {
                                editor
                                    .highlighted
                                    .map_or(count - 1, |i| (i + count - 1) % count)
                            };
                            editor.highlighted = Some(next);
                            editor.suggestion_scroll.scroll_to_item(next);
                        }
                    }
                    "escape" if editor.suggesting => {
                        editor.suggesting = false;
                        editor.highlighted = None;
                    }
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }))
    }

    pub(super) fn custom_models(&self, agents: &[Agent], cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let s = &self.settings;
        let editor = &s.workflow_editor;
        let current = agents
            .iter()
            .position(|a| Some(&a.id) == editor.selected.as_ref());
        let width = if s.narrow_page { 0. } else { 168. };
        let mut fields = row().gap(px(8.)).flex_wrap();
        let agent = current.map(|index| &agents[index]);
        let name = agent.map_or_else(
            || t.setting("agents.workflow.defaultStepAgent.noStepAgents"),
            |a| &a.name,
        );
        if agent.is_some() {
            fields = fields.child(
                select_trigger(t, "wf-agent", s.open_menu, None, name, cx)
                    .w(px(width))
                    .when(s.narrow_page, |el| el.w_full()),
            );
        } else {
            fields = fields.child(
                row()
                    .w(px(width))
                    .when(s.narrow_page, |el| el.w_full())
                    .h(px(32.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .px(px(10.))
                    .opacity(0.6)
                    .child(message(t, name.into(), false)),
            );
        }
        let typed = editor.model.as_ref().unwrap().read(cx).value();
        let error = agent
            .filter(|a| a.custom_allowed && !typed.trim().is_empty())
            .and_then(|a| s.workflow.validate(&a.id, &typed, false, "").err())
            .or(editor.error);
        let addable =
            agent.is_some_and(|a| a.custom_allowed) && !typed.trim().is_empty() && error.is_none();
        let mut controls = row().gap(px(8.)).min_w_0().flex_1();
        if let Some(agent) = agent.filter(|a| a.custom_allowed) {
            controls = controls.child(self.workflow_model_field(agent, cx));
        } else {
            let placeholder = if agent.is_some() {
                t.tr("Official source disabled", "官方来源已停用")
            } else {
                t.setting("agents.workflow.customModels.placeholder")
            };
            controls = controls.child(
                row()
                    .min_w_0()
                    .flex_1()
                    .h(px(32.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .px(px(10.))
                    .opacity(0.5)
                    .child(message(t, placeholder.into(), false).truncate()),
            );
        }
        let label = t.setting("agents.workflow.customModels.add");
        controls = if addable {
            controls.child(
                secondary_btn(t, "wf-add", label, None, cx, |this, window, cx| {
                    this.save_workflow_model(false, window, cx)
                })
                .h(px(32.)),
            )
        } else {
            controls.child(
                row()
                    .h(px(32.))
                    .px(px(11.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .opacity(0.5)
                    .text_size(px(t.ui))
                    .text_color(t.c("shell-muted"))
                    .child(label),
            )
        };
        let mut body = col()
            .gap(px(8.))
            .child(fields.child(controls.when(s.narrow_page, |el| el.flex_none().w_full())));
        if s.open_menu == Some("wf-agent")
            && let Some(index) = current
        {
            let options: Vec<_> = agents
                .iter()
                .enumerate()
                .map(|(i, a)| (i, a.name.as_str(), None))
                .collect();
            let ids: Rc<Vec<_>> = Rc::new(agents.iter().map(|a| a.id.clone()).collect());
            body = body.child(inline_select_menu(
                t,
                "wf-agent-opt",
                index,
                &options,
                cx,
                move |this, i, _, cx| {
                    let editor = &mut this.settings.workflow_editor;
                    editor.selected = Some(ids[i].clone());
                    editor.suggesting = false;
                    editor.highlighted = None;
                    editor.error = None;
                    cx.notify();
                },
            ));
        }
        if let Some(error) = error {
            body = body.child(message(t, model_error(t, error), true));
        }
        if s.workflow.custom_models.values().all(Vec::is_empty) {
            return body.child(message(
                t,
                t.setting("agents.workflow.customModels.empty").into(),
                false,
            ));
        }
        let mut list = col()
            .gap(px(4.))
            .py(px(6.))
            .pl(px(10.))
            .pr(px(8.))
            .rounded(px(8.))
            .bg(t.c("shell-frame"));
        let tiers = [
            (
                None,
                t.setting("agents.workflow.customModels.tier.unset"),
                None,
            ),
            (
                Some(Tier::Fast),
                t.setting("agents.workflow.customModels.tier.fast"),
                None,
            ),
            (
                Some(Tier::Balanced),
                t.setting("agents.workflow.customModels.tier.balanced"),
                None,
            ),
            (
                Some(Tier::Strong),
                t.setting("agents.workflow.customModels.tier.strong"),
                None,
            ),
        ];
        for (i, (agent, name)) in s
            .workflow
            .custom_models
            .iter()
            .flat_map(|(id, v)| v.iter().map(move |name| (id, name)))
            .enumerate()
        {
            let title = agents
                .iter()
                .find(|a| a.id == *agent)
                .map_or(agent.as_str(), |a| &a.name);
            let meta = row()
                .min_w_0()
                .flex_1()
                .gap(px(8.))
                .child(picker::mark(t, agent))
                .child(message(t, title.into(), false).truncate())
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(t.ui))
                        .text_color(t.c("shell-strong"))
                        .child(name.clone()),
                );
            let current = s
                .workflow
                .custom_model_tiers
                .get(&format!("{agent}:{name}"))
                .copied();
            let open = s.open_menu == Some("wf-tier") && s.select_anchor.item == i;
            let aria = t
                .setting("agents.workflow.customModels.tierLabel")
                .replace("{{model}}", name);
            let label = tiers
                .iter()
                .find(|(tier, _, _)| *tier == current)
                .unwrap()
                .1;
            let picker = select::trigger_keyed(
                select_button(t, ("wf-tier", i), &aria, open)
                    .w(px(140.))
                    .h(px(28.))
                    .px(px(8.))
                    .text_size(px(t.ui - 0.5))
                    .text_color(t.c(if current.is_some() {
                        "shell-ink"
                    } else {
                        "shell-muted"
                    }))
                    .child(label)
                    .child(icon("ArrowDown01Icon", 14., t.c("shell-faint"))),
                "wf-tier",
                i,
                open,
                cx,
            );
            let id = agent.clone();
            let model_id = name.clone();
            let remove = row()
                .id(("wf-remove", i))
                .role(Role::Button)
                .aria_label(t.setting("agents.workflow.customModels.remove"))
                .focusable()
                .tab_stop(true)
                .size(px(28.))
                .justify_center()
                .cursor_pointer()
                .rounded(px(6.))
                .hover(|el| el.bg(t.c("shell-hover")))
                .focus_visible(|el| el.bg(t.c("shell-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.open_menu = None;
                    this.settings.workflow.remove(&id, &model_id);
                    this.sync_live_settings(cx);
                    cx.notify();
                }))
                .child(icon("Delete02Icon", 14., t.c("danger")));
            let mut actions = row().gap(px(6.)).justify_end().child(picker).child(remove);
            if open {
                let id = agent.clone();
                let model_id = name.clone();
                actions = actions.child(inline_select_menu(
                    t,
                    "wf-tier-opt",
                    current,
                    &tiers,
                    cx,
                    move |this, tier, _, cx| {
                        this.settings.workflow.set_tier(&id, &model_id, tier);
                        this.sync_live_settings(cx);
                        cx.notify();
                    },
                ));
            }
            let layout = if s.narrow_page {
                col().py(px(4.))
            } else {
                row()
            };
            list = list.child(
                layout
                    .gap(px(10.))
                    .min_h(px(34.))
                    .child(meta)
                    .child(actions),
            );
        }
        body.child(list)
    }
}
