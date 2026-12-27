//! Fold the text in a sent bubble independently of its pictures and actions.
use super::{CardContext, Workbench, col, row};
use crate::ui::{motion::Tween, test_target};
use gpui::{
    Context, Div, InteractiveElement as _, MouseButton, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, Window, div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder as _, px,
};
use std::cell::Cell;

const COLLAPSED: f32 = 300.;
const THRESHOLD: f32 = COLLAPSED + 24.;

struct Measurement {
    height: Cell<Pixels>,
    progress: Cell<Tween<1>>,
}

pub(super) fn render(
    body: Div,
    expanded: bool,
    card: CardContext<'_>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        session_ix,
        msg_ix,
        selection,
        focused,
        t,
        ..
    } = card;
    let (search, quoted) = {
        let sel = selection.borrow();
        (
            sel.find_marks
                .as_ref()
                .is_some_and(|marks| marks.active_msg_ix == Some(msg_ix)),
            sel.quoted_mark
                .is_some_and(|(a, b)| (a.node.msg_ix..=b.node.msg_ix).contains(&msg_ix)),
        )
    };
    let open = expanded || quoted;
    let key = ((session_ix as u64) << 32) | msg_ix as u64;
    let now = cx.background_executor().now();
    let target = [if open { 1. } else { 0. }];
    let state = window.use_keyed_state(("prompt-clamp", key), cx, |_, _| Measurement {
        height: Cell::new(px(0.)),
        progress: Cell::new(Tween::new(target, now)),
    });
    let measured = state.read(cx);
    let height = measured.height.get();
    let tall = height > px(THRESHOLD);
    let instant = t.reduce_motion
        || !focused
        || search
        || quoted
        || !tall
        || height
            >= px(super::super::motion::height_limit(
                window.viewport_size().height.as_f32(),
            ));
    let mut tween = measured.progress.get();
    let ([progress], moving) = tween.sample(target, now, 180., [0.16, 1., 0.3, 1.], instant);
    measured.progress.set(tween);
    let limit = if moving {
        window.request_animation_frame();
        Some((px(COLLAPSED) + (height - px(COLLAPSED)) * progress).round())
    } else if open {
        None
    } else {
        Some(px(if tall { COLLAPSED } else { THRESHOLD }))
    };

    let selection = selection.clone();
    let clip = div()
        .relative()
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .when_some(limit, |d, cap| d.max_h(cap))
        .child(body.flex_none())
        .on_children_prepainted(move |children, window, cx| {
            let Some(rect) = children.first() else { return };
            let natural = rect.size.height;
            if natural <= px(0.) {
                return;
            }
            if let Some(cap) = limit
                && natural > cap
            {
                selection.borrow_mut().clip_prompt(msg_ix, rect.top() + cap);
            }
            // Observe the natural child, never the animating clip or the
            // virtual list. Visible rows are laid out again on the next frame.
            let previous = state.read(cx).height.replace(natural);
            if (previous > px(THRESHOLD)) != (natural > px(THRESHOLD)) {
                window.request_animation_frame();
            }
        })
        .when(tall && !open, |d| {
            let bg = t.c("bg-app").blend(t.c("message-user-bg"));
            d.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(56.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(bg.opacity(0.), 0.),
                        linear_color_stop(bg, 1.),
                    )),
            )
        });

    test_target(col(), "user-message-clip")
        .min_w_0()
        .max_w_full()
        .child(clip)
        .when(tall && !quoted, |d| {
            let label = if open {
                t.tr("Show less", "收起")
            } else {
                t.tr("Show more", "展开")
            };
            d.child(
                test_target(row(), "user-message-toggle")
                    .mt(px(4.))
                    .mb(px(-2.))
                    .child(
                        row()
                            .id(("prompt-toggle", key))
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .aria_expanded(open)
                            .when(focused, |d| {
                                d.focusable().tab_stop(true).focus_visible(|s| {
                                    s.bg(t.c("thread-hover")).text_color(t.c("text-primary"))
                                })
                            })
                            .h(px(22. * t.ui_scale()))
                            .mx(px(-6.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .text_size(px(12. * t.ui_scale()))
                            .text_color(t.c("text-secondary"))
                            .hover(|s| s.bg(t.c("thread-hover")).text_color(t.c("text-primary")))
                            .active(|s| s.bg(t.c("bg-selected")))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let Some(session) = this.sessions.get(session_ix) else {
                                    return;
                                };
                                let Some(track) = this.thread.sessions.get_mut(session_ix) else {
                                    return;
                                };
                                if msg_ix >= session.list.item_count() {
                                    return;
                                }
                                if open {
                                    super::super::anchor_list_before_collapse(
                                        &session.list,
                                        msg_ix,
                                        msg_ix,
                                    );
                                    track.expanded_prompts.remove(&msg_ix);
                                } else {
                                    track.expanded_prompts.insert(msg_ix);
                                }
                                session.list.remeasure_items(msg_ix..msg_ix + 1);
                                cx.notify();
                            }))
                            .child(label),
                    ),
            )
        })
}
