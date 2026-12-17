use crate::{
    Workbench,
    host::review::Card,
    ui::{Theme, col, icon, row},
};
use gpui::{Context, Div, FontWeight, MouseButton, Role, div, prelude::*, px};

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
    if !review.can_answer() || !review.options.iter().any(|opt| opt.selectable()) {
        return body.text_color(t.c("thread-muted")).text_size(px(t.ui-1.)).child(t.tr(
            "This request needs a response the preview cannot send. Stop the turn to dismiss it.",
            "当前预览不支持此请求所需的答复方式。可停止本轮对话以关闭请求。"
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
            .h(px(28.))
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
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if focused {
                    this.change_choice(session, index, &target, None, cx);
                }
            }))
            .child(icon(
                if card.expanded {
                    "ArrowDown01Icon"
                } else {
                    "ArrowRight01Icon"
                },
                13.,
                t.c("thread-muted"),
            ))
            .child(div().min_w_0().flex_1().truncate().child(header)),
    );
    if !card.expanded {
        return body;
    }
    for (n, option) in review.options.iter().enumerate() {
        let available = option.selectable();
        let is_selected = card.selected == Some(n);
        let target = review.clone();
        let description = if option.note {
            Some(t.tr("Requires a note", "需要填写备注").to_owned())
        } else {
            option.description.clone()
        };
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if focused && available {
                        this.change_choice(session, index, &target, Some(n), cx);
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
