use super::CardContext;
use crate::{
    Workbench,
    host::review::{Card, ChoiceAction, FieldKind, FormAction, FormTarget, Outcome, Question},
    keys::matches_binding,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, Entity, FontWeight, MouseButton, Role, div, prelude::*, px};
use gpui_component::input::{Input, InputState};

fn editor(input: &Entity<InputState>, label: String, focused: bool, t: Theme) -> Div {
    div()
        .w_full()
        .min_w_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        // Leave character input to the platform. Only isolate thread shortcuts.
        .on_key_down(|event, _, cx| {
            let key = &event.keystroke;
            if key.is_ime_in_progress() {
                return;
            }
            if matches!(key.key.as_str(), "pageup" | "pagedown" | "escape")
                || ["Mod+A", "Mod+C", "Mod+Home", "Mod+End"]
                    .iter()
                    .any(|binding| matches_binding(key, binding))
            {
                cx.stop_propagation();
            }
        })
        .child(
            Input::new(input)
                .aria_label(label)
                .disabled(!focused)
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("text-primary")),
        )
}

pub(super) fn options(
    card: Card<'_>,
    session: usize,
    index: usize,
    focused: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let mut body = col().w_full().min_w_0().gap(px(4.)).px(px(14.)).pb(px(8.));
    let review = card.review;
    if !review.can_answer() || !review.options.iter().any(|opt| review.selectable(opt)) {
        return body
            .text_color(t.c("thread-muted"))
            .text_size(px(t.ui - 1.))
            .child(t.tr(
                "This request cannot be answered here. Stop the turn to dismiss it.",
                "此处暂不支持这项请求。可停止本轮对话以关闭请求。",
            ));
    }
    if card.sending {
        return body
            .text_color(t.c("thread-muted"))
            .child(t.tr("Sending response…", "正在提交答复…"));
    }
    let selected = card.selected.and_then(|i| review.options.get(i));
    let show = selected.is_some()
        || review.options.len() > 2
        || review.question.is_some()
        || review.default_index(true).is_none()
        || review.default_index(false).is_none();
    if !show {
        return div();
    }
    let header = selected
        .map(|s| s.name.clone())
        .unwrap_or_else(|| t.tr("Response options", "答复选项").to_owned());
    let target = review.clone();
    body = body.child(
        row()
            .id(("review-options", index))
            .role(Role::Button)
            .aria_label(header.clone())
            .aria_expanded(card.expanded)
            .min_w_0()
            .min_h(px(28.))
            .rounded(px(6.))
            .px(px(6.))
            .gap(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .text_size(px(t.ui - 1.))
            .text_color(if selected.is_some() {
                t.c("text-primary")
            } else {
                t.c("thread-muted")
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if focused {
                    this.change_choice(session, index, &target, ChoiceAction::Toggle, window, cx);
                }
            }))
            .child(crate::ui::chevron(
                ("review-options-chev", index),
                card.expanded,
                13.,
                t.c("thread-muted"),
                t,
            ))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .when(review.binding.is_none(), |s| s.truncate())
                    .child(header),
            ),
    );
    if !card.expanded {
        if review.binding.is_some()
            && let Some(description) = selected.and_then(|o| o.description.as_ref())
        {
            body = body.child(
                div()
                    .px(px(6.))
                    .text_color(t.c("thread-muted"))
                    .child(description.clone()),
            );
        }
        if let Some(input) = card.note() {
            body = body.child(editor(
                input,
                t.tr("Optional note", "可选备注").into(),
                focused,
                t,
            ));
        }
        return body;
    }
    for (n, option) in review.options.iter().enumerate() {
        let available = review.selectable(option);
        let is_selected = card.selected == Some(n);
        let target = review.clone();
        let mut hints = Vec::new();
        if let Some(description) = &option.description {
            hints.push(description.as_str());
        }
        if review.binding.is_some() {
            match option.kind {
                Outcome::AllowAlways => hints.push(t.tr("Always allow", "始终允许")),
                Outcome::RejectAlways => hints.push(t.tr("Always deny", "始终拒绝")),
                _ => {}
            }
        }
        if option.preferred && review.binding.is_some() {
            hints.push(t.tr("Suggested", "建议选项"));
        }
        if option.note {
            hints.push(if available {
                t.tr("Optional note", "可附备注")
            } else {
                t.tr("Requires a note", "需要填写备注")
            });
        }
        let description = (!hints.is_empty()).then(|| hints.join(" · "));
        body = body.child(
            row()
                .id(("review-choice", n))
                .role(Role::Button)
                .aria_label(option.name.clone())
                .min_w_0()
                .w_full()
                .gap(px(8.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .when(is_selected, |s| s.bg(t.c("control-on-tint")))
                .when(!available, |s| s.opacity(0.5))
                .when(available, |s| {
                    s.cursor_pointer().hover(|s| s.bg(t.c("bg-hover")))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if focused && available {
                        this.change_choice(
                            session,
                            index,
                            &target,
                            ChoiceAction::Activate(n),
                            window,
                            cx,
                        );
                    }
                }))
                .child(
                    row()
                        .justify_center()
                        .w(px(18.))
                        .h(px(18.))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .bg(t.c("bg-selected"))
                        .text_size(px(11.))
                        .text_color(t.c("thread-muted"))
                        .child(if n < 9 {
                            (n + 1).to_string()
                        } else {
                            String::new()
                        }),
                )
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(t.ui))
                        .line_height(px(18.))
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(option.name.clone()),
                        )
                        .when_some(description, |s, d| {
                            s.child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("thread-muted"))
                                    .child(d),
                            )
                        }),
                )
                .when(is_selected, |s| {
                    s.child(icon("Tick02Icon", 14., t.c("control-on")))
                }),
        );
    }
    body
}

struct Controls {
    target: FormTarget,
    focused: bool,
    t: Theme,
}

impl Controls {
    fn button(
        &self,
        id: (&'static str, usize),
        label: String,
        action: FormAction,
        selected: bool,
        cx: &mut Context<Workbench>,
    ) -> gpui::Stateful<Div> {
        let t = self.t;
        let target = self.target.clone();
        let focused = self.focused;
        let submit = matches!(action, FormAction::Submit);
        let decline = matches!(action, FormAction::Decline);
        let fg = if submit {
            "primary-foreground"
        } else if decline {
            "danger"
        } else {
            "text-primary"
        };
        let button = row();
        #[cfg(feature = "visual-tests")]
        let button = button.on_children_prepainted(move |bounds, _, _| {
            if focused && let Some(label) = bounds.last() {
                crate::visual_tests::record_form_control(id, label.center());
            }
        });
        button
            .id(id)
            .role(Role::Button)
            .aria_label(label.clone())
            .min_w_0()
            .max_w_full()
            .min_h(px(30.))
            .px(px(9.))
            .py(px(5.))
            .gap(px(7.))
            .rounded(px(7.))
            .border_1()
            .border_color(t.c(if selected {
                "control-on"
            } else {
                "border-subtle"
            }))
            .bg(t.c(if selected {
                "control-on-tint"
            } else if submit {
                "primary-from"
            } else {
                "bg-surface"
            }))
            .text_color(t.c(fg))
            .text_size(px(t.ui))
            .line_height(px(18.))
            .when(focused, |s| {
                s.focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.border_color(t.c("focus")))
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(t.c(if submit {
                            "primary-hover-from"
                        } else {
                            "bg-hover"
                        }))
                    })
                    .active(|s| s.opacity(0.88))
            })
            .when(!focused, |s| s.opacity(0.65))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                if focused && ev.click_count() <= 1 {
                    this.edit_review_form(&target, action, window, cx);
                }
            }))
            .when(selected, |s| {
                s.child(icon("Tick02Icon", 14., t.c("control-on")))
            })
            .child(div().min_w_0().child(label))
    }
}

fn hint(q: &Question, t: Theme) -> String {
    let Some(field) = q.field.as_ref() else {
        return if q.secret {
            t.tr("Private answer · hidden in review", "私密回答 · 核对时隐藏")
        } else if q.options.is_empty() {
            t.tr("Type your answer", "写下你的回答")
        } else if q.multi_select {
            if q.allows_text {
                t.tr(
                    "Pick any that apply, or type your own",
                    "选择所有适用的，或写下你自己的回答",
                )
            } else {
                t.tr("Pick any that apply", "选择所有适用的")
            }
        } else if q.allows_text {
            t.tr("Pick one, or type your own", "选一项，或写下你自己的回答")
        } else {
            t.tr("Pick one", "选一项")
        }
        .to_owned();
    };
    let kind = match field.kind {
        FieldKind::Text => t.tr("Text", "文本"),
        FieldKind::Email => t.tr("Email address", "电子邮箱"),
        FieldKind::Uri => t.tr("Web address", "网址"),
        FieldKind::Date => t.tr("Date (YYYY-MM-DD)", "日期 (YYYY-MM-DD)"),
        FieldKind::DateTime => t.tr("Date and time with offset", "带时区的日期和时间"),
        FieldKind::Integer => t.tr("Integer", "整数"),
        FieldKind::Number => t.tr("Number", "数值"),
        FieldKind::Boolean | FieldKind::Choice => t.tr("Select one", "单选"),
        FieldKind::Choices => t.tr("Select one or more", "可多选"),
    };
    let required = if field.required {
        t.tr("Required", "必填")
    } else {
        t.tr("Optional", "选填")
    };
    let mut hint = format!("{kind} · {required}");
    if let Some(min) = &field.min {
        hint.push_str(&format!(" · {} {min}", t.tr("Min", "最小")));
    }
    if let Some(max) = &field.max {
        hint.push_str(&format!(" · {} {max}", t.tr("Max", "最大")));
    }
    hint
}

fn variant(q: &Question, i: usize, t: Theme) -> String {
    if q.field
        .as_ref()
        .is_some_and(|field| field.kind == FieldKind::Boolean)
    {
        return if i == 0 {
            t.tr("Yes", "是")
        } else {
            t.tr("No", "否")
        }
        .to_owned();
    }
    q.options[i].label.clone()
}

pub(super) fn form(
    context: CardContext<'_>,
    card: Card<'_>,
    detail: &str,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        session_ix,
        msg_ix,
        focused,
        t,
        ..
    } = context;
    let review = card.review;
    let steps = card.steps(context.settings.guided_questions);
    let step = steps.step;
    let count = steps.count;
    let controls = Controls {
        target: FormTarget {
            session: session_ix,
            index: msg_ix,
            review: review.clone(),
            steps,
        },
        focused,
        t,
    };
    let mut body = col()
        .id(("review-form", msg_ix))
        .w_full()
        .min_w_0()
        .gap(px(7.))
        .p(px(12.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-default")))
        .text_size(px(t.ui))
        .line_height(px(19.))
        .text_color(t.c("text-primary"));
    let title = if let Some(server) = &review.form {
        format!("{server} · {}", t.tr("Form", "表单"))
    } else {
        format!("{agent}{}", t.tr(" asks", " 提问"))
    };
    body = body.child(div().font_weight(FontWeight::MEDIUM).child(title));
    if !detail.trim().is_empty() {
        body = body.child(
            div()
                .text_color(t.c("text-secondary"))
                .child(detail.to_owned()),
        );
    }
    if card.sending || !review.can_answer() {
        return div().child(body.child(if card.sending {
            t.tr("Sending response…", "正在提交答复…")
        } else {
            t.tr(
                "This form cannot be submitted here.",
                "此处暂不支持提交该表单。",
            )
        }));
    }
    if !steps.form && count > 1 {
        if focused && let Some(handle) = card.question_focus() {
            body = body.track_focus(&handle);
        }
        if steps.reviewing() && focused {
            let target = controls.target.clone();
            body = body.on_key_down(cx.listener(
                move |this, event: &gpui::KeyDownEvent, window, cx| {
                    let stroke = &event.keystroke;
                    if event.is_held
                        || crate::keys::is_ime_preedit(stroke)
                        || stroke.modifiers != gpui::Modifiers::default()
                    {
                        return;
                    }
                    if let Ok(digit @ 1..=9) = stroke.key.parse::<usize>()
                        && digit <= target.steps.count
                    {
                        cx.stop_propagation();
                        this.edit_review_form(&target, FormAction::Go(digit - 1), window, cx);
                    }
                },
            ));
        }
        let mut tabs = row()
            .id(("question-tabs", msg_ix))
            .w_full()
            .gap(px(4.))
            .overflow_x_scroll();
        for (i, question) in review.questions.iter().enumerate() {
            let label = if question.header.is_empty() {
                if t.zh {
                    format!("第 {} 个问题", i + 1)
                } else {
                    format!("Question {}", i + 1)
                }
            } else {
                question.header.clone()
            };
            tabs = tabs.child(
                controls
                    .button(("question-tab", i), label, FormAction::Go(i), step == i, cx)
                    .flex_shrink_0(),
            );
        }
        if steps.guided {
            tabs = tabs.child(
                controls
                    .button(
                        ("question-tab", count),
                        t.tr("Review", "汇总确认").into(),
                        FormAction::Go(count),
                        steps.reviewing(),
                        cx,
                    )
                    .flex_shrink_0(),
            );
        }
        body = body.child(tabs);
    }
    let mut actions = row()
        .w_full()
        .flex_wrap()
        .justify_end()
        .gap(px(6.))
        .pt(px(4.));
    if review.form_option(false).is_some() {
        actions = actions.child(controls.button(
            ("review-decline", step),
            t.tr("Decline", "拒绝").into(),
            FormAction::Decline,
            false,
            cx,
        ));
    }
    if (steps.form && step > 0) || steps.reviewing() {
        actions = actions.child(
            controls.button(
                ("review-back", step),
                if steps.form {
                    t.tr("Back", "上一步")
                } else {
                    t.tr("Back", "返回")
                }
                .into(),
                FormAction::Go(if steps.form {
                    step.saturating_sub(1)
                } else {
                    steps.resume
                }),
                false,
                cx,
            ),
        );
    }
    if let Some(q) = review.questions.get(step) {
        let draft = card.draft(step);
        body = body
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{} / {count}  {}", step + 1, q.header)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("thread-muted"))
                            .child(hint(q, t)),
                    ),
            )
            .when(!q.question.is_empty(), |s| s.child(q.question.clone()));
        for (i, option) in q.options.iter().enumerate() {
            let selected = draft.is_some_and(|d| d.choices.contains(&i));
            let label = variant(q, i, t);
            let text = match &option.description {
                Some(description) => format!("{label}\n{description}"),
                None => label,
            };
            body = body.child(
                controls
                    .button(("review-pick", i), text, FormAction::Pick(i), selected, cx)
                    .w_full(),
            );
        }
        if q.allows_text {
            if let Some(input) = draft.and_then(|d| d.input.as_ref()) {
                let label = if q.question.is_empty() {
                    &q.header
                } else {
                    &q.question
                };
                body = body.child(editor(input, label.clone(), focused, t));
            } else {
                actions = actions.child(
                    controls.button(
                        ("review-write", step),
                        if steps.form {
                            t.tr("Write an answer", "自行填写")
                        } else {
                            t.tr("Your own answer", "你自己的回答")
                        }
                        .into(),
                        FormAction::Write,
                        false,
                        cx,
                    ),
                );
            }
        }
        if steps.form && draft.is_some() {
            actions = actions.child(controls.button(
                ("review-clear", step),
                t.tr("Clear", "清空").into(),
                FormAction::Clear,
                false,
                cx,
            ));
        }
        let answered = draft.is_some_and(|draft| draft.given(cx));
        if steps.can_skip(answered) {
            actions = actions.child(controls.button(
                ("review-skip", step),
                t.tr("Skip", "跳过").into(),
                FormAction::Skip,
                false,
                cx,
            ));
        }
        if steps.can_submit(answered) {
            let any_answer = (0..count).any(|i| card.draft(i).is_some_and(|d| d.given(cx)));
            let submit = if any_answer || count == 1 {
                t.tr("Submit", "提交")
            } else {
                t.tr("Skip all", "全部跳过")
            };
            actions = actions.child(controls.button(
                ("review-submit", step),
                submit.into(),
                FormAction::Submit,
                false,
                cx,
            ));
        } else if !steps.finishes() && (steps.form || answered) {
            let next = if step + 1 == count {
                if steps.form {
                    t.tr("Review answers", "核对回答")
                } else {
                    t.tr("Review", "汇总确认")
                }
            } else if steps.form {
                t.tr("Next", "下一步")
            } else {
                t.tr("Next", "下一题")
            };
            actions = actions.child(controls.button(
                ("review-next", step),
                next.into(),
                FormAction::Go(step + 1),
                false,
                cx,
            ));
        }
    } else {
        let mut answered = 0;
        let mut required_missing = false;
        if steps.form {
            body = body.child(t.tr("Review before sending", "请核对后再提交"));
        } else {
            body = body
                .child(if t.zh {
                    format!("把这些回答发给 {agent}？")
                } else {
                    format!("Send these answers to {agent}?")
                })
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("thread-muted"))
                        .child(t.tr("Click a question to change it", "点击任意问题可返回修改")),
                );
        }
        for (i, q) in review.questions.iter().enumerate() {
            let label = if q.header.is_empty() {
                &q.question
            } else {
                &q.header
            };
            let answer = if let Some(draft) = card.draft(i).filter(|d| d.given(cx)) {
                answered += 1;
                if q.secret {
                    t.tr("Hidden", "已隐藏").to_owned()
                } else {
                    let mut values: Vec<_> =
                        draft.choices.iter().map(|&j| variant(q, j, t)).collect();
                    if let Some(input) = &draft.input {
                        let value = input.read(cx).value();
                        if !value.trim().is_empty() {
                            values.push(value.trim().to_owned());
                        }
                    }
                    values.join(t.tr(", ", "、"))
                }
            } else if q.required() {
                required_missing = true;
                t.tr("Required", "必填").to_owned()
            } else {
                t.tr("Skipped", "已跳过").to_owned()
            };
            body = body.child(controls.button(
                ("review-edit", i),
                format!("{}. {label} · {answer}", i + 1),
                FormAction::Go(i),
                false,
                cx,
            ));
        }
        if required_missing {
            body = body.child(div().text_color(t.c("danger")).child(t.tr(
                "Complete the required fields before submitting.",
                "请填写所有必填项后再提交。",
            )));
        } else {
            let submit = if review.form.is_some() {
                t.tr("Submit form", "提交表单")
            } else if answered > 0 {
                t.tr("Submit", "提交")
            } else {
                t.tr("Skip all", "全部跳过")
            };
            actions = actions.child(controls.button(
                ("review-submit", step),
                submit.into(),
                FormAction::Submit,
                false,
                cx,
            ));
        }
    }
    div().w_full().min_w_0().child(body.child(actions))
}

pub(super) fn authorization(
    context: CardContext<'_>,
    card: Card<'_>,
    detail: &str,
    agent: &str,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        session_ix,
        msg_ix,
        focused,
        t,
        settings,
        ..
    } = context;
    let review = card.review;
    let Some(auth) = review.authorization.as_ref() else {
        return div();
    };
    let server = auth
        .server_name()
        .unwrap_or_else(|| t.tr("External service", "外部服务"));
    let origin = auth.origin();
    let allow_option = review.authorization_option(true);
    let deny_option = review.authorization_option(false);

    let badge = row()
        .flex_none()
        .self_start()
        .h(px(18.))
        .px(px(6.))
        .rounded(px(4.))
        .bg(t.c("bg-selected"))
        .text_size(px(11.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.c("text-secondary"))
        .child(t.tr("Web authorization", "网页授权"));

    let subtitle = if t.zh {
        format!("{agent} 里的外部服务")
    } else {
        format!("Service in {agent}")
    };

    let mut body = col()
        .id(("review-authorization", msg_ix))
        .w_full()
        .min_w_0()
        .gap(px(8.))
        .p(px(14.))
        .rounded(px(12.))
        .bg(t.c("bg-surface"))
        .shadow(crate::ui::elevated_card_shadow(t, t.c("border-default")))
        .text_size(px(t.ui))
        .line_height(px(19.))
        .text_color(t.c("text-primary"))
        .child(
            row()
                .w_full()
                .min_w_0()
                .items_start()
                .gap(px(10.))
                .child(
                    row()
                        .justify_center()
                        .size(px(28.))
                        .flex_none()
                        .rounded(px(8.))
                        .bg(t.c("bg-subtle"))
                        .border(px(0.5))
                        .border_color(t.c("border-subtle"))
                        .child(icon("Globe02Icon", 15., t.c("text-secondary"))),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            row()
                                .w_full()
                                .min_w_0()
                                .flex_wrap()
                                .gap_x(px(8.))
                                .gap_y(px(4.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("text-primary"))
                                        .child(server.to_owned()),
                                )
                                .child(badge),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_size(px(t.ui - 1.))
                                .line_height(px(16.))
                                .text_color(t.c("thread-muted"))
                                .child(subtitle),
                        ),
                ),
        );

    if !detail.trim().is_empty() {
        body = body.child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_color(t.c("text-secondary"))
                .child(detail.to_owned()),
        );
    }

    let origin_box = if let Some(origin) = origin {
        row()
            .w_full()
            .min_w_0()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(t.c("bg-code-block"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(div().flex_none().pt(px(2.)).child(icon(
                "LinkSquare02Icon",
                14.,
                t.c("text-secondary"),
            )))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .line_height(px(15.))
                            .text_color(t.c("thread-muted"))
                            .child(t.tr("Website origin", "目标站点来源")),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .font(settings.code_font())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(settings.code_px().max(t.ui)))
                            .line_height(px(19.))
                            .text_color(t.c("text-primary"))
                            .child(origin.to_owned()),
                    ),
            )
    } else {
        row()
            .w_full()
            .min_w_0()
            .items_start()
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(t.c("warning-tint"))
            .border(px(0.5))
            .border_color(t.c("border-subtle"))
            .child(
                div()
                    .flex_none()
                    .pt(px(2.))
                    .child(icon("Alert02Icon", 14., t.c("warning"))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(t.ui - 0.5))
                    .line_height(px(18.))
                    .text_color(t.c("text-primary"))
                    .child(t.tr(
                        "Invalid or missing website address. This link cannot be opened.",
                        "网页地址无效或缺失，无法打开此链接。",
                    )),
            )
    };
    body = body.child(origin_box);

    let notice = if allow_option.is_some() {
        Some(t.tr(
            "Continues in your system browser. Kettu doesn't see what you enter there.",
            "允许后将在系统浏览器中继续。你在浏览器中填写的内容 Kettu 看不到。",
        ))
    } else if deny_option.is_some() {
        Some(if origin.is_some() {
            t.tr(
                "Opening browser pages is unavailable in this session. You can decline this request.",
                "当前会话无法打开系统浏览器页面，你可以拒绝此请求。",
            )
        } else {
            t.tr(
                "This request cannot be opened in a browser. You can decline it.",
                "此请求无法在浏览器中打开，你可以拒绝它。",
            )
        })
    } else {
        None
    };
    if let Some(notice) = notice {
        body = body.child(
            div()
                .w_full()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(t.ui - 1.))
                .line_height(px(17.))
                .text_color(t.c("thread-muted"))
                .child(notice),
        );
    }

    if card.sending || !review.can_answer() {
        return div().w_full().min_w_0().child(
            body.child(
                div()
                    .w_full()
                    .min_w_0()
                    .pt(px(8.))
                    .border_t(px(0.5))
                    .border_color(t.c("border-subtle"))
                    .text_size(px(t.ui - 1.))
                    .text_color(t.c("thread-muted"))
                    .child(if card.sending {
                        t.tr("Sending response…", "正在提交答复…")
                    } else {
                        t.tr(
                            "This authorization request cannot be answered here. Stop the turn to dismiss it.",
                            "此处暂不支持这项网页授权请求。可停止本轮对话以关闭请求。",
                        )
                    }),
            ),
        );
    }

    let mut actions = row()
        .w_full()
        .min_w_0()
        .flex_wrap()
        .justify_end()
        .gap(px(8.))
        .pt(px(8.))
        .border_t(px(0.5))
        .border_color(t.c("border-subtle"));

    if deny_option.is_some() {
        let target = review.clone();
        let label = t.tr("Decline", "拒绝");
        actions = actions.child(
            row()
                .id(("review-auth-deny", msg_ix))
                .role(Role::Button)
                .aria_label(label)
                .flex_none()
                .justify_center()
                .gap(px(6.))
                .min_h(px(30.))
                .px(px(11.))
                .py(px(5.))
                .rounded(px(8.))
                .border_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-surface"))
                .text_size(px(t.ui))
                .line_height(px(18.))
                .font_weight(crate::ui::text_medium(label))
                .text_color(t.c("danger"))
                .when(focused, |s| {
                    s.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.border_color(t.c("focus")))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("danger-tint")))
                        .active(|s| s.opacity(0.88))
                })
                .when(!focused, |s| s.opacity(0.65))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if focused && ev.click_count() <= 1 {
                        this.answer_authorization(session_ix, msg_ix, &target, false, window, cx);
                    }
                }))
                .child(icon("Cancel01Icon", 14., t.c("danger")))
                .child(label),
        );
    }

    if allow_option.is_some() {
        let target = review.clone();
        let label = t.tr("Allow once", "允许一次");
        actions = actions.child(
            row()
                .id(("review-auth-allow", msg_ix))
                .role(Role::Button)
                .aria_label(label)
                .flex_none()
                .justify_center()
                .gap(px(6.))
                .min_h(px(30.))
                .px(px(11.))
                .py(px(5.))
                .rounded(px(8.))
                .bg(t.c("primary-from"))
                .text_size(px(t.ui))
                .line_height(px(18.))
                .font_weight(crate::ui::text_medium(label))
                .text_color(t.c("primary-foreground"))
                .when(focused, |s| {
                    s.focusable()
                        .tab_stop(true)
                        .focus_visible(|s| {
                            s.shadow(crate::ui::elevated_card_shadow(t, t.c("focus-ring-color")))
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("primary-hover-from")))
                        .active(|s| s.opacity(0.88))
                })
                .when(!focused, |s| s.opacity(0.65))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if focused && ev.click_count() <= 1 {
                        this.answer_authorization(session_ix, msg_ix, &target, true, window, cx);
                    }
                }))
                .child(icon("LinkSquare02Icon", 14., t.c("primary-foreground")))
                .child(label),
        );
    }

    div().w_full().min_w_0().child(body.child(actions))
}
