//! Interactive plugin form state and GPUI field controls (`gpui_component::input`).

use std::collections::BTreeMap;

use gpui::{
    Context, Div, Entity, MouseButton, SharedString, Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde_json::{Map, Value};

use super::{
    ActionExtra, busy_key,
    model::{
        FormValue, PluginFormField, PluginViewAction, form_field_missing, form_field_problem,
        form_problem_text, form_start_values, read_number_input, view_icon_name,
    },
};
use crate::{
    Workbench,
    catalog::widgets::{
        BtnSize, BtnVariant, button_base, card_surface, float_shadow, kettu_input, kettu_textarea,
        text_medium, toggle_switch,
    },
    ui::{col, icon, row},
};

#[derive(Default)]
pub(super) struct FormRuntimeState {
    pub(super) revision: u64,
    pub(super) touched: BTreeMap<String, FormValue>,
    pub(super) typed_numbers: BTreeMap<String, String>,
    pub(super) inputs: BTreeMap<String, Entity<InputState>>,
    pub(super) textareas: BTreeMap<String, Entity<TextareaState>>,
    pub(super) open_choice_key: Option<String>,
    pub(super) syncing: bool,
    pub(super) _subs: Vec<Subscription>,
}

impl FormRuntimeState {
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
    pub(super) fn ensure_form_inputs(
        &mut self,
        form_id: &str,
        revision: u64,
        fields: &[PluginFormField],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        {
            let form = self
                .live_market
                .views
                .forms
                .entry(form_id.to_owned())
                .or_default();
            form.reset_for_revision(revision);
        }

        let effective = self
            .live_market
            .views
            .forms
            .get(form_id)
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
                        .live_market
                        .views
                        .forms
                        .get(form_id)
                        .and_then(|f| f.textareas.get(&field_key))
                        .cloned();
                    if let Some(area) = existing {
                        let sync_target = self.live_market.views.forms.get(form_id).and_then(|f| {
                            if let Some(desired) =
                                f.untouched_sync_value(field, effective.get(&field_key))
                            {
                                Some(desired)
                            } else if let Some(FormValue::Text(clamped)) = f.touched.get(&field_key)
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
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
                                form.syncing = true;
                            }
                            area.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
                                form.syncing = false;
                            }
                        }
                    } else {
                        let initial = match effective.get(&field_key) {
                            Some(FormValue::Text(s)) => s.clone(),
                            _ => String::new(),
                        };
                        let rows = lines.unwrap_or(4).clamp(2, 12);
                        let ph = placeholder.clone().unwrap_or_default();
                        let area = cx.new(|cx| {
                            let mut st =
                                TextareaState::new(window, cx).auto_grow(rows, rows.max(6));
                            if !ph.is_empty() {
                                st = st.placeholder(ph);
                            }
                            st
                        });
                        if !initial.is_empty() {
                            area.update(cx, |s, cx| s.set_value(initial, window, cx));
                        }
                        let max_chars = *max_length;
                        let fid = form_id.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&area, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) = this.live_market.views.forms.get_mut(&fid) else {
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
                        if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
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
                        .live_market
                        .views
                        .forms
                        .get(form_id)
                        .and_then(|f| f.inputs.get(&field_key))
                        .cloned();
                    if let Some(ent) = existing {
                        let sync_target =
                            self.live_market.views.forms.get(form_id).and_then(|f| {
                                f.untouched_sync_value(field, effective.get(&field_key))
                            });
                        if let Some(desired) = sync_target
                            && !ent.read(cx).is_composing()
                            && ent.read(cx).value().as_ref() != desired.as_str()
                        {
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
                                form.syncing = true;
                            }
                            ent.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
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
                        let fid = form_id.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) = this.live_market.views.forms.get_mut(&fid) else {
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
                        if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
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
                        .live_market
                        .views
                        .forms
                        .get(form_id)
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
                        let fid = form_id.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) = this.live_market.views.forms.get_mut(&fid) else {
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
                        if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
                            form.inputs.insert(field_key, ent);
                            form._subs.push(sub);
                        }
                    }
                }
                PluginFormField::Url { placeholder, .. } => {
                    let existing = self
                        .live_market
                        .views
                        .forms
                        .get(form_id)
                        .and_then(|f| f.inputs.get(&field_key))
                        .cloned();
                    if let Some(ent) = existing {
                        let sync_target =
                            self.live_market.views.forms.get(form_id).and_then(|f| {
                                f.untouched_sync_value(field, effective.get(&field_key))
                            });
                        if let Some(desired) = sync_target
                            && !ent.read(cx).is_composing()
                            && ent.read(cx).value().as_ref() != desired.as_str()
                        {
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
                                form.syncing = true;
                            }
                            ent.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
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
                        let fid = form_id.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) = this.live_market.views.forms.get_mut(&fid) else {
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
                        if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
                            form.inputs.insert(field_key, ent);
                            form._subs.push(sub);
                        }
                    }
                }
                PluginFormField::Number { .. } => {
                    let existing = self
                        .live_market
                        .views
                        .forms
                        .get(form_id)
                        .and_then(|f| f.inputs.get(&field_key))
                        .cloned();
                    if let Some(ent) = existing {
                        let sync_target =
                            self.live_market.views.forms.get(form_id).and_then(|f| {
                                f.untouched_sync_value(field, effective.get(&field_key))
                            });
                        if let Some(desired) = sync_target
                            && !ent.read(cx).is_composing()
                            && ent.read(cx).value().as_ref() != desired.as_str()
                        {
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
                                form.syncing = true;
                            }
                            ent.update(cx, |s, cx| s.set_value(desired, window, cx));
                            if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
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
                        let fid = form_id.to_owned();
                        let fk = field_key.clone();
                        let sub = cx.subscribe(&ent, move |this, entity, ev: &InputEvent, cx| {
                            if matches!(ev, InputEvent::Change) && !entity.read(cx).is_composing() {
                                let Some(form) = this.live_market.views.forms.get_mut(&fid) else {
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
                        if let Some(form) = self.live_market.views.forms.get_mut(form_id) {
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
    pub(super) fn render_plugin_form(
        &mut self,
        form_id: &str,
        block_id: Option<&str>,
        title: Option<&str>,
        revision: u64,
        fields: &[PluginFormField],
        submit: &PluginViewAction,
        actions: &[PluginViewAction],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.ensure_form_inputs(form_id, revision, fields, window, cx);
        let t = self.theme;
        let busy = self.live_market.views.active_busy_key();

        let (effective, incomplete, open_choice, typed_numbers, inputs, textareas, values_json) = {
            let form = self.live_market.views.forms.get(form_id);
            let effective = form
                .map(|f| f.effective_values(fields))
                .unwrap_or_else(|| form_start_values(fields));
            let incomplete = form.is_some_and(|f| f.is_incomplete(fields));
            let open_choice = form.and_then(|f| f.open_choice_key.clone());
            let typed_numbers = form.map(|f| f.typed_numbers.clone()).unwrap_or_default();
            let inputs = form.map(|f| f.inputs.clone()).unwrap_or_default();
            let textareas = form.map(|f| f.textareas.clone()).unwrap_or_default();
            let values_json = form
                .map(|f| f.values_json(fields))
                .unwrap_or(Value::Object(Map::new()));
            (
                effective,
                incomplete,
                open_choice,
                typed_numbers,
                inputs,
                textareas,
                values_json,
            )
        };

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
                                .text_size(px(13.))
                                .font_weight(text_medium(field.label()))
                                .text_color(t.c("shell-ink"))
                                .child(field.label().to_owned()),
                        )
                        .when(field.required(), |el| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("tone-red"))
                                    .child("*"),
                            )
                        }),
                )
                .when_some(field.description(), |el, desc| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-muted"))
                            .child(desc.to_owned()),
                    )
                });

            let field_row = match field {
                PluginFormField::Switch { .. } => {
                    let checked = matches!(val, Some(FormValue::Bool(true)));
                    let fid = form_id.to_owned();
                    let fk = key.clone();
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(12.))
                        .px(px(16.))
                        .py(px(12.))
                        .child(label_col)
                        .child(
                            toggle_switch(
                                SharedString::from(format!("pv-sw-{form_id}-{key}")),
                                checked,
                                t,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(form) = this.live_market.views.forms.get_mut(&fid) {
                                        form.touched.insert(fk.clone(), FormValue::Bool(!checked));
                                        cx.notify();
                                    }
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
                    let fid_toggle = form_id.to_owned();
                    let fk_toggle = key.clone();

                    col()
                        .w_full()
                        .px(px(16.))
                        .py(px(12.))
                        .gap(px(8.))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .flex_wrap()
                                .gap(px(12.))
                                .child(label_col)
                                .child(
                                    row()
                                        .id(SharedString::from(format!(
                                            "pv-choice-{form_id}-{key}"
                                        )))
                                        .role(gpui::Role::Button)
                                        .h(px(30.))
                                        .min_w(px(140.))
                                        .max_w(px(260.))
                                        .px(px(10.))
                                        .gap(px(8.))
                                        .justify_between()
                                        .rounded(px(7.))
                                        .bg(t.c("bg-subtle"))
                                        .border_1()
                                        .border_color(if is_open {
                                            t.c("focus")
                                        } else {
                                            t.c("border-default")
                                        })
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(12.5))
                                        .text_color(t.c("shell-ink"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(form) =
                                                this.live_market.views.forms.get_mut(&fid_toggle)
                                            {
                                                if form.open_choice_key.as_deref()
                                                    == Some(fk_toggle.as_str())
                                                {
                                                    form.open_choice_key = None;
                                                } else {
                                                    form.open_choice_key = Some(fk_toggle.clone());
                                                }
                                                cx.notify();
                                            }
                                        }))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .child(current_label.to_owned()),
                                        )
                                        .child(icon("ArrowDown01Icon", 13., t.c("shell-muted"))),
                                ),
                        )
                        .when(is_open, |el| {
                            let mut menu = col()
                                .w_full()
                                .p(px(4.))
                                .gap(px(2.))
                                .rounded(px(9.))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .shadow(float_shadow(t));
                            for opt in options {
                                let selected = opt.value == current_val;
                                let fid_opt = form_id.to_owned();
                                let fk_opt = key.clone();
                                let val_opt = opt.value.clone();
                                menu = menu.child(
                                    row()
                                        .id(SharedString::from(format!(
                                            "pv-opt-{form_id}-{key}-{}",
                                            opt.value
                                        )))
                                        .w_full()
                                        .h(px(28.))
                                        .px(px(8.))
                                        .gap(px(8.))
                                        .justify_between()
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .when(selected, |s| s.bg(t.c("bg-selected")))
                                        .hover(|s| s.bg(t.c("bg-hover")))
                                        .text_size(px(12.5))
                                        .text_color(t.c("shell-ink"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(form) =
                                                this.live_market.views.forms.get_mut(&fid_opt)
                                            {
                                                form.touched.insert(
                                                    fk_opt.clone(),
                                                    FormValue::Text(val_opt.clone()),
                                                );
                                                form.open_choice_key = None;
                                                cx.notify();
                                            }
                                        }))
                                        .child(opt.label.clone())
                                        .when(selected, |s| {
                                            s.child(icon("Tick02Icon", 13., t.c("control-on")))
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
                    let mut group = row().w_full().flex_wrap().gap(px(8.));
                    for opt in options {
                        let checked = chosen.contains(&opt.value);
                        let fid_c = form_id.to_owned();
                        let fk_c = key.clone();
                        let opt_val = opt.value.clone();
                        let order: Vec<String> = options.iter().map(|o| o.value.clone()).collect();
                        let chosen_clone = chosen.clone();
                        group = group.child(
                            row()
                                .id(SharedString::from(format!(
                                    "pv-mopt-{form_id}-{key}-{}",
                                    opt.value
                                )))
                                .h(px(28.))
                                .px(px(10.))
                                .gap(px(6.))
                                .rounded(px(7.))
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
                                .text_size(px(12.5))
                                .text_color(if checked {
                                    t.c("control-on")
                                } else {
                                    t.c("shell-ink")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(form) = this.live_market.views.forms.get_mut(&fid_c)
                                    {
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
                                    }
                                }))
                                .when(checked, |s| {
                                    s.child(icon("Tick02Icon", 12., t.c("control-on")))
                                })
                                .child(opt.label.clone()),
                        );
                    }
                    col()
                        .w_full()
                        .px(px(16.))
                        .py(px(12.))
                        .gap(px(8.))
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

                    let make_step_btn = |delta: f64, id_suffix: &'static str, lbl: &'static str| {
                        let fid_s = form_id.to_owned();
                        let fk_s = key.clone();
                        let ent_s = ent.cloned();
                        row()
                            .id(SharedString::from(format!(
                                "pv-num-{form_id}-{key}-{id_suffix}"
                            )))
                            .w(px(28.))
                            .h(px(30.))
                            .justify_center()
                            .rounded(px(6.))
                            .bg(t.c("bg-subtle"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .text_size(px(13.))
                            .text_color(t.c("shell-ink"))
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
                                if let Some(form) = this.live_market.views.forms.get_mut(&fid_s) {
                                    form.syncing = true;
                                    form.typed_numbers.insert(fk_s.clone(), text.clone());
                                    form.touched
                                        .insert(fk_s.clone(), FormValue::Number(Some(next)));
                                    if let Some(e) = &ent_s {
                                        e.update(cx, |s, cx| s.set_value(text, window, cx));
                                    }
                                    form.syncing = false;
                                    cx.notify();
                                }
                            }))
                            .child(lbl)
                    };

                    col()
                        .w_full()
                        .px(px(16.))
                        .py(px(12.))
                        .gap(px(6.))
                        .child(
                            row()
                                .w_full()
                                .justify_between()
                                .flex_wrap()
                                .gap(px(12.))
                                .child(label_col)
                                .child(
                                    row()
                                        .gap(px(6.))
                                        .child(make_step_btn(-1., "dec", "-"))
                                        .when_some(ent, |el, st| {
                                            el.child(
                                                div()
                                                    .w(px(110.))
                                                    .child(kettu_input(st, None, false, 30., t)),
                                            )
                                        })
                                        .child(make_step_btn(1., "inc", "+"))
                                        .when_some(unit.as_ref(), |el, u| {
                                            el.child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(u.clone()),
                                            )
                                        }),
                                ),
                        )
                        .when_some(problem, |el, p| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("tone-red"))
                                    .child(form_problem_text(p, field, t)),
                            )
                        })
                }
                PluginFormField::Text { lines, .. } if lines.unwrap_or(1) > 1 => {
                    let h = ((lines.unwrap_or(4).clamp(2, 10) as f32) * 20. + 24.).max(72.);
                    col()
                        .w_full()
                        .px(px(16.))
                        .py(px(12.))
                        .gap(px(8.))
                        .child(label_col)
                        .when_some(textareas.get(&key), |el, st| {
                            el.child(kettu_textarea(st, h, false, t))
                        })
                        .when_some(problem, |el, p| {
                            el.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(t.c("tone-red"))
                                    .child(form_problem_text(p, field, t)),
                            )
                        })
                }
                PluginFormField::Text { .. }
                | PluginFormField::Secret { .. }
                | PluginFormField::Url { .. } => col()
                    .w_full()
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(8.))
                    .child(label_col)
                    .when_some(inputs.get(&key), |el, st| {
                        el.child(div().w_full().child(kettu_input(st, None, false, 32., t)))
                    })
                    .when_some(problem, |el, p| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.c("tone-red"))
                                .child(form_problem_text(p, field, t)),
                        )
                    }),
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

        let extra = ActionExtra {
            block: block_id.map(str::to_owned),
            row: None,
            values: Some(values_json),
            reset_form_id: Some(form_id.to_owned()),
        };

        let submit_disabled = incomplete || submit.disabled || busy.is_some();
        let submit_running = busy.as_deref() == Some(busy_key(submit, &extra).as_str());
        let submit_variant = if submit.destructive {
            BtnVariant::Danger
        } else {
            BtnVariant::Primary
        };
        let submit_action = submit.clone();
        let submit_extra = extra.clone();

        let mut foot = row().w_full().flex_wrap().gap(px(8.)).child(
            button_base(
                SharedString::from(format!("pv-submit-{form_id}-{}", submit.id)),
                if submit_running {
                    t.tr("Running…", "执行中…").to_owned()
                } else {
                    submit.label.clone()
                },
                view_icon_name(submit.icon.as_deref()),
                submit_variant,
                BtnSize::Sm,
                t,
            )
            .when(submit_disabled, |el| el.opacity(0.5))
            .when(!submit_disabled, |el| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    this.trigger_plugin_view_action(
                        submit_action.clone(),
                        submit_extra.clone(),
                        window,
                        cx,
                    );
                }))
            }),
        );

        for act in actions {
            foot = foot.child(self.render_plugin_action_button(
                &format!("form-{form_id}"),
                act,
                extra.clone(),
                cx,
            ));
        }

        col()
            .w_full()
            .gap(px(12.))
            .when_some(title, |el, heading| {
                el.child(
                    div()
                        .text_size(px(14.))
                        .font_weight(text_medium(heading))
                        .text_color(t.c("shell-ink"))
                        .child(heading.to_owned()),
                )
            })
            .child(fields_card)
            .child(foot)
    }
}
