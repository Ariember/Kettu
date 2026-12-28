//! `ui steps` card: staged work progress with a segmented progress bar,
//! connected vertical rail, live working dots for active steps, optional
//! timestamps, and narrow-window adaptation.

use gpui::{
    Animation, AnimationExt as _, Context, Div, FontWeight, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px,
};
use gpui_component::tooltip::Tooltip;
use std::time::Duration;

use crate::{
    Workbench,
    reply_cards::ReplyCard,
    thread::render_working_dots,
    ui::{Theme, col, row, text_medium},
};

use super::common::{
    CardState, MONO_FONT, card_text, estimate_width, state_color, state_icon, state_of,
    state_step_label, wait_bar,
};

pub(super) fn step_states(card: &ReplyCard) -> Vec<CardState> {
    card.rows
        .iter()
        .map(|r| {
            r.get(1)
                .and_then(|cell| state_of(cell))
                .unwrap_or(CardState::Wait)
        })
        .collect()
}

pub(super) fn render(
    card: &ReplyCard,
    id: usize,
    width: f32,
    t: Theme,
    _cx: &mut Context<Workbench>,
) -> Div {
    let states = step_states(card);
    let total = states.len();
    let done_count = states.iter().filter(|&&s| s == CardState::Ok).count();
    let fail_count = states.iter().filter(|&&s| s == CardState::Fail).count();
    let run_count = states.iter().filter(|&&s| s == CardState::Run).count();
    let timed = card
        .rows
        .iter()
        .any(|r| r.get(3).is_some_and(|cell| !cell.trim().is_empty()));
    let inline_time = timed && width < 330.0;
    let time_cap = (width * 0.25).floor().clamp(40.0, 100.0);
    let time_w = if timed && !inline_time {
        let widest = card
            .rows
            .iter()
            .map(|r| estimate_width(r.get(3).map_or("", String::as_str).trim(), 11.5, false))
            .fold(40.0_f32, f32::max)
            .ceil()
            + 4.0;
        widest.min(time_cap)
    } else {
        0.0
    };
    let show_wait_step = !card.done && total < 3;
    let scale = t.ui_scale();

    let mut root = col().w_full().min_w_0().gap(px(10.0));

    // Top segmented progress bar + compact status counter.
    if total > 0 || !card.done {
        let mut bar = row().w_full().min_w_0().gap(px(4.0));
        for (ix, &state) in states.iter().enumerate() {
            let seg = div().flex_1().h(px(4.5)).rounded(px(999.0));
            let seg = match state {
                CardState::Ok => seg.bg(t.c("success")).into_any_element(),
                CardState::Fail => seg.bg(t.c("danger")).into_any_element(),
                CardState::Warn => seg.bg(t.c("tone-amber")).into_any_element(),
                CardState::Run if !card.done && !t.reduce_motion => {
                    let fox = t.c("thread-fox");
                    seg.with_animation(
                        ("rc-step-seg", ((id as u64) << 10) | (ix as u64)),
                        Animation::new(Duration::from_millis(1400))
                            .repeat_synced()
                            .with_steps(24),
                        move |el, p| {
                            let wave = 1.0 - (p * 2.0 - 1.0).abs();
                            el.bg(fox.opacity(0.45 + 0.55 * wave))
                        },
                    )
                    .into_any_element()
                }
                CardState::Run => seg.bg(t.c("thread-fox")).into_any_element(),
                CardState::Skip | CardState::Wait => seg
                    .bg(t.c("bg-subtle"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .into_any_element(),
            };
            bar = bar.child(seg);
        }
        if !card.done {
            bar = bar.child(
                div()
                    .flex_1()
                    .h(px(4.5))
                    .rounded(px(999.0))
                    .bg(t.c("bg-subtle")),
            );
        }

        let summary_text = if total == 0 {
            t.tr("Preparing steps...", "正在整理步骤...").to_owned()
        } else if fail_count > 0 {
            if t.zh {
                format!("{done_count} / {total} · {fail_count} 步失败")
            } else {
                format!("{done_count} / {total} · {fail_count} failed")
            }
        } else if run_count > 0 {
            if t.zh {
                format!("{done_count} / {total} · 进行中")
            } else {
                format!("{done_count} / {total} · In progress")
            }
        } else if card.done && done_count == total {
            if t.zh {
                format!("{done_count} / {total} · 全部完成")
            } else {
                format!("{done_count} / {total} · Complete")
            }
        } else {
            format!("{done_count} / {total}")
        };
        let summary_color = if fail_count > 0 {
            t.c("danger")
        } else if card.done && total > 0 && done_count == total {
            t.c("success")
        } else if run_count > 0 {
            t.c("thread-fox")
        } else {
            t.c("text-tertiary")
        };

        root = root.child(
            col().w_full().gap(px(5.0)).child(bar).child(
                row().w_full().justify_between().child(div()).child(
                    div()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0 * scale))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(summary_color)
                        .child(summary_text),
                ),
            ),
        );
    }

    // Connected vertical step list.
    let mut list = col().w_full().min_w_0();
    for (ix, row_data) in card.rows.iter().enumerate() {
        let state = states[ix];
        let prev_state = ix.checked_sub(1).map(|p| states[p]);
        let has_next = ix + 1 < total || show_wait_step;
        let name = row_data.first().map_or("", String::as_str).trim();
        let detail = row_data.get(2).map_or("", String::as_str).trim();
        let time_str = row_data.get(3).map_or("", String::as_str).trim();

        let top_line_color = prev_state.map(|prev| connector_color(prev, t));
        let bottom_line_color = has_next.then(|| connector_color(state, t));

        let indicator: gpui::AnyElement = if state == CardState::Run && !card.done {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(18.0))
                .child(render_working_dots(
                    ("rc-step-dots", ((id as u64) << 10) | (ix as u64)),
                    t,
                    14.0,
                    t.c("thread-fox"),
                ))
                .into_any_element()
        } else {
            let tip = SharedString::from(state_step_label(state, t));
            div()
                .id(("rc-step-ic", ((id as u64) << 10) | (ix as u64)))
                .flex()
                .items_center()
                .justify_center()
                .size(px(18.0))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(state_icon(state, 16.5, t))
                .into_any_element()
        };

        let rail = col()
            .w(px(20.0))
            .flex_none()
            .items_center()
            .child(
                div()
                    .w(px(1.5))
                    .h(px(5.0))
                    .when_some(top_line_color, |el, c| el.bg(c)),
            )
            .child(indicator)
            .child(
                div()
                    .flex_1()
                    .min_h(px(if has_next { 12.0 } else { 4.0 }))
                    .w(px(1.5))
                    .when_some(bottom_line_color, |el, c| el.bg(c)),
            );

        let title_color = match state {
            CardState::Wait | CardState::Skip => t.c("text-secondary"),
            CardState::Fail => t.c("danger"),
            CardState::Run => t.c("shell-strong"),
            CardState::Ok | CardState::Warn => t.c("text-primary"),
        };

        let title_row = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.0 * scale))
                    .line_height(px(19.0 * scale))
                    .text_color(title_color)
                    .child(card_text(
                        name,
                        Some(if state == CardState::Run {
                            FontWeight::SEMIBOLD
                        } else {
                            text_medium(name)
                        }),
                        t,
                    )),
            )
            .when(inline_time && !time_str.is_empty(), |r| {
                r.child(
                    div()
                        .flex_none()
                        .font_family(MONO_FONT)
                        .text_size(px(11.0 * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(time_str.to_owned()),
                )
            });

        let body = col()
            .flex_1()
            .min_w_0()
            .pt(px(3.5))
            .pb(px(if has_next { 10.0 } else { 4.0 }))
            .gap(px(3.0))
            .child(title_row)
            .when(!detail.is_empty(), |el| {
                el.child(
                    div()
                        .min_w_0()
                        .text_size(px(12.5 * scale))
                        .line_height(px(18.0 * scale))
                        .text_color(t.c("text-secondary"))
                        .child(card_text(detail, None, t)),
                )
            });

        let step_row = row()
            .w_full()
            .min_w_0()
            .items_stretch()
            .gap(px(10.0))
            .px(px(4.0))
            .rounded(px(7.0))
            .hover(|s| s.bg(t.c("bg-hover")))
            .when(timed && !inline_time, |r| {
                r.child(
                    div()
                        .w(px(time_w))
                        .flex_none()
                        .pt(px(5.0))
                        .text_right()
                        .font_family(MONO_FONT)
                        .text_size(px(11.5 * scale))
                        .line_height(px(16.0 * scale))
                        .text_color(t.c("text-tertiary"))
                        .child(time_str.to_owned()),
                )
            })
            .child(rail)
            .child(body);

        list = list.child(step_row);
    }

    if show_wait_step {
        let top_line_color = states.last().map(|&last| connector_color(last, t));
        let wait_rail = col()
            .w(px(20.0))
            .flex_none()
            .items_center()
            .child(
                div()
                    .w(px(1.5))
                    .h(px(5.0))
                    .when_some(top_line_color, |el, c| el.bg(c)),
            )
            .child(state_icon(CardState::Wait, 16.5, t));

        list = list.child(
            row()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(10.0))
                .px(px(4.0))
                .when(timed && !inline_time, |r| {
                    r.child(div().w(px(time_w)).flex_none())
                })
                .child(wait_rail)
                .child(div().flex_1().py(px(6.0)).child(wait_bar(
                    ("rc-step-wait", id),
                    Some(140.0),
                    14.0,
                    t,
                ))),
        );
    }

    root.child(list)
}

fn connector_color(state: CardState, t: Theme) -> gpui::Hsla {
    match state {
        CardState::Ok => state_color(CardState::Ok, t).opacity(if t.dark { 0.55 } else { 0.45 }),
        CardState::Fail => {
            state_color(CardState::Fail, t).opacity(if t.dark { 0.55 } else { 0.45 })
        }
        CardState::Run => state_color(CardState::Run, t).opacity(if t.dark { 0.55 } else { 0.45 }),
        CardState::Warn => {
            state_color(CardState::Warn, t).opacity(if t.dark { 0.50 } else { 0.40 })
        }
        CardState::Skip | CardState::Wait => t.c("border-default"),
    }
}
