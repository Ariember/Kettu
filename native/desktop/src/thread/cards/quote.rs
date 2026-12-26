use super::{CardContext, SelectableId, SelectableText, Workbench, col};
use gpui::{
    Context, Div, InteractiveElement as _, MouseButton, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use std::cell::Cell;

const LINES: usize = 4;

#[derive(Default)]
struct Quote {
    text: String,
    expanded: bool,
    overflow: Cell<bool>,
}

pub(super) fn render(
    text: String,
    node: SelectableId,
    el: SelectableText,
    card: CardContext<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        session_ix,
        msg_ix,
        focused,
        selection,
        t,
        ..
    } = card;
    let font_size = t.prose - 1.5;
    let line_height = px(font_size * 1.45);
    let body = div()
        .relative()
        .min_w_0()
        .max_w_full()
        .pl(px(10.))
        .py(px(1.))
        .text_size(px(font_size))
        .line_height(line_height)
        .text_color(t.c("text-secondary"))
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(2.))
                .bottom(px(2.))
                .w(px(2.))
                .rounded(px(1.))
                .bg(t.c("border-strong")),
        );
    let multiline = text.match_indices('\n').nth(LINES - 1).is_some();
    if !multiline && text.encode_utf16().nth(48).is_none() {
        return body.child(el);
    }
    let reveal = {
        let sel = selection.borrow();
        sel.find_marks
            .as_ref()
            .is_some_and(|marks| marks.active_msg_ix == Some(msg_ix))
            || sel
                .quoted_mark
                .is_some_and(|(a, b)| (a.node..=b.node).contains(&node))
    };
    let key = format!("user-quote-{session_ix}-{msg_ix}-{}", node.seg_ix);
    let state = window.use_keyed_state(key.clone(), cx, |_, _| Quote::default());
    if state.read(cx).text != text {
        state.update(cx, |quote, _| {
            *quote = Quote {
                text,
                ..Default::default()
            }
        });
    }
    let expanded = state.read(cx).expanded;
    let toggle = focused && !reveal && (expanded || multiline || state.read(cx).overflow.get());
    let body = if expanded || reveal {
        body.child(el)
    } else {
        let height = line_height * LINES as f32;
        let observed = state.clone();
        body.child(
            div()
                .min_w_0()
                .max_h(height)
                .overflow_hidden()
                .child(
                    div()
                        .min_w_0()
                        .flex_none()
                        .child(el.with_clip_height(height)),
                )
                .when(!multiline, |d| {
                    d.on_children_prepainted(move |children, window, cx| {
                        let Some(rect) = children.first() else { return };
                        let overflow = rect.size.height > height + px(2.);
                        if observed.read(cx).overflow.replace(overflow) != overflow {
                            window.request_animation_frame();
                        }
                    })
                }),
        )
    };
    let label = if expanded {
        t.tr("Show less", "收起")
    } else {
        t.tr("Show more", "展开")
    };
    crate::ui::test_target(col(), "user-quote")
        .min_w_0()
        .max_w_full()
        .items_start()
        .gap(px(2.))
        .child(body)
        .when(toggle, |d| {
            d.child(
                crate::ui::test_target(div(), "user-quote-toggle")
                    .ml(px(10.))
                    .child(
                        div()
                            .id((gpui::ElementId::from(key), "toggle"))
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .aria_expanded(expanded)
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .rounded(px(4.))
                            .text_size(px(12. * t.ui_scale()))
                            .line_height(px(16.8 * t.ui_scale()))
                            .text_color(t.c("text-tertiary"))
                            .hover(|s| s.text_color(t.c("text-primary")))
                            .focus_visible(|s| {
                                s.bg(t.c("thread-hover")).text_color(t.c("text-primary"))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if expanded {
                                    this.anchor_before_collapse(msg_ix);
                                }
                                state.update(cx, |quote, _| quote.expanded = !expanded);
                                this.remeasure_thread_item(msg_ix);
                                cx.notify();
                            }))
                            .child(label),
                    ),
            )
        })
}
