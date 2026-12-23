//! Interactive embedded form state and GPUI controls for plugin view cards
//! (`overview.card`, `usage.card`, and inline slot views).

use std::collections::{BTreeMap, HashSet};

use gpui::{
    AppContext as _, Context, Div, Entity, MouseButton, SharedString, Stateful, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde_json::{Map, Value};

use super::{
    CardSlotKind,
    model::{
        FormValue, PluginFormField, PluginViewAction, PluginViewContent, card_action_busy_key,
        collect_view_forms, form_field_missing, form_field_problem, form_problem_text,
        form_start_values, form_state_key, read_number_input, view_icon_name,
    },
};
use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, button_base, card_surface, float_shadow, kettu_input, kettu_textarea,
        text_medium, toggle_switch,
    },
    market_live::slots::Entry,
    ui::{col, icon, row},
};

#[derive(Default)]
pub(super) struct CardFormState {
    pub(super) revision: u64,
    pub(super) touched: BTreeMap<String, FormValue>,
    pub(super) typed_numbers: BTreeMap<String, String>,
    pub(super) inputs: BTreeMap<String, Entity<InputState>>,
    pub(super) textareas: BTreeMap<String, Entity<TextareaState>>,
    pub(super) open_choice_key: Option<String>,
    pub(super) syncing: bool,
    pub(super) _subs: Vec<Subscription>,
}

impl CardFormState {
    pub(super) fn reset_for_revision(&mut self, revision: u64) {
        if self.revision != revision {
            self.revision = revision;
            self.touched.clear();
            self.typed_numbers.clear();
            self.inputs.clear();
            self.textareas.clear();
            self.open_choice_key = None;
            self._subs.clear();
        }
    }

    pub(super) fn effective_values(
        &self,
        fields: &[PluginFormField],
    ) -> BTreeMap<String, FormValue> {
        let mut values = form_start_values(fields);
        for (k, v) in &self.touched {
            if values.contains_key(k) {
                values.insert(k.clone(), v.clone());
            }
        }
        values
    }

    pub(super) fn untouched_sync_value(
        &self,
        field: &PluginFormField,
        effective: Option<&FormValue>,
    ) -> Option<String> {
        let key = field.key();
        if self.touched.contains_key(key) {
            return None;
        }
        match field {
            PluginFormField::Text { .. } | PluginFormField::Url { .. } => {
                let text = match effective {
                    Some(FormValue::Text(s)) => s.clone(),
                    _ => String::new(),
                };
                Some(text)
            }
            PluginFormField::Number { .. } => {
                if self.typed_numbers.contains_key(key) {
                    return None;
                }
                let text = match effective {
                    Some(FormValue::Number(Some(n))) => n.to_string(),
                    _ => String::new(),
                };
                Some(text)
            }
            PluginFormField::Secret { .. }
            | PluginFormField::Switch { .. }
            | PluginFormField::Choice { .. }
            | PluginFormField::Choices { .. } => None,
        }
    }

    pub(super) fn is_incomplete(&self, fields: &[PluginFormField]) -> bool {
        let values = self.effective_values(fields);
        fields.iter().any(|field| {
            let val = values.get(field.key());
            let raw = self.typed_numbers.get(field.key()).map(String::as_str);
            form_field_missing(field, val) || form_field_problem(field, val, raw).is_some()
        })
    }

    pub(super) fn values_json(&self, fields: &[PluginFormField]) -> Value {
        let values = self.effective_values(fields);
        let mut obj = Map::with_capacity(values.len());
        for (k, v) in values {
            obj.insert(k, v.to_json());
        }
        Value::Object(obj)
    }
}

impl Workbench {
    /// Creates or syncs GPUI `InputState` / `TextareaState` entities for all forms inside a
    /// card's `PluginViewContent`. Called when `views.data` arrives (where `window` is live)
    /// and can also be called lazily on click.
    pub(crate) fn hydrate_card_forms(
        &mut self,
        kind: CardSlotKind,
        card_key: &str,
        view: &PluginViewContent,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let forms = collect_view_forms(view);
        let mut live_form_keys: HashSet<String> = HashSet::with_capacity(forms.len());
        for (form_id, fields) in forms {
            let full_key = form_state_key(card_key, &form_id);
            let reset_count = self
                .plugin_cards_state(kind)
                .form_reset_counts
                .get(&full_key)
                .copied()
                .unwrap_or(0);
            let effective_rev = revision.saturating_add(reset_count);
            self.ensure_card_form_inputs(kind, &full_key, effective_rev, fields, window, cx);
            live_form_keys.insert(full_key);
        }
        let prefix = format!("{card_key}:");
        self.plugin_cards_state_mut(kind)
            .forms
            .retain(|k, _| !k.starts_with(&prefix) || live_form_keys.contains(k));
    }

    fn ensure_card_form_inputs(
        &mut self,
        kind: CardSlotKind,
        full_key: &str,
        revision: u64,
        fields: &[PluginFormField],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        {
            let form = self
                .plugin_cards_state_mut(kind)
                .forms
                .entry(full_key.to_owned())
                .or_default();
            form.reset_for_revision(revision);
        }

        let effective = self
            .plugin_cards_state(kind)
            .forms
            .get(full_key)
            .map(|f| f.effective_values(fields))
            .unwrap_or_default();

        for field in fields {
            let field_key = field.key().to_owned();
            match field {
                PluginFormField::Text {
                    placeholder,
                    max_length,
                    lines,
                    ..
                } if lines.unwrap_or(1) > 1 => {
                    let existing = self
                        .plugin_cards_state(kind)
                        .forms
                        .get(full_key)
                        .and_then(|f| f.textareas.get(&field_key))
                        .cloned();
                    if let Some(area) = existing {
                        let sync_target = self
                            .plugin_cards_state(kind)
                            .forms
                            .get(full_key)
                            .and_then(|f| {
                                if let Some(desired) =
                                    f.untouched_sync_value(field, effective.get(&field_key))
                                {
                                    Some(desired)
                                } else if let Some(FormValue::Text(clamped)) =
                                    f.touched.get(&field_key)
                                    && area.read(cx).value().chars().count() > *max_length
                                {
                                    Some(clamped.clone())
                                } else {
                                    None
                                }
                            });
                        if let Some(desired) = sync_target
                            && !area.read(cx).is_composing()
                            && area.read(cx).value().as_ref() != desired.as_str()
                        {
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = true;
                            }
                            area.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = false;
                            }
                        }
                    } else {
                        let initial = match effective.get(&field_key) {
                            Some(FormValue::Text(s)) => s.clone(),
                            _ => String::new(),
                        };
                        let rows = lines.unwrap_or(3).clamp(2, 8);
                        let ph = placeholder.clone().unwrap_or_default();
                        let area = cx.new(|cx| {
                            let mut st =
                                TextareaState::new(window, cx).auto_grow(rows, rows.max(5));
                            if !ph.is_empty() {
                                st = st.placeholder(ph);
                            }
                            st
                        });
                        if !initial.is_empty() {
                            area.update(cx, |s, cx| s.set_value(initial, window, cx));
                        }
                        let max_chars = *max_length;
                        let fkey = full_key.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&area, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) =
                                    this.plugin_cards_state_mut(kind).forms.get_mut(&fkey)
                                else {
                                    return;
                                };
                                if form.syncing {
                                    return;
                                }
                                let mut text = entity.read(cx).value().to_string();
                                if text.chars().count() > max_chars {
                                    text = text.chars().take(max_chars).collect();
                                }
                                form.touched.insert(fk.clone(), FormValue::Text(text));
                                cx.notify();
                            }
                        });
                        if let Some(form) =
                            self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                        {
                            form.textareas.insert(field_key, area);
                            form._subs.push(sub);
                        }
                    }
                }
                PluginFormField::Text {
                    placeholder,
                    max_length,
                    ..
                } => {
                    let existing = self
                        .plugin_cards_state(kind)
                        .forms
                        .get(full_key)
                        .and_then(|f| f.inputs.get(&field_key))
                        .cloned();
                    if let Some(ent) = existing {
                        let sync_target = self
                            .plugin_cards_state(kind)
                            .forms
                            .get(full_key)
                            .and_then(|f| f.untouched_sync_value(field, effective.get(&field_key)));
                        if let Some(desired) = sync_target
                            && !ent.read(cx).is_composing()
                            && ent.read(cx).value().as_ref() != desired.as_str()
                        {
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = true;
                            }
                            ent.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = false;
                            }
                        }
                    } else {
                        let initial = match effective.get(&field_key) {
                            Some(FormValue::Text(s)) => s.clone(),
                            _ => String::new(),
                        };
                        let ph = placeholder.clone().unwrap_or_default();
                        let limit = *max_length;
                        let ent = cx.new(|cx| {
                            let mut st = InputState::new(window, cx)
                                .validate(move |val, _| val.chars().count() <= limit);
                            if !ph.is_empty() {
                                st = st.placeholder(ph);
                            }
                            st
                        });
                        if !initial.is_empty() {
                            ent.update(cx, |s, cx| s.set_value(initial, window, cx));
                        }
                        let fkey = full_key.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) =
                                    this.plugin_cards_state_mut(kind).forms.get_mut(&fkey)
                                else {
                                    return;
                                };
                                if form.syncing {
                                    return;
                                }
                                let text = entity.read(cx).value().to_string();
                                form.touched.insert(fk.clone(), FormValue::Text(text));
                                cx.notify();
                            }
                        });
                        if let Some(form) =
                            self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                        {
                            form.inputs.insert(field_key, ent);
                            form._subs.push(sub);
                        }
                    }
                }
                PluginFormField::Secret {
                    placeholder,
                    max_length,
                    ..
                } => {
                    let already = self
                        .plugin_cards_state(kind)
                        .forms
                        .get(full_key)
                        .is_some_and(|f| f.inputs.contains_key(&field_key));
                    if !already {
                        let ph = placeholder.clone().unwrap_or_default();
                        let limit = *max_length;
                        let ent = cx.new(|cx| {
                            let mut st = InputState::new(window, cx)
                                .masked(true)
                                .validate(move |val, _| val.chars().count() <= limit);
                            if !ph.is_empty() {
                                st = st.placeholder(ph);
                            }
                            st
                        });
                        let fkey = full_key.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) =
                                    this.plugin_cards_state_mut(kind).forms.get_mut(&fkey)
                                else {
                                    return;
                                };
                                if form.syncing {
                                    return;
                                }
                                let text = entity.read(cx).value().to_string();
                                form.touched.insert(fk.clone(), FormValue::Text(text));
                                cx.notify();
                            }
                        });
                        if let Some(form) =
                            self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                        {
                            form.inputs.insert(field_key, ent);
                            form._subs.push(sub);
                        }
                    }
                }
                PluginFormField::Url { placeholder, .. } => {
                    let existing = self
                        .plugin_cards_state(kind)
                        .forms
                        .get(full_key)
                        .and_then(|f| f.inputs.get(&field_key))
                        .cloned();
                    if let Some(ent) = existing {
                        let sync_target = self
                            .plugin_cards_state(kind)
                            .forms
                            .get(full_key)
                            .and_then(|f| f.untouched_sync_value(field, effective.get(&field_key)));
                        if let Some(desired) = sync_target
                            && !ent.read(cx).is_composing()
                            && ent.read(cx).value().as_ref() != desired.as_str()
                        {
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = true;
                            }
                            ent.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = false;
                            }
                        }
                    } else {
                        let initial = match effective.get(&field_key) {
                            Some(FormValue::Text(s)) => s.clone(),
                            _ => String::new(),
                        };
                        let ph = placeholder
                            .clone()
                            .unwrap_or_else(|| "https://example.com".to_owned());
                        let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
                        if !initial.is_empty() {
                            ent.update(cx, |s, cx| s.set_value(initial, window, cx));
                        }
                        let fkey = full_key.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) =
                                    this.plugin_cards_state_mut(kind).forms.get_mut(&fkey)
                                else {
                                    return;
                                };
                                if form.syncing {
                                    return;
                                }
                                let text = entity.read(cx).value().to_string();
                                form.touched.insert(fk.clone(), FormValue::Text(text));
                                cx.notify();
                            }
                        });
                        if let Some(form) =
                            self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                        {
                            form.inputs.insert(field_key, ent);
                            form._subs.push(sub);
                        }
                    }
                }
                PluginFormField::Number { .. } => {
                    let existing = self
                        .plugin_cards_state(kind)
                        .forms
                        .get(full_key)
                        .and_then(|f| f.inputs.get(&field_key))
                        .cloned();
                    if let Some(ent) = existing {
                        let sync_target = self
                            .plugin_cards_state(kind)
                            .forms
                            .get(full_key)
                            .and_then(|f| f.untouched_sync_value(field, effective.get(&field_key)));
                        if let Some(desired) = sync_target
                            && !ent.read(cx).is_composing()
                            && ent.read(cx).value().as_ref() != desired.as_str()
                        {
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = true;
                            }
                            ent.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) =
                                self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                            {
                                form.syncing = false;
                            }
                        }
                    } else {
                        let initial = match effective.get(&field_key) {
                            Some(FormValue::Number(Some(n))) => n.to_string(),
                            _ => String::new(),
                        };
                        let ent = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
                        if !initial.is_empty() {
                            ent.update(cx, |s, cx| s.set_value(initial.clone(), window, cx));
                        }
                        let fkey = full_key.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) =
                                    this.plugin_cards_state_mut(kind).forms.get_mut(&fkey)
                                else {
                                    return;
                                };
                                if form.syncing {
                                    return;
                                }
                                let text = entity.read(cx).value().to_string();
                                form.typed_numbers.insert(fk.clone(), text.clone());
                                if let Ok(parsed) = read_number_input(&text) {
                                    form.touched.insert(fk.clone(), FormValue::Number(parsed));
                                }
                                cx.notify();
                            }
                        });
                        if let Some(form) =
                            self.plugin_cards_state_mut(kind).forms.get_mut(full_key)
                        {
                            form.inputs.insert(field_key, ent);
                            form._subs.push(sub);
                        }
                    }
                }
                PluginFormField::Switch { .. }
                | PluginFormField::Choice { .. }
                | PluginFormField::Choices { .. } => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_card_form(
        &self,
        kind: CardSlotKind,
        card_ix: usize,
        entry: &Entry,
        form_id: &str,
        block_id: Option<&str>,
        title: Option<&str>,
        fields: &[PluginFormField],
        submit: &PluginViewAction,
        actions: &[PluginViewAction],
        busy_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let prefix = kind.id_prefix();
        let full_key = form_state_key(&entry.key, form_id);
        let state = self.plugin_cards_state(kind);
        let form = state.forms.get(&full_key);

        let effective = form
            .map(|f| f.effective_values(fields))
            .unwrap_or_else(|| form_start_values(fields));
        let incomplete = form.map_or_else(
            || {
                fields.iter().any(|field| {
                    let val = effective.get(field.key());
                    form_field_missing(field, val) || form_field_problem(field, val, None).is_some()
                })
            },
            |f| f.is_incomplete(fields),
        );
        let open_choice = form.and_then(|f| f.open_choice_key.clone());
        let typed_numbers = form.map(|f| f.typed_numbers.clone()).unwrap_or_default();
        let inputs = form.map(|f| f.inputs.clone()).unwrap_or_default();
        let textareas = form.map(|f| f.textareas.clone()).unwrap_or_default();
        let values_json = form.map_or_else(
            || {
                let mut obj = Map::with_capacity(effective.len());
                for (k, v) in &effective {
                    obj.insert(k.clone(), v.to_json());
                }
                Value::Object(obj)
            },
            |f| f.values_json(fields),
        );

        let mut fields_card = card_surface(t).w_full();
        for (idx, field) in fields.iter().enumerate() {
            let key = field.key().to_owned();
            let val = effective.get(&key);
            let raw_num = typed_numbers.get(&key).map(String::as_str);
            let problem = form_field_problem(field, val, raw_num);

            let label_col = col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    row()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(text_medium(field.label()))
                                .text_color(t.c("text-primary"))
                                .child(field.label().to_owned()),
                        )
                        .when(field.required(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("tone-red"))
                                    .child("*"),
                            )
                        }),
                )
                .when_some(field.description(), |el, desc| {
                    el.child(
                        div()
                            .whitespace_normal()
                            .text_size(px(11.0))
                            .line_height(px(15.5))
                            .text_color(t.c("text-tertiary"))
                            .child(desc.to_owned()),
                    )
                });

            let field_row = match field {
                PluginFormField::Switch { .. } => {
                    let checked = matches!(val, Some(FormValue::Bool(true)));
                    let fkey = full_key.clone();
                    let fk = key.clone();
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(10.))
                        .px(px(10.))
                        .py(px(8.))
                        .child(label_col)
                        .child(
                            toggle_switch(
                                SharedString::from(format!(
                                    "{prefix}-sw-{card_ix}-{form_id}-{key}"
                                )),
                                checked,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let form = this
                                        .plugin_cards_state_mut(kind)
                                        .forms
                                        .entry(fkey.clone())
                                        .or_default();
                                    form.touched.insert(fk.clone(), FormValue::Bool(!checked));
                                    cx.notify();
                                },
                            )),
                        )
                }
                PluginFormField::Choice { options, .. } => {
                    let current_val = match val {
                        Some(FormValue::Text(s)) => s.as_str(),
                        _ => "",
                    };
                    let current_label = options
                        .iter()
                        .find(|o| o.value == current_val)
                        .map(|o| o.label.as_str())
                        .unwrap_or(current_val);
                    let is_open = open_choice.as_deref() == Some(key.as_str());
                    let fkey_toggle = full_key.clone();
                    let fk_toggle = key.clone();

                    col()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .gap(px(6.))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(label_col)
                                .child(
                                    row()
                                        .id(SharedString::from(format!(
                                            "{prefix}-ch-{card_ix}-{form_id}-{key}"
                                        )))
                                        .role(gpui::Role::Button)
                                        .h(px(28.))
                                        .min_w(px(120.))
                                        .max_w(px(220.))
                                        .px(px(8.))
                                        .gap(px(6.))
                                        .justify_between()
                                        .rounded(px(6.))
                                        .bg(t.c("bg-subtle"))
                                        .border_1()
                                        .border_color(if is_open {
                                            t.c("focus")
                                        } else {
                                            t.c("border-default")
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let form = this
                                                .plugin_cards_state_mut(kind)
                                                .forms
                                                .entry(fkey_toggle.clone())
                                                .or_default();
                                            if form.open_choice_key.as_deref()
                                                == Some(fk_toggle.as_str())
                                            {
                                                form.open_choice_key = None;
                                            } else {
                                                form.open_choice_key = Some(fk_toggle.clone());
                                            }
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .child(current_label.to_owned()),
                                        )
                                        .child(icon("ArrowDown01Icon", 12.5, t.c("text-tertiary"))),
                                ),
                        )
                        .when(is_open, |el| {
                            let mut menu = col()
                                .w_full()
                                .p(px(4.))
                                .gap(px(2.))
                                .rounded(px(8.))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .shadow(float_shadow(t));
                            for opt in options {
                                let selected = opt.value == current_val;
                                let fkey_opt = full_key.clone();
                                let fk_opt = key.clone();
                                let val_opt = opt.value.clone();
                                menu = menu.child(
                                    row()
                                        .id(SharedString::from(format!(
                                            "{prefix}-opt-{card_ix}-{form_id}-{key}-{}",
                                            opt.value
                                        )))
                                        .w_full()
                                        .h(px(26.))
                                        .px(px(8.))
                                        .gap(px(6.))
                                        .justify_between()
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .when(selected, |s| s.bg(t.c("bg-selected")))
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-primary"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let form = this
                                                .plugin_cards_state_mut(kind)
                                                .forms
                                                .entry(fkey_opt.clone())
                                                .or_default();
                                            form.touched.insert(
                                                fk_opt.clone(),
                                                FormValue::Text(val_opt.clone()),
                                            );
                                            form.open_choice_key = None;
                                            cx.notify();
                                        }))
                                        .child(opt.label.clone())
                                        .when(selected, |s| {
                                            s.child(icon("Tick02Icon", 12.5, t.c("control-on")))
                                        }),
                                );
                            }
                            el.child(menu)
                        })
                }
                PluginFormField::Choices { options, .. } => {
                    let chosen: Vec<String> = match val {
                        Some(FormValue::Choices(list)) => list.clone(),
                        _ => Vec::new(),
                    };
                    let mut group = row().w_full().flex_wrap().gap(px(6.));
                    for opt in options {
                        let checked = chosen.contains(&opt.value);
                        let fkey_c = full_key.clone();
                        let fk_c = key.clone();
                        let opt_val = opt.value.clone();
                        let order: Vec<String> = options.iter().map(|o| o.value.clone()).collect();
                        let chosen_clone = chosen.clone();
                        group = group.child(
                            row()
                                .id(SharedString::from(format!(
                                    "{prefix}-mopt-{card_ix}-{form_id}-{key}-{}",
                                    opt.value
                                )))
                                .h(px(26.))
                                .px(px(8.))
                                .gap(px(5.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .bg(if checked {
                                    t.c("control-on-tint")
                                } else {
                                    t.c("bg-subtle")
                                })
                                .border_1()
                                .border_color(if checked {
                                    t.c("control-on")
                                } else {
                                    t.c("border-default")
                                })
                                .text_size(px(11.5))
                                .text_color(if checked {
                                    t.c("control-on")
                                } else {
                                    t.c("text-primary")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let form = this
                                        .plugin_cards_state_mut(kind)
                                        .forms
                                        .entry(fkey_c.clone())
                                        .or_default();
                                    let next: Vec<String> = order
                                        .iter()
                                        .filter(|item| {
                                            if **item == opt_val {
                                                !checked
                                            } else {
                                                chosen_clone.contains(*item)
                                            }
                                        })
                                        .cloned()
                                        .collect();
                                    form.touched.insert(fk_c.clone(), FormValue::Choices(next));
                                    cx.notify();
                                }))
                                .when(checked, |s| {
                                    s.child(icon("Tick02Icon", 11.5, t.c("control-on")))
                                })
                                .child(opt.label.clone()),
                        );
                    }
                    col()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .gap(px(6.))
                        .child(label_col)
                        .child(group)
                }
                PluginFormField::Number {
                    min,
                    max,
                    step,
                    unit,
                    ..
                } => {
                    let current_num = match val {
                        Some(FormValue::Number(n)) => *n,
                        _ => None,
                    };
                    let step_val = step.unwrap_or(1.);
                    let min_val = *min;
                    let max_val = *max;
                    let ent = inputs.get(&key);

                    let make_step_btn =
                        |delta: f64,
                         id_suffix: &'static str,
                         lbl: &'static str,
                         cx: &mut Context<Self>| {
                            let fkey_s = full_key.clone();
                            let fk_s = key.clone();
                            let ent_s = ent.cloned();
                            row()
                                .id(SharedString::from(format!(
                                    "{prefix}-num-{card_ix}-{form_id}-{key}-{id_suffix}"
                                )))
                                .w(px(26.))
                                .h(px(28.))
                                .justify_center()
                                .rounded(px(6.))
                                .bg(t.c("bg-subtle"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .text_size(px(12.5))
                                .text_color(t.c("text-primary"))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let from = current_num.or(min_val).unwrap_or(0.);
                                    let mut next = from + delta * step_val;
                                    if let Some(lo) = min_val {
                                        next = next.max(lo);
                                    }
                                    if let Some(hi) = max_val {
                                        next = next.min(hi);
                                    }
                                    next = (next * 1e9).round() / 1e9;
                                    let text = next.to_string();
                                    let form = this
                                        .plugin_cards_state_mut(kind)
                                        .forms
                                        .entry(fkey_s.clone())
                                        .or_default();
                                    form.syncing = true;
                                    form.typed_numbers.insert(fk_s.clone(), text.clone());
                                    form.touched
                                        .insert(fk_s.clone(), FormValue::Number(Some(next)));
                                    if let Some(e) = &ent_s {
                                        e.update(cx, |s, cx| s.set_value(text, window, cx));
                                    }
                                    form.syncing = false;
                                    cx.notify();
                                }))
                                .child(lbl)
                        };

                    let dec_btn = make_step_btn(-1., "dec", "-", cx);
                    let inc_btn = make_step_btn(1., "inc", "+", cx);
                    let lazy_num = ent.is_none().then(|| {
                        let card_key_h = entry.key.clone();
                        self.render_lazy_input_activator(
                            format!("{prefix}-num-act-{card_ix}-{form_id}-{key}"),
                            current_num
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "0".to_owned()),
                            kind,
                            card_key_h,
                            cx,
                        )
                    });

                    col()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .gap(px(5.))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(label_col)
                                .child(
                                    row()
                                        .gap(px(5.))
                                        .child(dec_btn)
                                        .when_some(ent, |el, st| {
                                            el.child(
                                                div()
                                                    .w(px(92.))
                                                    .child(kettu_input(st, None, false, 28., t)),
                                            )
                                        })
                                        .when_some(lazy_num, |el, act| el.child(act))
                                        .child(inc_btn)
                                        .when_some(unit.as_ref(), |el, u| {
                                            el.child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(t.c("text-tertiary"))
                                                    .child(u.clone()),
                                            )
                                        }),
                                ),
                        )
                        .when_some(problem, |el, p| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("tone-red"))
                                    .child(form_problem_text(p, field, t)),
                            )
                        })
                }
                PluginFormField::Text { lines, .. } if lines.unwrap_or(1) > 1 => {
                    let h = ((lines.unwrap_or(3).clamp(2, 8) as f32) * 18. + 20.).max(60.);
                    let fallback_text = match val {
                        Some(FormValue::Text(s)) if !s.is_empty() => s.clone(),
                        _ => t.tr("Click to edit…", "点击编辑…").to_owned(),
                    };
                    let card_key_h = entry.key.clone();
                    col()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .gap(px(6.))
                        .child(label_col)
                        .when_some(textareas.get(&key), |el, st| {
                            el.child(kettu_textarea(st, h, false, t))
                        })
                        .when(!textareas.contains_key(&key), |el| {
                            el.child(self.render_lazy_input_activator(
                                format!("{prefix}-ta-act-{card_ix}-{form_id}-{key}"),
                                fallback_text,
                                kind,
                                card_key_h,
                                cx,
                            ))
                        })
                        .when_some(problem, |el, p| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("tone-red"))
                                    .child(form_problem_text(p, field, t)),
                            )
                        })
                }
                PluginFormField::Text { .. }
                | PluginFormField::Secret { .. }
                | PluginFormField::Url { .. } => {
                    let fallback_text = match (field, val) {
                        (PluginFormField::Secret { .. }, _) => "••••••••".to_owned(),
                        (_, Some(FormValue::Text(s))) if !s.is_empty() => s.clone(),
                        _ => t.tr("Click to edit…", "点击编辑…").to_owned(),
                    };
                    let card_key_h = entry.key.clone();
                    col()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .gap(px(6.))
                        .child(label_col)
                        .when_some(inputs.get(&key), |el, st| {
                            el.child(div().w_full().child(kettu_input(st, None, false, 30., t)))
                        })
                        .when(!inputs.contains_key(&key), |el| {
                            el.child(self.render_lazy_input_activator(
                                format!("{prefix}-in-act-{card_ix}-{form_id}-{key}"),
                                fallback_text,
                                kind,
                                card_key_h,
                                cx,
                            ))
                        })
                        .when_some(problem, |el, p| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("tone-red"))
                                    .child(form_problem_text(p, field, t)),
                            )
                        })
                }
            };

            fields_card = fields_card.child(
                div()
                    .w_full()
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(field_row),
            );
        }

        let submit_busy_key = card_action_busy_key(&submit.id, block_id, None);
        let submit_running = busy_key == Some(submit_busy_key.as_str());
        let submit_disabled = incomplete || submit.disabled || busy_key.is_some();
        let submit_variant = if submit.destructive {
            BtnVariant::Danger
        } else {
            BtnVariant::Primary
        };
        let submit_entry = entry.clone();
        let submit_action = submit.clone();
        let submit_block = block_id.map(str::to_owned);
        let submit_values = values_json.clone();
        let submit_reset = full_key.clone();

        let mut foot = row().w_full().flex_wrap().gap(px(6.)).child(
            button_base(
                SharedString::from(format!("{prefix}-sub-{card_ix}-{form_id}-{}", submit.id)),
                if submit_running {
                    t.tr("Running…", "执行中…").to_owned()
                } else {
                    submit.label.clone()
                },
                view_icon_name(submit.icon.as_deref()),
                submit_variant,
                BtnSize::Xs,
                t,
            )
            .when(submit_disabled, |el| el.opacity(0.5))
            .when(!submit_disabled, |el| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    this.trigger_plugin_card_action(
                        kind,
                        submit_entry.clone(),
                        submit_action.clone(),
                        submit_block.clone(),
                        None,
                        Some(submit_values.clone()),
                        Some(submit_reset.clone()),
                        window,
                        cx,
                    );
                }))
            }),
        );

        for (a_ix, act) in actions.iter().enumerate() {
            let act_busy_key = card_action_busy_key(&act.id, block_id, None);
            let act_running = busy_key == Some(act_busy_key.as_str());
            let act_disabled = act.disabled || busy_key.is_some();
            let act_variant = if act.destructive {
                BtnVariant::Danger
            } else if act.primary {
                BtnVariant::Primary
            } else {
                BtnVariant::Secondary
            };
            let act_entry = entry.clone();
            let act_clone = act.clone();
            let act_block = block_id.map(str::to_owned);
            let act_values = values_json.clone();
            let act_reset = full_key.clone();
            foot = foot.child(
                button_base(
                    SharedString::from(format!(
                        "{prefix}-fact-{card_ix}-{form_id}-{a_ix}-{}",
                        act.id
                    )),
                    if act_running {
                        t.tr("Running…", "执行中…").to_owned()
                    } else {
                        act.label.clone()
                    },
                    view_icon_name(act.icon.as_deref()),
                    act_variant,
                    BtnSize::Xs,
                    t,
                )
                .when(act_disabled, |el| el.opacity(0.5))
                .when(!act_disabled, |el| {
                    el.on_click(cx.listener(move |this, _, window, cx| {
                        this.trigger_plugin_card_action(
                            kind,
                            act_entry.clone(),
                            act_clone.clone(),
                            act_block.clone(),
                            None,
                            Some(act_values.clone()),
                            Some(act_reset.clone()),
                            window,
                            cx,
                        );
                    }))
                }),
            );
        }

        col()
            .w_full()
            .gap(px(8.))
            .when_some(title.filter(|s| !s.is_empty()), |el, heading| {
                el.child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(text_medium(heading))
                        .text_color(t.c("text-primary"))
                        .child(heading.to_owned()),
                )
            })
            .child(fields_card)
            .child(foot)
    }

    fn render_lazy_input_activator(
        &self,
        id: String,
        preview_text: String,
        kind: CardSlotKind,
        card_key: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        row()
            .id(SharedString::from(id))
            .w_full()
            .h(px(28.))
            .px(px(8.))
            .rounded(px(6.))
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-default"))
            .cursor_pointer()
            .hover(|s| s.border_color(t.c("focus")))
            .text_size(px(12.0))
            .text_color(t.c("text-tertiary"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.hydrate_cached_card_forms(kind, &card_key, window, cx);
                cx.notify();
            }))
            .child(div().truncate().child(preview_text))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::market_live::views::model::PluginChoiceOption;

    #[test]
    fn card_form_state_validates_required_bounds_and_preserves_edits_within_revision() {
        let fields = vec![
            PluginFormField::Text {
                key: "name".into(),
                label: "Name".into(),
                description: None,
                value: String::new(),
                placeholder: None,
                max_length: 80,
                required: true,
                lines: None,
            },
            PluginFormField::Number {
                key: "limit".into(),
                label: "Limit".into(),
                description: None,
                value: Some(10.0),
                min: Some(1.0),
                max: Some(100.0),
                step: Some(5.0),
                unit: Some("ms".into()),
                required: true,
            },
            PluginFormField::Url {
                key: "endpoint".into(),
                label: "Endpoint".into(),
                description: None,
                value: "https://example.com".into(),
                placeholder: None,
                required: false,
            },
            PluginFormField::Choices {
                key: "tags".into(),
                label: "Tags".into(),
                description: None,
                options: vec![
                    PluginChoiceOption {
                        value: "a".into(),
                        label: "A".into(),
                    },
                    PluginChoiceOption {
                        value: "b".into(),
                        label: "B".into(),
                    },
                ],
                value: vec!["a".into()],
            },
        ];

        let mut form = CardFormState::default();
        form.reset_for_revision(1);
        assert!(form.is_incomplete(&fields));

        form.touched
            .insert("name".into(), FormValue::Text("nightly".into()));
        assert!(!form.is_incomplete(&fields));

        // Same revision (quiet refresh) keeps user edits.
        form.reset_for_revision(1);
        assert_eq!(
            form.values_json(&fields),
            json!({
                "name": "nightly",
                "limit": 10.0,
                "endpoint": "https://example.com",
                "tags": ["a"]
            })
        );

        // Out-of-range number or invalid URL marks form incomplete.
        form.touched
            .insert("limit".into(), FormValue::Number(Some(500.0)));
        assert!(form.is_incomplete(&fields));
        form.touched
            .insert("limit".into(), FormValue::Number(Some(25.0)));
        form.touched
            .insert("endpoint".into(), FormValue::Text("ftp://bad".into()));
        assert!(form.is_incomplete(&fields));
        form.touched
            .insert("endpoint".into(), FormValue::Text("https://ok.test".into()));
        assert!(!form.is_incomplete(&fields));

        // New revision resets touched state.
        form.reset_for_revision(2);
        assert!(form.touched.is_empty());
        assert!(form.is_incomplete(&fields));
    }
}
