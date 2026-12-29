//! Navigation uses the original host indices, even when a search hides rows.
use super::{Composer, ComposerMenu};
use crate::{
    Workbench,
    host::live::options::{Group, Kind, Phase, Pick},
    ui::{icon, row},
};
use gpui::{
    App, Context, Div, Entity, Focusable as _, ScrollHandle, Subscription, Window, div, prelude::*,
    px,
};
use gpui_component::{
    Sizable as _,
    input::{Input, InputEvent, InputState},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PickerHint {
    Effort,
    Speed,
    Ultracode,
    Thinking,
    Context,
    Preset(bool),
}

pub(super) fn hover_index(
    target: &mut Option<usize>,
    index: usize,
    over: bool,
    cx: &mut Context<Workbench>,
) {
    if over || *target == Some(index) {
        *target = over.then_some(index);
        cx.notify();
    }
}

pub(super) struct Picker {
    pub(super) input: Entity<InputState>,
    pub(super) rail_focus: gpui::FocusHandle,
    pub(super) rail_scroll: ScrollHandle,
    pub(super) list_focus: gpui::FocusHandle,
    _change: Subscription,
    pub(super) words: Vec<String>,
    pub(super) highlighted: Option<usize>,
    pub(super) hovered_model: Option<usize>,
    pub(super) hovered_agent: Option<usize>,
    pub(super) hovered_more: Option<usize>,
    more_hover: crate::ui::motion::HoverPair,
    more_pinned: bool,
    pub(super) hint: Option<PickerHint>,
    pub(super) effort_expanded: bool,
    pub(super) effort_pinned: bool,
    pub(super) more_open: bool,
    pub(super) main_cap: std::cell::Cell<usize>,
    pub(super) saving_model: Option<(usize, String, String)>,
    reset: bool,
    pub(super) scroll: ScrollHandle,
    pub(super) more_scroll: ScrollHandle,
}

impl Picker {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let change = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) || !this.model_open() {
                return;
            }
            let text = input.read(cx).text().to_string();
            let picker = &mut this.composer.model_picker;
            picker.saving_model = None;
            picker.hovered_model = None;
            picker.hovered_more = None;
            picker.words = text.split_whitespace().map(str::to_lowercase).collect();
            picker.highlighted = None;
            picker.scroll.scroll_to_top_of_item(0);
            picker.more_scroll.scroll_to_top_of_item(0);
            let first = this.model_rows().first().map(|&(index, _)| index);
            this.composer.model_picker.highlighted = first;
            cx.notify();
        });
        Self {
            input,
            rail_focus: cx.focus_handle().tab_stop(true),
            rail_scroll: ScrollHandle::default(),
            list_focus: cx.focus_handle(),
            _change: change,
            words: Vec::new(),
            highlighted: None,
            hovered_model: None,
            hovered_agent: None,
            hovered_more: None,
            more_hover: Default::default(),
            more_pinned: false,
            hint: None,
            effort_expanded: false,
            effort_pinned: false,
            more_open: false,
            main_cap: std::cell::Cell::new(6),
            saving_model: None,
            reset: true,
            scroll: ScrollHandle::default(),
            more_scroll: ScrollHandle::default(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.reset = true;
        self.words.clear();
        self.highlighted = None;
        self.hovered_model = None;
        self.hovered_agent = None;
        self.hovered_more = None;
        self.more_hover = Default::default();
        self.more_pinned = false;
        self.hint = None;
        self.effort_expanded = false;
        self.effort_pinned = false;
        self.more_open = false;
        self.saving_model = None;
        self.scroll.scroll_to_top_of_item(0);
        self.more_scroll.scroll_to_top_of_item(0);
    }

    pub(super) fn has_filter(&self) -> bool {
        !self.words.is_empty()
    }
}

impl Composer {
    pub(crate) fn remap_model_highlight(
        &mut self,
        previous: &crate::host::live::Agent,
        next: &crate::host::live::Agent,
    ) {
        let picker = &mut self.model_picker;
        let remap = |index: usize| {
            let model = previous.models.get(index)?;
            next.models.iter().position(|choice| choice.id == model.id)
        };
        picker.highlighted = picker.highlighted.and_then(remap);
        picker.hovered_model = picker.hovered_model.and_then(remap);
        picker.hovered_more = picker.hovered_more.and_then(remap);
    }

    pub(crate) fn reset_model_filter(&mut self) {
        self.model_picker.reset();
    }
}

impl Workbench {
    fn model_open(&self) -> bool {
        self.live.is_some() && self.composer.open_menu == Some(ComposerMenu::Model)
    }

    pub(super) fn model_composing(&self, cx: &App) -> bool {
        self.model_open() && self.composer.model_picker.input.read(cx).is_composing()
    }

    fn session_models(&self) -> Option<(u32, &Group)> {
        // A pending preview has no model list yet. Never expose the draft's options in its place.
        if self.sessions[self.active].is_draft() {
            return None;
        }
        let state = self.sessions[self.active].option_state()?;
        let Phase::Ready(menu) = &state.phase else {
            return None;
        };
        let group = menu.groups.iter().find(|group| group.kind == Kind::Model)?;
        Some((state.token, group))
    }

    fn model_rows(&self) -> Vec<(usize, bool)> {
        let picker = &self.composer.model_picker;
        let filter = |rows: Vec<(&str, bool)>| {
            let selected = rows.iter().position(|(_, active)| *active);
            let (main, more) =
                super::live::partition_models(rows.len(), selected, picker.main_cap.get());
            let indices = if picker.more_open {
                more
            } else if picker.has_filter() || picker.reset {
                (0..rows.len()).collect()
            } else {
                main
            };
            indices
                .into_iter()
                .filter(|i| self.model_visible(*i, rows[*i].0))
                .map(|i| (i, rows[i].1))
                .collect()
        };
        if let Some(agent) = self.sessions[self.active].live.picker_agent() {
            return filter(
                agent
                    .models
                    .iter()
                    .map(|m| (m.name.as_str(), agent.model.as_ref() == Some(&m.id)))
                    .collect(),
            );
        }
        let Some((_, models)) = self.session_models() else {
            return Vec::new();
        };
        filter(
            models
                .choices
                .iter()
                .map(|m| (m.name.as_str(), m.selected))
                .collect(),
        )
    }

    pub(super) fn prepare_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.composer.model_picker.reset {
            return;
        }
        let custom = self.custom_models_enabled();
        let rows = self.model_rows();
        if rows.is_empty() && !custom {
            return;
        }
        let picker = &mut self.composer.model_picker;
        picker.reset = false;
        let placeholder = self.theme.tr("Search models…", "搜索模型…");
        picker.input.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            if state.text().len() > 0 {
                state.set_value("", window, cx);
            }
        });
        // A background check completing during keyboard preview must not take the rail's focus.
        if !picker.rail_focus.is_focused(window) {
            self.focus_model_list(window, cx);
        }
    }

    fn model_count(&self) -> usize {
        self.sessions[self.active].live.picker_agent().map_or_else(
            || {
                self.session_models()
                    .map_or(0, |(_, group)| group.choices.len())
            },
            |agent| agent.models.len(),
        )
    }

    fn focus_model_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.model_rows();
        let search =
            self.custom_models_enabled() || super::live::show_model_filter(self.model_count());
        let picker = &mut self.composer.model_picker;
        let selected = rows.iter().position(|(_, selected)| *selected).unwrap_or(0);
        picker.highlighted = rows.get(selected).map(|row| row.0);
        picker.hovered_model = None;
        picker.scroll.scroll_to_item(selected);
        if search {
            picker.input.update(cx, |state, cx| state.focus(window, cx));
        } else if !rows.is_empty() {
            picker.list_focus.focus(window, cx);
        }
    }

    pub(super) fn move_model_column(
        &mut self,
        right: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.model_open() || self.model_composing(cx) || self.composer.is_composing(cx) {
            return false;
        }
        let picker = &self.composer.model_picker;
        if picker.rail_focus.is_focused(window) {
            if right {
                self.focus_model_list(window, cx);
            }
        } else if picker.input.read(cx).focus_handle(cx).is_focused(window)
            && picker.input.read(cx).text().len() > 0
        {
            // Leave caret navigation in a live search field to the native input.
            return false;
        } else if picker.more_open {
            if !right {
                self.close_more_models(window, cx);
            }
        } else if right {
            if self.model_count() > picker.main_cap.get() {
                self.toggle_more_models(window, cx);
            }
        } else {
            self.focus_agent_rail(None, window, cx);
        }
        cx.notify();
        true
    }

    // Non-text rows have no input keymap. Route the same keys as the search input.
    pub(super) fn model_row_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.model_open()
            || event.keystroke.modifiers != gpui::Modifiers::default()
            || crate::keys::is_ime_preedit(&event.keystroke)
            || self.model_composing(cx)
            || self.composer.is_composing(cx)
        {
            return false;
        }
        let picker = &self.composer.model_picker;
        let rail = picker.rail_focus.is_focused(window);
        if !rail && !picker.list_focus.is_focused(window) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "up" | "down" => self.step_model(key == "down", window, cx),
            "left" | "right" => self.move_model_column(key == "right", window, cx),
            "enter" => event.is_held || self.accept_model(window, cx),
            "escape" => {
                if !event.is_held && !self.close_more_models(window, cx) {
                    self.composer.open_menu = None;
                    self.composer.focus(window, cx);
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn model_filter_bar(&self) -> Div {
        let t = self.theme;
        let muted = t.c("text-tertiary");
        row()
            .h(px(30.))
            .flex_shrink_0()
            .mx(px(4.))
            .mb(px(4.))
            .px(px(8.))
            .gap(px(6.))
            .rounded(px(6.))
            .bg(t.c("bg-hover"))
            .border_1()
            .border_color(t.c("border-default"))
            .child(icon("Search01Icon", 13., muted))
            .child(
                Input::new(&self.composer.model_picker.input)
                    .xsmall()
                    .appearance(false)
                    .bordered(false)
                    .flex_1()
                    .min_w_0()
                    .text_size(px(t.ui))
                    .text_color(t.c("text-primary")),
            )
    }

    /// Zero-height mounted input so typing filters models immediately without showing a bar at rest.
    pub(super) fn hidden_model_filter_input(&self) -> Div {
        div()
            .h(px(0.))
            .w(px(0.))
            .overflow_hidden()
            .opacity(0.)
            .child(
                Input::new(&self.composer.model_picker.input)
                    .xsmall()
                    .appearance(false)
                    .bordered(false),
            )
    }

    pub(super) fn hover_more_models(
        &mut self,
        part: crate::ui::motion::HoverPart,
        over: bool,
        cx: &mut Context<Self>,
    ) {
        let picker = &mut self.composer.model_picker;
        let over = picker.more_hover.update(part, over);
        if picker.more_open == over || picker.more_pinned || picker.has_filter() {
            return;
        }
        // Leave enough time to cross the gap from the trigger to the flyout.
        let delay = std::time::Duration::from_millis(if over { 90 } else { 220 });
        picker.more_hover.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                if !this.model_open() {
                    return;
                }
                let picker = &mut this.composer.model_picker;
                if !picker.more_pinned && !picker.has_filter() {
                    picker.more_open = over;
                    picker.highlighted = None;
                    picker.hovered_more = None;
                    picker.more_scroll.scroll_to_top_of_item(0);
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn pin_more_models(&mut self) {
        let picker = &mut self.composer.model_picker;
        picker.more_hover = Default::default();
        picker.more_pinned = true;
    }

    pub(super) fn toggle_more_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = &mut self.composer.model_picker;
        picker.more_hover = Default::default();
        picker.more_open = !picker.more_pinned;
        picker.more_pinned = picker.more_open;
        picker.hovered_more = None;
        picker.words.clear();
        picker.highlighted = None;
        picker.more_scroll.scroll_to_top_of_item(0);
        let placeholder = self.theme.tr("Search models…", "搜索模型…");
        let focus_search = picker.more_open;
        picker.input.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            if state.text().len() > 0 {
                state.set_value("", window, cx);
            }
            if focus_search {
                state.focus(window, cx);
            }
        });
        if !focus_search {
            self.focus_model_list(window, cx);
        }
        cx.notify();
    }

    pub(super) fn close_more_models(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.model_open() || !self.composer.model_picker.more_open {
            return false;
        }
        let picker = &mut self.composer.model_picker;
        picker.more_hover = Default::default();
        picker.more_pinned = false;
        picker.more_open = false;
        picker.hovered_more = None;
        picker.words.clear();
        picker.highlighted = None;
        picker.input.update(cx, |state, cx| {
            if state.text().len() > 0 {
                state.set_value("", window, cx);
            }
        });
        self.focus_model_list(window, cx);
        cx.notify();
        true
    }

    pub(super) fn model_visible(&self, index: usize, name: &str) -> bool {
        let words = &self.composer.model_picker.words;
        if words.is_empty() {
            return true;
        }
        let draft = self.sessions[self.active]
            .live
            .picker_agent()
            .and_then(|agent| agent.models.get(index));
        let key = draft.map_or("", |m| m.id.as_str());
        let origin = draft
            .and_then(|m| m.origin.as_ref())
            .or_else(|| self.session_models()?.1.choices.get(index)?.origin.as_ref());
        let haystack =
            format!("{} {key}", super::model_line::whole(name, None, origin)).to_lowercase();
        words.iter().all(|word| haystack.contains(word))
    }

    pub(super) fn model_highlighted(&self, index: usize) -> bool {
        self.composer.model_picker.highlighted == Some(index)
    }

    pub(super) fn step_model(
        &mut self,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.model_open() || self.model_composing(cx) || self.composer.is_composing(cx) {
            return false;
        }
        cx.stop_propagation();
        if self.composer.model_picker.rail_focus.is_focused(window) {
            self.focus_agent_rail(Some(down), window, cx);
            return true;
        }
        let rows = self.model_rows();
        if !rows.is_empty() {
            let picker = &mut self.composer.model_picker;
            let current = rows
                .iter()
                .position(|(i, _)| picker.highlighted == Some(*i))
                .or_else(|| rows.iter().position(|(_, selected)| *selected));
            let next = match (down, current) {
                (true, Some(i)) => (i + 1) % rows.len(),
                (true, None) => 0,
                (false, i) => (i.unwrap_or(0) + rows.len() - 1) % rows.len(),
            };
            picker.highlighted = Some(rows[next].0);
            picker.hovered_model = None;
            picker.hovered_more = None;
            if picker.more_open {
                picker.more_pinned = true;
                picker.more_scroll.scroll_to_item(next);
            } else {
                picker.scroll.scroll_to_item(next);
            }
            cx.notify();
        }
        true
    }

    pub(super) fn accept_model(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.model_open() || self.model_composing(cx) || self.composer.is_composing(cx) {
            return false;
        }
        if self.composer.model_picker.rail_focus.is_focused(window) {
            return self.move_model_column(true, window, cx);
        }
        let rows = self.model_rows();
        let Some(&(index, _)) = rows
            .iter()
            .find(|(i, _)| self.model_highlighted(*i))
            .or_else(|| rows.iter().find(|(_, selected)| *selected))
            .or_else(|| rows.first())
        else {
            if !self.composer.model_picker.more_open {
                self.use_custom_draft_model(cx);
            }
            return true;
        };
        let id = self.active;
        if let Some(agent) = self.sessions[id].live.picker_agent() {
            let (agent, model) = (agent.id.clone(), agent.models[index].id.clone());
            self.pick_draft_option(ComposerMenu::Model, &agent, model, window, cx);
        } else if let Some((token, group)) = self.session_models() {
            if group.disabled {
                return true;
            }
            let choice = &group.choices[index];
            if choice.pending || choice.selected && !group.choices.iter().any(|c| c.pending) {
                self.composer.open_menu = None;
                self.composer.focus(window, cx);
                cx.notify();
            } else {
                self.change_option(
                    id,
                    Pick {
                        token,
                        kind: Kind::Model,
                        index,
                    },
                    false,
                    cx,
                );
            }
        }
        true
    }
}
