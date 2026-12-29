//! Native menu anchors, groups and pinning for lightweight tasks and thought translation.
use std::borrow::Cow;

use super::{
    AgentViewItem, LightModelPref, ThinkingModelPref, agent_mark, preview_models_for,
    select_trigger_lead,
};
use crate::{
    Workbench,
    settings::select,
    settings_live::{LightAgentModels, LightModelChoice, LiveSettingsChoice},
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, KeyDownEvent, Role, Stateful, Window, div, prelude::*, px};

#[derive(Copy, Clone, PartialEq)]
pub(in crate::settings) enum Target {
    Light,
    Thinking,
}

impl Target {
    fn trigger(self) -> &'static str {
        match self {
            Self::Light => "menu-light-model",
            Self::Thinking => "menu-thinking-model",
        }
    }

    fn pinned(self, this: &Workbench) -> Option<(&str, &str)> {
        match self {
            Self::Light => match &this.settings.light_model {
                LightModelPref::Pinned { agent_id, model } => Some((agent_id, model)),
                _ => None,
            },
            Self::Thinking => match &this.settings.thinking_translation_model {
                ThinkingModelPref::Pinned { agent_id, model } => Some((agent_id, model)),
                _ => None,
            },
        }
    }

    fn modes(self, t: Theme) -> Vec<(&'static str, &'static str)> {
        match self {
            Self::Light => vec![
                (
                    t.setting("general.lightModel.small"),
                    t.setting("general.lightModel.smallHint"),
                ),
                (
                    t.setting("general.lightModel.session"),
                    t.setting("general.lightModel.sessionHint"),
                ),
            ],
            Self::Thinking => vec![(
                t.setting("general.thinkingTranslationModel.follow"),
                t.setting("general.thinkingTranslationModel.followHint"),
            )],
        }
    }

    fn mode(self, this: &Workbench) -> usize {
        usize::from(self == Self::Light && this.settings.light_model == LightModelPref::Session)
    }

    fn choose(
        self,
        this: &mut Workbench,
        mode: usize,
        pinned: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        match self {
            Self::Light => {
                this.settings.light_model = match pinned {
                    Some((agent_id, model)) => LightModelPref::Pinned { agent_id, model },
                    None if mode == 1 => LightModelPref::Session,
                    None => LightModelPref::Small,
                }
            }
            Self::Thinking => {
                this.settings.thinking_translation_model = match pinned {
                    Some((agent_id, model)) => ThinkingModelPref::Pinned { agent_id, model },
                    None => ThinkingModelPref::Follow,
                }
            }
        }
        finish(this, window, cx);
    }
}

fn finish(this: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    this.settings.open_menu = None;
    this.settings.select_anchor.restore_focus(window, cx);
    this.sync_live_settings(cx);
    cx.notify();
}

fn option(t: Theme, id: (&'static str, usize), label: &str, active: bool) -> Stateful<Div> {
    let base = row();
    #[cfg(feature = "visual-tests")]
    let base = crate::ui::test_target(base, &format!("{}-{}", id.0, id.1));
    base.id(id)
        .role(Role::MenuItem)
        .aria_label(label.to_owned())
        .aria_selected(active)
        .flex_shrink_0()
        .min_h(px(30.))
        .px(px(8.))
        .py(px(5.))
        .gap(px(8.))
        .rounded(px(6.))
        .text_size(px(t.ui))
        .text_color(t.c("shell-ink"))
}

fn tick(t: Theme, active: bool) -> Div {
    div().w(px(14.)).flex_shrink_0().when(active, |el| {
        el.child(icon("Tick02Icon", 14., t.c("control-on")))
    })
}

fn label(value: &str) -> Div {
    div().flex_1().min_w_0().truncate().child(value.to_owned())
}

fn hint(t: Theme, value: &str) -> Div {
    div()
        .text_size(px(t.ui - 1.5))
        .line_height(px((t.ui - 1.5) * 1.4))
        .text_color(t.c("shell-faint"))
        .child(value.to_owned())
}

pub(super) fn default_menu(
    t: Theme,
    current: Option<&str>,
    use_last: bool,
    agents: &[AgentViewItem],
    cx: &mut Context<Workbench>,
) -> Div {
    let ask = t.setting("general.defaultAgent.askEachTime");
    let last = t.setting("general.defaultAgent.lastUsed");
    let mut selected = usize::from(use_last);
    let mut enabled = vec![true; 2];
    let mut items = Vec::new();
    for (index, text) in [ask, last].into_iter().enumerate() {
        let active = current.is_none() && index == selected;
        items.push(
            option(t, ("default-agent-item", index), text, active)
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .child(tick(t, active))
                .child(label(text))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings.default_agent_id = None;
                    this.settings.use_last_agent = index == 1;
                    finish(this, window, cx);
                })),
        );
    }
    for (index, agent) in agents.iter().enumerate() {
        let active = current == Some(agent.id.as_str());
        if active {
            selected = index + 2;
        }
        let reason = if agent.state == "missing" {
            Some(t.tr("Not installed", "未安装"))
        } else if agent.disabled {
            Some(t.setting("agents.turnedOff"))
        } else {
            None
        };
        enabled.push(reason.is_none());
        let id = agent.id.clone();
        items.push(
            option(t, ("default-agent-item", index + 2), &agent.name, active)
                .child(tick(t, active))
                .child(agent_mark(&agent.id, 16., t))
                .child(label(&agent.name))
                .when_some(reason, |el, text| el.opacity(0.55).child(hint(t, text)))
                .when(reason.is_none(), |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings.default_agent_id = Some(id.clone());
                            finish(this, window, cx);
                        }))
                }),
        );
    }
    select::choices(t, "agent-default-opt", items, selected, enabled, cx)
}

pub(in crate::settings) fn prepare(
    this: &mut Workbench,
    target: Target,
    cx: &mut Context<Workbench>,
) {
    let open = this.settings.open_menu.filter(|id| *id == target.trigger());
    let pinned = target.pinned(this).is_some();
    let state = &mut this.live_settings.agents_extra.light;
    let changed = state.menu != open;
    if changed {
        state.menu = open;
        state.agent = None;
        state.items.clear();
        state.owner = None;
    }
    let read = changed && open.is_some();
    let initial =
        pinned && state.sources.is_none() && state.pending.is_none() && state.error.is_none();
    if this.live.is_some() && (read || initial) {
        this.read_light_models(read, cx);
    }
}

fn show_agent(
    this: &mut Workbench,
    id: &str,
    count: usize,
    focus: Option<usize>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) {
    let state = &mut this.live_settings.agents_extra.light;
    let changed = state.agent.as_deref() != Some(id) || state.items.len() != count;
    // Keyboard activation can follow a preview opened by mouse hover.
    if changed || focus.is_some() {
        state.owner = window.focused(cx);
    }
    if changed {
        state.agent = Some(id.to_owned());
        state.items = (0..count).map(|_| cx.focus_handle()).collect();
        state.scroll = gpui::ScrollHandle::new();
        cx.notify();
    }
    if let Some(item) = focus
        && let Some(handle) = state.items.get(item)
    {
        handle.focus(window, cx);
        let scroll = state.scroll.clone();
        window.on_next_frame(move |window, _| {
            scroll.scroll_to_item(item);
            window.refresh();
        });
    }
}

impl Workbench {
    pub(crate) fn dismiss_model_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // In a single column, clicking Back moves focus off the model rows
        // before the click handler runs. The source list is about to return.
        let replacing = select::narrow_model_picker(self, window);
        let state = &mut self.live_settings.agents_extra.light;
        if state.agent.take().is_none() {
            return false;
        }
        if let Some(owner) = state.owner.take()
            && (replacing || state.items.iter().any(|handle| handle.is_focused(window)))
        {
            owner.focus(window, cx);
        }
        state.items.clear();
        cx.notify();
        true
    }
}

fn model_title(model: &LightModelChoice) -> String {
    [
        model.group.as_deref().filter(|_| model.provider),
        model.upstream.as_deref(),
        Some(&model.name),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

struct PickerAgent<'a> {
    id: &'a str,
    name: &'a str,
    disabled: bool,
    can_be_light_task: bool,
    models: Cow<'a, [LiveSettingsChoice]>,
}

// Both settings pages need the model choices, not the full agent detail cards.
fn picker_agents(this: &Workbench) -> Vec<PickerAgent<'_>> {
    if this.live.is_some() {
        this.live_settings
            .agents_overview
            .iter()
            .flat_map(|overview| &overview.agents)
            .map(|agent| PickerAgent {
                id: &agent.id,
                name: &agent.name,
                disabled: agent.disabled,
                can_be_light_task: agent.can_be_light_task,
                models: Cow::Borrowed(&agent.models),
            })
            .collect()
    } else {
        this.settings
            .preview_agents
            .iter()
            .map(|agent| PickerAgent {
                id: &agent.id,
                name: &agent.name,
                disabled: agent.disabled,
                can_be_light_task: !agent.disabled,
                models: Cow::Owned(preview_models_for(agent.harness_id)),
            })
            .collect()
    }
}

pub(in crate::settings) fn trigger(
    this: &Workbench,
    target: Target,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let mut warning = None;
    let (lead, text) = if let Some((agent_id, model)) = target.pinned(this) {
        let agents = picker_agents(this);
        let info = agents.iter().find(|a| a.id == agent_id);
        let name = info.map_or(agent_id, |a| a.name);
        let state = &this.live_settings.agents_extra.light;
        let source = state
            .sources
            .as_ref()
            .and_then(|list| list.iter().find(|a| a.id == agent_id));
        let found = source.and_then(|a| a.models.iter().find(|m| m.matches(model)));
        let title = found
            .map(model_title)
            .or_else(|| {
                info?
                    .models
                    .iter()
                    .find(|m| m.id == model)
                    .map(|m| m.name.clone())
            })
            .unwrap_or_else(|| model.to_owned());
        let listed = if state.sources.is_some() {
            source.is_some()
        } else {
            info.is_some_and(|a| a.can_be_light_task)
        };
        if !listed && (this.live.is_none() || this.live_settings.agents_overview.is_some()) {
            let key = if target == Target::Light {
                "general.lightModel.unavailable"
            } else {
                "general.thinkingTranslationModel.unavailableAgent"
            };
            warning = Some(t.setting(key).replace("{{agent}}", name));
        } else if target == Target::Thinking
            && found.is_none()
            && source.is_some_and(|a| !a.models.is_empty())
        {
            warning = Some(
                t.setting("general.thinkingTranslationModel.unavailableModel")
                    .replace("{{agent}}", name)
                    .replace("{{model}}", &title),
            );
        }
        (
            Some(agent_mark(agent_id, 15., t)),
            format!("{name} · {title}"),
        )
    } else {
        (None, target.modes(t)[target.mode(this)].0.to_owned())
    };
    col()
        .items_end()
        .gap(px(4.))
        .max_w_full()
        .when_some(warning, |el, msg| {
            el.child(hint(t, &msg).max_w(px(210.)).text_color(t.c("danger")))
        })
        .child(select_trigger_lead(
            t,
            target.trigger(),
            this.settings.open_menu,
            lead,
            &text,
            cx,
        ))
}

fn sources<'a>(this: &'a Workbench, agents: &[PickerAgent<'_>]) -> Cow<'a, [LightAgentModels]> {
    if this.live.is_some() {
        return Cow::Borrowed(
            this.live_settings
                .agents_extra
                .light
                .sources
                .as_deref()
                .unwrap_or_default(),
        );
    }
    Cow::Owned(
        agents
            .iter()
            .filter(|a| a.can_be_light_task && !a.disabled)
            .map(|a| LightAgentModels {
                id: a.id.to_owned(),
                failed: false,
                models: a
                    .models
                    .iter()
                    .map(|model| LightModelChoice {
                        id: model.id.clone(),
                        name: model.name.clone(),
                        group: None,
                        provider: false,
                        upstream: None,
                        aliases: Vec::new(),
                    })
                    .collect(),
            })
            .collect(),
    )
}

fn section(t: Theme, name: &str) -> Div {
    hint(t, name)
        .flex_shrink_0()
        .px(px(8.))
        .py(px(4.))
        .truncate()
}

pub(in crate::settings) fn menu(
    this: &Workbench,
    target: Target,
    window: &Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let state = &this.live_settings.agents_extra.light;
    let agents = picker_agents(this);
    let narrow = select::narrow_model_picker(this, window);
    let current = target.pinned(this);
    let mut selected = target.mode(this);
    let mut items = Vec::new();
    for (i, (name, detail)) in target.modes(t).into_iter().enumerate() {
        let active = current.is_none() && selected == i;
        items.push(
            option(t, ("agent-model-mode", i), name, active)
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_hover(cx.listener(|this, over, window, cx| {
                    if *over {
                        this.dismiss_model_panel(window, cx);
                    }
                }))
                .on_click(
                    cx.listener(move |this, _, window, cx| {
                        target.choose(this, i, None, window, cx)
                    }),
                )
                .child(tick(t, active))
                .child(col().min_w_0().flex_1().child(name).child(hint(t, detail))),
        );
    }
    let mut enabled = vec![true; items.len()];
    let list = sources(this, &agents);
    let waiting = state.pending.is_some();
    let hidden = if this.live.is_some() && state.sources.is_none() {
        Vec::new()
    } else {
        agents
            .iter()
            .filter(|a| !a.disabled && !list.iter().any(|s| s.id == a.id))
            .map(|a| a.name)
            .collect::<Vec<_>>()
    };
    let mut panel = None;
    if !list.is_empty() || !hidden.is_empty() || waiting || state.error.is_some() {
        let title = t.setting("general.lightModel.pinned");
        enabled.push(false);
        items.push(
            col()
                .id("agent-model-pinned")
                .border_t(px(1.))
                .border_color(t.c("border-subtle"))
                .mt(px(4.))
                .pt(px(4.))
                .child(section(t, title)),
        );
        if waiting || state.error.is_some() {
            let text = state
                .error
                .as_deref()
                .unwrap_or(t.setting("general.lightModel.reading"));
            enabled.push(false);
            items.push(div().id("agent-model-wait").px(px(8.)).py(px(4.)).child(
                hint(t, text).when(state.error.is_some(), |el| el.text_color(t.c("danger"))),
            ));
        } else {
            for (i, source) in list.iter().enumerate() {
                let Some(agent) = agents.iter().find(|a| a.id == source.id && !a.disabled) else {
                    continue;
                };
                let active = current.is_some_and(|(id, _)| id == agent.id);
                enabled.push(!source.models.is_empty());
                let open = state.agent.as_deref() == Some(agent.id) && !source.models.is_empty();
                if open {
                    panel = Some(model_panel(this, target, source, agent.name, narrow, cx));
                }
                if active {
                    selected = items.len();
                }
                let entry = option(t, ("agent-model-source", i), agent.name, active)
                    .child(agent_mark(agent.id, 15., t))
                    .child(label(agent.name));
                if source.models.is_empty() {
                    let text = if source.failed {
                        t.tr("Read failed", "读取失败")
                    } else {
                        t.setting("general.lightModel.noModels")
                    };
                    items.push(
                        entry
                            .opacity(0.6)
                            .child(hint(t, text))
                            .on_hover(cx.listener(|this, over, window, cx| {
                                if *over {
                                    this.dismiss_model_panel(window, cx);
                                }
                            })),
                    );
                    continue;
                }
                let id = agent.id.to_owned();
                let hover = id.clone();
                let key = id.clone();
                let count = source.models.len();
                let initial = source
                    .models
                    .iter()
                    .position(|m| {
                        current.is_some_and(|(agent, value)| agent == id && m.matches(value))
                    })
                    .unwrap_or(0);
                items.push(
                    entry
                        .aria_expanded(open)
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("shell-hover")))
                        .when(open, |s| s.bg(t.c("shell-hover")))
                        .on_hover(cx.listener(move |this, over, window, cx| {
                            if *over && !narrow {
                                show_agent(this, &hover, count, None, window, cx);
                            }
                        }))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            show_agent(this, &id, count, Some(initial), window, cx)
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "right" {
                                show_agent(this, &key, count, Some(initial), window, cx);
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                        }))
                        .child(icon("ArrowRight01Icon", 14., t.c("shell-faint"))),
                );
            }
            if !hidden.is_empty() {
                enabled.push(false);
                let note = t.setting("general.lightModel.hiddenAgentsNote");
                let names = hidden.join(if t.zh { "、" } else { ", " });
                let summary = t
                    .setting("general.lightModel.hiddenAgentsList")
                    .replace("{{agents}}", &names);
                items.push(
                    col()
                        .id("agent-model-hidden")
                        .p(px(8.))
                        .gap(px(2.))
                        .child(hint(t, note))
                        .child(hint(t, &summary).truncate()),
                );
            }
        }
    }
    let id = if target == Target::Light {
        "agent-light-model-opt"
    } else {
        "agent-thinking-model-opt"
    };
    select::menu_with_panel(t, id, items, selected, enabled, panel, cx)
}

fn menu_title(model: &LightModelChoice, show_group: bool) -> String {
    if show_group
        && let Some(group) = &model.group
        && let Some(short) = model.name.strip_prefix(&format!("{group}/"))
        && !short.is_empty()
    {
        return short.to_owned();
    }
    model.name.clone()
}

fn model_panel(
    this: &Workbench,
    target: Target,
    source: &LightAgentModels,
    name: &str,
    narrow: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let current = target.pinned(this);
    let state = &this.live_settings.agents_extra.light;
    let multiple = source
        .models
        .windows(2)
        .any(|pair| pair[0].group != pair[1].group || pair[0].provider != pair[1].provider);
    let mut previous = None;
    let mut offset = usize::from(narrow);
    let positions = source
        .models
        .iter()
        .enumerate()
        .map(|(i, model)| {
            let group = model
                .group
                .as_deref()
                .filter(|_| multiple || model.provider)
                .map(|g| (g, model.provider));
            if group.is_some() && group != previous {
                offset += 1;
            }
            previous = group;
            i + offset
        })
        .collect::<Vec<_>>();
    let mut body = col()
        .id("agent-model-panel")
        .role(Role::Menu)
        .occlude()
        .overflow_y_scroll()
        .track_scroll(&state.scroll)
        .max_h(px(340.))
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(10.))
        .bg(t.c("popover"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("shell-line-strong")))
        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
            if matches!(e.keystroke.key.as_str(), "left" | "escape") {
                this.dismiss_model_panel(window, cx);
            } else {
                let state = &this.live_settings.agents_extra.light;
                let count = state.items.len();
                if count == 0 {
                    return;
                }
                let current = state
                    .items
                    .iter()
                    .position(|h| h.is_focused(window))
                    .unwrap_or_default();
                let next = match e.keystroke.key.as_str() {
                    "down" => (current + 1) % count,
                    "up" => (current + count - 1) % count,
                    "home" => 0,
                    "end" => count - 1,
                    _ => return,
                };
                if let Some(pos) = positions.get(next) {
                    state.scroll.scroll_to_item(*pos);
                }
                state.items[next].focus(window, cx);
                window.refresh();
            }
            window.prevent_default();
            cx.stop_propagation();
        }));
    if narrow {
        body = body.child(
            option(t, ("agent-model-back", 0), name, false)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_model_panel(window, cx);
                }))
                .child(icon("ArrowLeft01Icon", 14., t.c("shell-muted")))
                .child(label(name)),
        );
    }
    let mut previous = None;
    for (i, model) in source.models.iter().enumerate() {
        let group = model
            .group
            .as_deref()
            .filter(|_| multiple || model.provider);
        let key = group.map(|g| (g, model.provider));
        if key != previous
            && let Some(group) = group
        {
            body = body.child(section(t, group));
        }
        previous = key;
        let active =
            current.is_some_and(|(agent, value)| agent == source.id && model.matches(value));
        let pick = (source.id.clone(), model.id.clone());
        let title = menu_title(model, group.is_some());
        body = body.child(
            option(t, ("agent-model-choice", i), &title, active)
                .when_some(state.items.get(i), |el, handle| el.track_focus(handle))
                .tab_stop(true)
                .cursor_pointer()
                .hover(|s| s.bg(t.c("shell-hover")))
                .focus_visible(|s| s.bg(t.c("shell-hover")))
                .child(tick(t, active))
                .child(label(&title))
                .when_some(model.upstream.as_deref(), |el, upstream| {
                    el.child(hint(t, upstream).truncate())
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    target.choose(this, 0, Some(pick.clone()), window, cx)
                })),
        );
    }
    div().child(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_names_keep_the_provider_on_the_face_and_drop_a_repeated_group_in_the_menu() {
        let model = LightModelChoice {
            id: "kettu-provider:relay/C-2".into(),
            name: "C-2".into(),
            group: Some("Relay".into()),
            provider: true,
            upstream: None,
            aliases: vec!["saved".into()],
        };
        assert!(model.matches("saved"));
        assert_eq!(model_title(&model), "Relay · C-2");
        let grouped = LightModelChoice {
            name: "Family/M-3".into(),
            group: Some("Family".into()),
            provider: false,
            ..model
        };
        assert_eq!(model_title(&grouped), "Family/M-3");
        assert_eq!(menu_title(&grouped, false), "Family/M-3");
        assert_eq!(menu_title(&grouped, true), "M-3");
    }
}
