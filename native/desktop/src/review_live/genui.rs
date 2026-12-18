use std::collections::HashMap;

use gpui::{
    App, Context, Div, Entity, FontWeight, InteractiveElement as _, MouseButton,
    ParentElement as _, Role, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::input::InputState;
use serde::Deserialize;
use serde_json::{Map, Number, Value};

use crate::{
    Workbench,
    ui::{Theme, col, icon, row},
};

use super::view::{RenderOpts, note_editor};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiMode {
    Spec,
    Html,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiInteraction {
    Passive,
    Blocking,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiFieldKind {
    Switch,
    Select,
    Segmented,
    RadioGroup,
    CheckboxGroup,
    TextInput,
    NumberInput,
    Slider,
    DatePicker,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct GenUiOption {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum GenUiValue {
    Bool(bool),
    Number(Number),
    String(String),
    List(Vec<String>),
    Null,
}

impl GenUiValue {
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Bool(b) => Value::Bool(*b),
            Self::Number(n) => Value::Number(n.clone()),
            Self::String(s) => Value::String(s.clone()),
            Self::List(items) => Value::Array(items.iter().cloned().map(Value::String).collect()),
            Self::Null => Value::Null,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiField {
    pub key: String,
    pub kind: GenUiFieldKind,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub options: Vec<GenUiOption>,
    #[serde(default)]
    pub min: Option<Number>,
    #[serde(default)]
    pub max: Option<Number>,
    #[serde(default)]
    pub step: Option<Number>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub max_length: Option<usize>,
    pub value: GenUiValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GenUiButtonVariant {
    Primary,
    Subtle,
    Ghost,
    Danger,
    #[serde(other)]
    SubtleFallback,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiSubmitAction {
    pub action_id: String,
    pub label: String,
    #[serde(default = "default_variant")]
    pub variant: GenUiButtonVariant,
    #[serde(default)]
    pub disabled: bool,
}

fn default_variant() -> GenUiButtonVariant {
    GenUiButtonVariant::Primary
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GenUiCard {
    pub mode: GenUiMode,
    pub interaction: GenUiInteraction,
    #[serde(default)]
    pub fields: Vec<GenUiField>,
    #[serde(default)]
    pub submit_actions: Vec<GenUiSubmitAction>,
    #[serde(default)]
    pub can_save: bool,
    #[serde(default)]
    pub blocked_reasons: Vec<String>,
}

pub(crate) struct GenUiDraft {
    pub digest: String,
    pub values: HashMap<String, GenUiValue>,
    pub inputs: HashMap<String, Entity<InputState>>,
    pub dirty: bool,
}

pub(crate) fn effective_value(field: &GenUiField, draft: Option<&GenUiDraft>) -> GenUiValue {
    draft
        .and_then(|d| d.values.get(&field.key))
        .cloned()
        .unwrap_or_else(|| field.value.clone())
}

pub(crate) fn toggle_list_value(current: &GenUiValue, item: &str) -> Vec<String> {
    let mut list = match current {
        GenUiValue::List(items) => items.clone(),
        _ => Vec::new(),
    };
    if let Some(pos) = list.iter().position(|v| v == item) {
        list.remove(pos);
    } else {
        list.push(item.to_owned());
    }
    list
}

pub(crate) fn step_number(field: &GenUiField, current: &GenUiValue, delta: i8) -> Option<Number> {
    let cur = match current {
        GenUiValue::Number(n) => n.as_f64()?,
        _ => field.min.as_ref().and_then(Number::as_f64).unwrap_or(0.0),
    };
    let step = field
        .step
        .as_ref()
        .and_then(Number::as_f64)
        .filter(|s| *s > 0.0 && s.is_finite())
        .unwrap_or(1.0);
    let mut next = cur + step * f64::from(delta);
    if let Some(min) = field.min.as_ref().and_then(Number::as_f64) {
        next = next.max(min);
    }
    if let Some(max) = field.max.as_ref().and_then(Number::as_f64) {
        next = next.min(max);
    }
    if !next.is_finite() {
        return None;
    }
    let is_int_step = (step - step.round()).abs() < 1e-9 && (next - next.round()).abs() < 1e-9;
    if is_int_step {
        Some(Number::from(next.round() as i64))
    } else {
        let rounded = (next * 1_000.0).round() / 1_000.0;
        Number::from_f64(rounded)
    }
}

pub(crate) fn format_field_answer(field: &GenUiField, value: &GenUiValue, zh: bool) -> String {
    match value {
        GenUiValue::Bool(b) => {
            if *b {
                if zh { "开" } else { "On" }.to_owned()
            } else if zh {
                "关".to_owned()
            } else {
                "Off".to_owned()
            }
        }
        GenUiValue::Number(n) => match field.unit.as_deref() {
            Some(u) if !u.is_empty() => format!("{n} {u}"),
            _ => n.to_string(),
        },
        GenUiValue::String(s) => {
            if let Some(opt) = field.options.iter().find(|o| o.value == *s) {
                opt.label.clone()
            } else if s.trim().is_empty() {
                if zh { "（空）" } else { "(empty)" }.to_owned()
            } else {
                s.clone()
            }
        }
        GenUiValue::List(items) => {
            if items.is_empty() {
                return if zh { "（无）" } else { "(none)" }.to_owned();
            }
            items
                .iter()
                .map(|val| {
                    field
                        .options
                        .iter()
                        .find(|o| o.value == *val)
                        .map_or(val.as_str(), |o| o.label.as_str())
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
        GenUiValue::Null => if zh { "（空）" } else { "(empty)" }.to_owned(),
    }
}

pub(super) fn interaction_hint(card: &GenUiCard, t: Theme) -> Option<&'static str> {
    match (card.mode, card.interaction) {
        (GenUiMode::Html, GenUiInteraction::Blocking) => Some(t.tr(
            "HTML preview is disabled here — review the plain fallback above or dismiss to continue.",
            "当前视图已禁用 HTML 执行 — 请阅读上方纯文本回退内容或关闭以继续。",
        )),
        (GenUiMode::Html, GenUiInteraction::Passive | GenUiInteraction::Unknown) => Some(t.tr(
            "HTML preview is disabled here — showing plain fallback text only.",
            "当前视图已禁用 HTML 执行 — 仅展示纯文本回退摘要。",
        )),
        (GenUiMode::Spec, GenUiInteraction::Blocking) if card.blocked_reasons.is_empty() => {
            Some(t.tr(
                "Waiting for your answer — values will be shown for confirmation before sending.",
                "正在等待你的应答 — 发送给智能体前将展示实际答案并再次确认。",
            ))
        }
        (GenUiMode::Spec, GenUiInteraction::Passive) if card.blocked_reasons.is_empty() => {
            Some(t.tr(
                "Interactive card — save draft locally or submit explicitly when ready.",
                "可交互卡片 — 可随时保存草稿或在就绪时显式提交。",
            ))
        }
        (GenUiMode::Spec, _) | (GenUiMode::Unknown, _) => None,
    }
}

pub(crate) fn collect_state_map(
    fields: &[GenUiField],
    draft: Option<&GenUiDraft>,
    cx: &App,
) -> Result<Map<String, Value>, &'static str> {
    let mut map = Map::new();
    for field in fields {
        let val = if let Some(input) = draft.and_then(|d| d.inputs.get(&field.key)) {
            let state = input.read(cx);
            if state.is_composing() {
                return Err("composing");
            }
            let raw = state.value().to_string();
            if let Some(max_len) = field.max_length
                && raw.chars().count() > max_len
            {
                return Err("text_too_long");
            }
            GenUiValue::String(raw)
        } else {
            effective_value(field, draft)
        };
        map.insert(field.key.clone(), val.to_json());
    }
    Ok(map)
}

pub(crate) fn collect_answer_summary(
    fields: &[GenUiField],
    draft: Option<&GenUiDraft>,
    zh: bool,
    cx: &App,
) -> Result<Vec<(String, String)>, &'static str> {
    let mut out = Vec::new();
    for field in fields {
        let val = if let Some(input) = draft.and_then(|d| d.inputs.get(&field.key)) {
            let state = input.read(cx);
            if state.is_composing() {
                return Err("composing");
            }
            let raw = state.value().to_string();
            if let Some(max_len) = field.max_length
                && raw.chars().count() > max_len
            {
                return Err("text_too_long");
            }
            GenUiValue::String(raw)
        } else {
            effective_value(field, draft)
        };
        out.push((field.label.clone(), format_field_answer(field, &val, zh)));
    }
    Ok(out)
}

pub(super) fn render_fields(
    genui: &GenUiCard,
    digest: &str,
    draft: Option<&GenUiDraft>,
    interactive: bool,
    opts: &RenderOpts<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = opts.t;
    let mut container = col()
        .w_full()
        .min_w_0()
        .rounded(px(7.0))
        .bg(t.c("bg-code-block"))
        .border_1()
        .border_color(t.c("border-subtle"))
        .px(px(10.0))
        .py(px(9.0))
        .gap(px(9.0));

    if interactive && draft.is_some_and(|d| d.dirty) {
        container = container.child(
            row().w_full().justify_end().child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(t.c("control-on-tint"))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.c("control-on"))
                    .child(t.tr("Unsaved edits", "有未保存修改")),
            ),
        );
    }

    for (f_idx, field) in genui.fields.iter().enumerate() {
        let cur = effective_value(field, draft);
        let base_key =
            ((opts.session_ix as u64) << 32) | ((opts.msg_ix as u64) << 12) | ((f_idx as u64) << 5);
        let session_ix = opts.session_ix;
        let anchor = opts.anchor.map(str::to_owned);
        let digest_owned = digest.to_owned();
        let field_key = field.key.clone();

        let mut field_col = col().w_full().min_w_0().gap(px(4.0)).child(
            row()
                .w_full()
                .min_w_0()
                .justify_between()
                .gap(px(8.0))
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("thread-ink"))
                        .child(field.label.clone()),
                )
                .when(field.kind == GenUiFieldKind::Switch, |d| {
                    let on = matches!(cur, GenUiValue::Bool(true));
                    let next = GenUiValue::Bool(!on);
                    let state_label = if on {
                        t.tr("On", "开")
                    } else {
                        t.tr("Off", "关")
                    };
                    let sw_anchor = anchor.clone();
                    let sw_digest = digest_owned.clone();
                    let sw_key = field_key.clone();
                    d.child(
                        row()
                            .id(("rv-g-sw", base_key))
                            .role(Role::Button)
                            .aria_label(format!("{}: {state_label}", field.label))
                            .h(px(24.0))
                            .px(px(9.0))
                            .rounded(px(999.0))
                            .bg(if on {
                                t.c("control-on")
                            } else {
                                t.c("bg-subtle")
                            })
                            .border_1()
                            .border_color(if on {
                                t.c("control-on")
                            } else {
                                t.c("border-default")
                            })
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if on {
                                t.c("primary-foreground")
                            } else {
                                t.c("text-secondary")
                            })
                            .when(interactive, |b| {
                                b.cursor_pointer()
                                    .when(opts.focused, |f| {
                                        f.focusable().tab_stop(true).focus_visible(|s| {
                                            s.border_color(t.c("focus-ring-color"))
                                        })
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(a) = sw_anchor.clone() {
                                            this.set_genui_value(
                                                session_ix,
                                                a,
                                                sw_digest.clone(),
                                                sw_key.clone(),
                                                next.clone(),
                                                cx,
                                            );
                                        }
                                    }))
                            })
                            .child(state_label),
                    )
                }),
        );

        if let Some(desc) = field.description.as_ref().filter(|s| !s.is_empty()) {
            field_col = field_col.child(
                div()
                    .min_w_0()
                    .text_size(px(t.ui - 1.5))
                    .text_color(t.c("thread-muted"))
                    .child(desc.clone()),
            );
        }

        match field.kind {
            GenUiFieldKind::Switch => {}

            GenUiFieldKind::Select
            | GenUiFieldKind::Segmented
            | GenUiFieldKind::RadioGroup
            | GenUiFieldKind::CheckboxGroup => {
                let is_multi = field.kind == GenUiFieldKind::CheckboxGroup;
                let mut chips = row().w_full().min_w_0().flex_wrap().gap(px(6.0));
                for (o_idx, opt) in field.options.iter().enumerate() {
                    let selected = if is_multi {
                        matches!(&cur, GenUiValue::List(items) if items.iter().any(|v| v == &opt.value))
                    } else {
                        matches!(&cur, GenUiValue::String(s) if s == &opt.value)
                    };
                    let chip_anchor = anchor.clone();
                    let chip_digest = digest_owned.clone();
                    let chip_key = field_key.clone();
                    let opt_val = opt.value.clone();
                    let cur_clone = cur.clone();
                    chips = chips.child(
                        row()
                            .id(("rv-g-opt", base_key + o_idx as u64 + 1))
                            .role(Role::Button)
                            .aria_label(opt.label.clone())
                            .gap(px(4.0))
                            .min_h(px(26.0))
                            .px(px(9.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(if selected {
                                t.c("control-on-tint")
                            } else {
                                t.c("bg-surface")
                            })
                            .border_1()
                            .border_color(if selected {
                                t.c("control-on")
                            } else {
                                t.c("border-default")
                            })
                            .text_size(px(t.ui - 1.0))
                            .text_color(if selected {
                                t.c("control-on")
                            } else {
                                t.c("text-primary")
                            })
                            .when(interactive, |b| {
                                b.cursor_pointer()
                                    .when(opts.focused, |f| {
                                        f.focusable().tab_stop(true).focus_visible(|s| {
                                            s.border_color(t.c("focus-ring-color"))
                                        })
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let Some(a) = chip_anchor.clone() else {
                                            return;
                                        };
                                        let next = if is_multi {
                                            GenUiValue::List(toggle_list_value(
                                                &cur_clone, &opt_val,
                                            ))
                                        } else {
                                            GenUiValue::String(opt_val.clone())
                                        };
                                        this.set_genui_value(
                                            session_ix,
                                            a,
                                            chip_digest.clone(),
                                            chip_key.clone(),
                                            next,
                                            cx,
                                        );
                                    }))
                            })
                            .when(selected, |d| {
                                d.child(icon("Tick02Icon", 12.0, t.c("control-on")))
                            })
                            .child(opt.label.clone())
                            .when_some(
                                opt.description.as_ref().filter(|s| !s.is_empty()),
                                |d, desc| {
                                    d.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("thread-muted"))
                                            .child(format!("· {desc}")),
                                    )
                                },
                            ),
                    );
                }
                field_col = field_col.child(chips);
            }

            GenUiFieldKind::Slider | GenUiFieldKind::NumberInput => {
                let dec_val = step_number(field, &cur, -1);
                let inc_val = step_number(field, &cur, 1);
                let dec_anchor = anchor.clone();
                let inc_anchor = anchor.clone();
                let dec_digest = digest_owned.clone();
                let inc_digest = digest_owned.clone();
                let dec_key = field_key.clone();
                let inc_key = field_key.clone();
                let display = format_field_answer(field, &cur, t.zh);
                let range_hint = match (field.min.as_ref(), field.max.as_ref()) {
                    (Some(lo), Some(hi)) => Some(format!("{lo}..{hi}")),
                    (Some(lo), None) => Some(format!("≥ {lo}")),
                    (None, Some(hi)) => Some(format!("≤ {hi}")),
                    (None, None) => None,
                };

                field_col = field_col.child(
                    row()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .gap(px(6.0))
                        .items_center()
                        .child(
                            row()
                                .id(("rv-g-dec", base_key))
                                .role(Role::Button)
                                .aria_label(t.tr("Decrease", "减少"))
                                .justify_center()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .text_size(px(13.0))
                                .text_color(t.c("text-primary"))
                                .when(interactive && dec_val.is_some(), |b| {
                                    b.cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let (Some(a), Some(num)) =
                                                (dec_anchor.clone(), dec_val.clone())
                                            {
                                                this.set_genui_value(
                                                    session_ix,
                                                    a,
                                                    dec_digest.clone(),
                                                    dec_key.clone(),
                                                    GenUiValue::Number(num),
                                                    cx,
                                                );
                                            }
                                        }))
                                })
                                .child("−"),
                        )
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(3.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-subtle"))
                                .font_family(opts.code_family)
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("text-primary"))
                                .child(display),
                        )
                        .child(
                            row()
                                .id(("rv-g-inc", base_key))
                                .role(Role::Button)
                                .aria_label(t.tr("Increase", "增加"))
                                .justify_center()
                                .size(px(26.0))
                                .rounded(px(6.0))
                                .bg(t.c("bg-surface"))
                                .border_1()
                                .border_color(t.c("border-default"))
                                .text_size(px(13.0))
                                .text_color(t.c("text-primary"))
                                .when(interactive && inc_val.is_some(), |b| {
                                    b.cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                            window.prevent_default();
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let (Some(a), Some(num)) =
                                                (inc_anchor.clone(), inc_val.clone())
                                            {
                                                this.set_genui_value(
                                                    session_ix,
                                                    a,
                                                    inc_digest.clone(),
                                                    inc_key.clone(),
                                                    GenUiValue::Number(num),
                                                    cx,
                                                );
                                            }
                                        }))
                                })
                                .child("+"),
                        )
                        .when_some(range_hint, |d, hint| {
                            d.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.c("thread-muted"))
                                    .child(hint),
                            )
                        }),
                );
            }

            GenUiFieldKind::TextInput | GenUiFieldKind::DatePicker => {
                if let Some(input) = draft.and_then(|d| d.inputs.get(&field.key)) {
                    let aria = if field.kind == GenUiFieldKind::DatePicker {
                        t.tr("Date (YYYY-MM-DD)", "日期 (YYYY-MM-DD)")
                    } else {
                        t.tr("Text value", "文本内容")
                    };
                    field_col = field_col.child(note_editor(input, aria, opts.focused, t));
                } else {
                    let shown = match &cur {
                        GenUiValue::String(s) if !s.is_empty() => s.clone(),
                        _ => field.placeholder.clone().unwrap_or_else(|| {
                            if field.kind == GenUiFieldKind::DatePicker {
                                "YYYY-MM-DD".into()
                            } else {
                                t.tr("Click to edit…", "点击编辑…").into()
                            }
                        }),
                    };
                    let initial = match &cur {
                        GenUiValue::String(s) => s.clone(),
                        _ => String::new(),
                    };
                    let placeholder = field.placeholder.clone().unwrap_or_else(|| {
                        if field.kind == GenUiFieldKind::DatePicker {
                            "YYYY-MM-DD".into()
                        } else {
                            t.tr("Enter value…", "输入内容…").into()
                        }
                    });
                    let ed_anchor = anchor.clone();
                    let ed_digest = digest_owned.clone();
                    let ed_key = field_key.clone();
                    field_col = field_col.child(
                        row()
                            .id(("rv-g-txt", base_key))
                            .role(Role::Button)
                            .aria_label(field.label.clone())
                            .w_full()
                            .min_w_0()
                            .justify_between()
                            .gap(px(8.0))
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(t.c("bg-surface"))
                            .border_1()
                            .border_color(t.c("border-default"))
                            .text_size(px(t.ui - 0.5))
                            .text_color(if initial.is_empty() {
                                t.c("thread-muted")
                            } else {
                                t.c("text-primary")
                            })
                            .when(interactive, |b| {
                                b.cursor_pointer()
                                    .hover(|s| s.border_color(t.c("border-strong")))
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(a) = ed_anchor.clone() {
                                            this.open_genui_text_input(
                                                super::GenUiTextEdit {
                                                    session_ix,
                                                    anchor: a,
                                                    digest: ed_digest.clone(),
                                                    key: ed_key.clone(),
                                                    initial: initial.clone(),
                                                    placeholder: placeholder.clone(),
                                                },
                                                window,
                                                cx,
                                            );
                                        }
                                    }))
                            })
                            .child(div().flex_1().min_w_0().truncate().child(shown))
                            .when(interactive, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.0))
                                        .text_color(t.c("control-on"))
                                        .child(t.tr("Edit", "编辑")),
                                )
                            }),
                    );
                }
            }

            GenUiFieldKind::Unknown => {}
        }

        container = container.child(field_col);
    }

    container
}
