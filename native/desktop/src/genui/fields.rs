use super::{Event, Host, RenderOpts, choices, model::*};
use crate::ui::{col, icon, note_editor, openui::palette_for, row, test_target};
use gpui::{Context, Div, FontWeight, MouseButton, Role, div, prelude::*, px};
use gpui_intelligent_ui::Switch;

pub(super) fn render_info_rows(
    genui: &GenUiCard,
    scope: &[GenUiTabScope],
    pending: bool,
    narrow: bool,
    opts: &RenderOpts,
) -> Option<Div> {
    let matched: Vec<&GenUiInfoRow> = genui
        .info_rows
        .iter()
        .filter(|r| r.tab_scope.as_slice() == scope)
        .collect();
    if matched.is_empty() {
        return None;
    }
    let t = opts.t;
    let mut rows_box = col()
        .w_full()
        .min_w_0()
        .rounded(px(7.0))
        .bg(if pending {
            t.c("bg-code-block")
        } else {
            t.c("bg-surface")
        })
        .border_1()
        .border_color(t.c("border-subtle"))
        .px(px(10.0))
        .py(px(8.0))
        .gap(px(6.0));

    for r in matched {
        let value_el = row().min_w_0().child(
            div()
                .min_w_0()
                .text_color(t.c("text-primary"))
                .when(r.mono, |d| d.font_family(opts.code_family))
                .child(r.value.clone()),
        );
        let item_row = if narrow {
            col()
                .w_full()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(t.ui - 1.5))
                        .text_color(t.c("thread-muted"))
                        .child(r.label.clone()),
                )
                .child(div().min_w_0().text_size(px(t.ui - 0.5)).child(value_el))
        } else {
            row()
                .w_full()
                .min_w_0()
                .gap(px(10.0))
                .items_start()
                .child(
                    div()
                        .w(px(132.0))
                        .flex_none()
                        .text_size(px(t.ui - 1.0))
                        .text_color(t.c("thread-muted"))
                        .child(r.label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(t.ui - 0.5))
                        .child(value_el),
                )
        };
        rows_box = rows_box.child(item_row);
        if let Some(row_warn) = r.warning.as_ref() {
            rows_box = rows_box.child(
                row()
                    .w_full()
                    .min_w_0()
                    .gap(px(5.0))
                    .pl(px(if narrow { 0.0 } else { 142.0 }))
                    .items_center()
                    .child(icon("Alert02Icon", 12.0, t.c("attention")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("attention"))
                            .child(row_warn.clone()),
                    ),
            );
        }
    }

    Some(rows_box)
}

pub(super) fn render_fields(
    genui: &GenUiCard,
    draft: Option<&GenUiDraft>,
    interactive: bool,
    scope: &[GenUiTabScope],
    opts: &RenderOpts,
    cx: &mut Context<impl Host>,
) -> Option<Div> {
    if !genui.fields.iter().any(|f| f.tab_scope.as_slice() == scope) {
        return None;
    }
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

    let mut matches = genui
        .fields
        .iter()
        .enumerate()
        .filter(|(_, f)| f.tab_scope.as_slice() == scope)
        .peekable();
    while let Some((f_idx, field)) = matches.next() {
        if field.kind == GenUiFieldKind::Switch {
            let target = opts.target.clone();
            let (session, anchor) = target.view_key();
            let key = field.key.clone();
            let checked = matches!(effective_value(field, draft), GenUiValue::Bool(true));
            let switch = Switch::new(
                format!("genui-switch-{session}-{anchor}-{key}"),
                field.label.clone(),
                checked,
            )
            .description(field.description.clone().unwrap_or_default())
            .disabled(!interactive)
            .with_palette(palette_for(t))
            .on_change(cx.listener(move |this, next: &bool, window, cx| {
                this.on_genui(
                    &target,
                    Event::Change {
                        key: key.clone(),
                        value: GenUiValue::Bool(*next),
                    },
                    window,
                    cx,
                );
            }));
            container = container.child(
                test_target(div().w_full().min_w_0(), "genui-switch")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(switch),
            );
            continue;
        }
        if choices::supported(field.kind) {
            let mut group = vec![field.clone()];
            while let Some((_, next)) = matches.next_if(|(_, f)| choices::supported(f.kind)) {
                group.push(next.clone());
            }
            for item in &mut group {
                item.value = effective_value(item, draft);
            }
            container = container.child(choices::Choices::new(f_idx, group, opts, interactive, cx));
            continue;
        }
        let cur = effective_value(field, draft);
        let base_key = ((opts.target.session_ix as u64) << 32)
            | ((opts.target.msg_ix as u64) << 12)
            | ((f_idx as u64) << 5);
        let field_key = field.key.clone();
        let mut field_col = col().w_full().min_w_0().gap(px(4.0)).child(
            div()
                .min_w_0()
                .text_size(px(t.ui - 0.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("thread-ink"))
                .child(field.label.clone()),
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
            GenUiFieldKind::Switch
            | GenUiFieldKind::Select
            | GenUiFieldKind::Segmented
            | GenUiFieldKind::RadioGroup
            | GenUiFieldKind::CheckboxGroup => unreachable!("handled above"),
            GenUiFieldKind::Slider | GenUiFieldKind::NumberInput => {
                let dec_val = step_number(field, &cur, -1);
                let inc_val = step_number(field, &cur, 1);
                let dec_target = opts.target.clone();
                let inc_target = opts.target.clone();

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
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            if let Some(num) = dec_val.clone() {
                                                this.on_genui(
                                                    &dec_target,
                                                    Event::Change {
                                                        key: dec_key.clone(),
                                                        value: GenUiValue::Number(num),
                                                    },
                                                    window,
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
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            if let Some(num) = inc_val.clone() {
                                                this.on_genui(
                                                    &inc_target,
                                                    Event::Change {
                                                        key: inc_key.clone(),
                                                        value: GenUiValue::Number(num),
                                                    },
                                                    window,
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
                    let ed_target = opts.target.clone();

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
                                        this.on_genui(
                                            &ed_target,
                                            Event::Edit {
                                                key: ed_key.clone(),
                                                initial: initial.clone(),
                                                placeholder: placeholder.clone(),
                                            },
                                            window,
                                            cx,
                                        );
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

    Some(container)
}
