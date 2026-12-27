//! A fixed-height queue tab fans over the transcript. Only the rows in view
//! and the next few folded edges need elements, even for long host queues.
use super::Queue;
use crate::{
    Workbench,
    ui::{
        chevron_down_up,
        motion::{Translate, Tween},
        row,
    },
};
use gpui::{
    BoxShadow, Context, Div, FocusHandle, FontWeight, KeyDownEvent, Role, ScrollDelta, ScrollEvent,
    SharedString, Subscription, Task, Window, div, point, prelude::*, px,
};
use std::time::{Duration, Instant};

const TAB: f32 = 32.;
const STEP: f32 = 34.;
const PEEK: f32 = 6.;
const SHOWN: usize = 3;
const EDGES: usize = 3;

impl Queue {
    pub(crate) fn collapsed_height(&self, scale: f32) -> f32 {
        if self.items.is_empty() {
            return 0.;
        }
        TAB * scale + PEEK * (self.items.len() - 1).min(2) as f32
    }
}

#[derive(Default)]
struct Scroll {
    position: f32,
    target: f32,
    last: Option<Instant>,
}

impl Scroll {
    fn set(&mut self, target: f32, max: f32, now: Instant) {
        self.target = target.clamp(0., max);
        self.last.get_or_insert(now);
    }

    fn sample(&mut self, max: f32, now: Instant, reduced: bool) -> bool {
        self.position = self.position.min(max);
        self.target = self.target.min(max);
        if let Some(last) = self.last {
            let elapsed = now.saturating_duration_since(last).as_secs_f32();
            self.position += (self.target - self.position) * (1. - (-elapsed / 0.070).exp());
            if !reduced && (self.target - self.position).abs() >= 0.002 {
                self.last = Some(now);
                return true;
            }
        }
        self.position = self.target;
        self.last = None;
        false
    }
}

pub(crate) struct Fan {
    focus: FocusHandle,
    open: bool,
    reveal: Option<Tween<1>>,
    scroll: Scroll,
    settle: Option<Task<()>>,
    leave: Option<Task<()>>,
    _focus: [Subscription; 2],
}

impl Fan {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let focus = cx.focus_handle();
        let enter = cx.on_focus_in(&focus, window, |this, _, cx| {
            this.open_queue_fan(cx);
        });
        let leave = cx.on_focus_out(&focus, window, |this, _, window, cx| {
            if window.last_input_was_keyboard() {
                this.close_queue_fan(window, cx);
            }
        });
        Self {
            focus,
            open: false,
            reveal: None,
            scroll: Scroll::default(),
            settle: None,
            leave: None,
            _focus: [enter, leave],
        }
    }

    pub(crate) fn reset(&mut self) {
        self.close();
        self.reveal = None;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    fn close(&mut self) {
        self.open = false;
        self.scroll = Scroll::default();
        self.leave = None;
        self.settle = None;
    }

    fn frame(&mut self, count: usize, now: Instant, reduced: bool) -> Frame {
        let ([progress], moving) = self
            .reveal
            .get_or_insert_with(|| Tween::new([0.], now))
            .sample(
                [if self.open { 1. } else { 0. }],
                now,
                340.,
                [0.22, 1., 0.36, 1.],
                reduced,
            );
        let scrolling = self
            .scroll
            .sample(count.saturating_sub(SHOWN) as f32, now, reduced);
        Frame {
            open: self.open,
            progress,
            offset: self.scroll.position,
            scrolling: scrolling || self.settle.is_some(),
            moving: moving || scrolling,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Frame {
    open: bool,
    progress: f32,
    offset: f32,
    scrolling: bool,
    moving: bool,
}

struct Card {
    depth: f32,
    rise: f32,
    opacity: f32,
    content: f32,
}

impl Frame {
    fn card(self, i: usize, scale: f32) -> Card {
        let pos = i as f32 - self.offset;
        let depth = pos.clamp(0., (SHOWN + EDGES - 1) as f32);
        let folded = i.min(2) as f32 * PEEK;
        let open = pos.min(2.) * STEP * scale + (pos - 2.).max(0.) * PEEK;
        let content = if pos < 0. {
            (1. + pos * 1.4).max(0.)
        } else if pos < 1. {
            1. - 0.26 * pos
        } else if pos < 2. {
            0.74 - 0.2 * (pos - 1.)
        } else {
            0.54 * (3. - pos).max(0.)
        };
        Card {
            depth,
            rise: folded + (open - folded) * self.progress,
            opacity: if i > 2 { self.progress } else { 1. } * (1. + pos).min(1.),
            content: if i == 0 {
                content
            } else {
                content * self.progress
            },
        }
    }

    fn slots(self, count: usize) -> std::ops::Range<usize> {
        let start = self.offset.floor() as usize;
        let visible = if self.open || self.moving {
            SHOWN + EDGES
        } else {
            SHOWN
        };
        start..(start + visible).min(count)
    }
}

impl Workbench {
    fn open_queue_fan(&mut self, cx: &mut Context<Self>) {
        if self.has_blocking_non_overlay_popup()
            || self.overlay.is_some()
            || self
                .sessions
                .get(self.active)
                .is_none_or(|s| s.queue.items.len() < 2)
        {
            return;
        }
        let fan = &mut self.composer.queue_fan;
        fan.leave = None;
        if !fan.open {
            fan.open = true;
            cx.notify();
        }
    }

    pub(super) fn close_queue_fan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fan = &mut self.composer.queue_fan;
        if !fan.open {
            return;
        }
        fan.close();
        let queue = &mut self.sessions[self.active].queue;
        queue.expanded = false;
        queue.confirm_remove_all = false;
        if fan.focus.contains_focused(window, cx) {
            self.composer.focus(window, cx);
        }
        cx.notify();
    }

    fn hover_queue(&mut self, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        if over {
            self.open_queue_fan(cx);
            return;
        }
        let fan = &mut self.composer.queue_fan;
        if !fan.open
            || self.sessions[self.active].queue.expanded
            || (window.last_input_was_keyboard() && fan.focus.contains_focused(window, cx))
        {
            return;
        }
        fan.leave = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = this.update_in(cx, Self::close_queue_fan);
        }));
    }

    fn scroll_queue(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let max = self.sessions[self.active]
            .queue
            .items
            .len()
            .saturating_sub(SHOWN) as f32;
        if max == 0. {
            return;
        }
        self.open_queue_fan(cx);
        let fan = &mut self.composer.queue_fan;
        if !fan.open {
            return;
        }
        cx.stop_propagation();
        let target = fan.scroll.target;
        let next = match event.delta {
            ScrollDelta::Lines(delta) if delta.y != 0. => target.round() + delta.y.signum(),
            ScrollDelta::Pixels(delta) if delta.y != px(0.) => target + delta.y.as_f32() / 44.,
            _ => return,
        };
        fan.scroll.set(next, max, cx.background_executor().now());
        fan.settle = None;
        if fan.scroll.target.fract() != 0. {
            fan.settle = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(140))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let fan = &mut this.composer.queue_fan;
                    fan.settle = None;
                    fan.scroll.set(
                        fan.scroll.target.round(),
                        max,
                        cx.background_executor().now(),
                    );
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    pub(crate) fn queue_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer.queue_fan.open
            || self.composer.is_composing(cx)
            || self.has_blocking_non_overlay_popup()
            || event.keystroke.modifiers != gpui::Modifiers::default()
        {
            return false;
        }
        if event.keystroke.key == "escape" {
            if !event.is_held {
                self.close_queue_fan(window, cx);
            }
        } else {
            let fan = &mut self.composer.queue_fan;
            if !fan.focus.contains_focused(window, cx) {
                return false;
            }
            let max = self.sessions[self.active]
                .queue
                .items
                .len()
                .saturating_sub(SHOWN) as f32;
            let next = match event.keystroke.key.as_str() {
                "up" => fan.scroll.target.round() + 1.,
                "down" => fan.scroll.target.round() - 1.,
                "home" => 0.,
                "end" => max,
                _ => return false,
            };
            fan.focus.focus(window, cx);
            fan.settle = None;
            fan.scroll.set(next, max, cx.background_executor().now());
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(crate) fn queue_stack(
        &mut self,
        session: usize,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let scale = t.ui_scale();
        let active = self.active == session;
        let count = self.sessions[session].queue.items.len();
        let enabled =
            active && count > 1 && self.overlay.is_none() && !self.has_blocking_non_overlay_popup();
        if active && !enabled {
            // Arrow navigation focuses the stack itself. A single remaining message
            // has no stack navigation, but its individual actions are still usable.
            let focus = &self.composer.queue_fan.focus;
            if (count == 0 && focus.contains_focused(window, cx)
                || count == 1 && focus.is_focused(window))
                && self.overlay.is_none()
                && !self.has_blocking_non_overlay_popup()
            {
                self.composer.focus(window, cx);
            }
            self.composer.queue_fan.reset();
        }
        if count == 0 {
            return None;
        }

        let frame = if enabled {
            self.composer
                .queue_fan
                .frame(count, cx.background_executor().now(), t.reduce_motion)
        } else {
            Frame::default()
        };
        if frame.moving {
            window.request_animation_frame();
        }
        let queue = &mut self.sessions[session].queue;
        if active && !frame.open {
            queue.expanded = false;
            queue.confirm_remove_all = false;
        }
        let header = frame.open && queue.expanded;
        let folded = queue.collapsed_height(scale);
        let visible = if frame.open || frame.moving {
            TAB * scale
                + (count.min(SHOWN) - 1) as f32 * STEP * scale
                + count.saturating_sub(SHOWN).min(EDGES) as f32 * PEEK
        } else {
            folded
        };
        let inset = if width < 320. { 6. } else { 14. };
        let inside = (width - 2. * inset).max(1.);
        let mut stack = div()
            .id(("queue-stack", session))
            .absolute()
            .bottom_0()
            .left(px(inset))
            .right(px(inset))
            .h(px(visible + if header { 36. } else { 0. }))
            .overflow_hidden()
            .text_size(px(t.ui))
            .line_height(px(18. * scale))
            .text_color(t.c("composer-muted"))
            .occlude()
            .when(active, |d| {
                d.role(Role::Group)
                    .aria_label(if t.zh {
                        format!("排队 {count} 条")
                    } else {
                        format!("{count} queued")
                    })
                    .track_focus(&self.composer.queue_fan.focus)
                    .tab_stop(false)
                    .when(enabled, |d| {
                        d.on_hover(cx.listener(|this, &over, window, cx| {
                            if !window.last_input_was_touch() {
                                this.hover_queue(over, window, cx);
                            }
                        }))
                        .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                            this.scroll_queue(event, cx);
                        }))
                        .when(frame.open, |d| {
                            d.on_mouse_down_out(cx.listener(|this, _, window, cx| {
                                this.close_queue_fan(window, cx);
                            }))
                        })
                    })
            })
            .when(!active, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    this.focus_split(session, window, cx);
                }))
            });

        // The first message sits in front. Translate at prepaint to keep pointer
        // targets attached to the moving rows without reflowing the editor.
        for i in frame.slots(count).rev() {
            let card = frame.card(i, scale);
            let indent = card.depth * 12_f32.min(((inside - 172.) / 4.).max(0.));
            let content_visible = card.content > 0.;
            let fill = t
                .c("composer-queue")
                .blend(t.c("composer-panel").opacity(0.2 * card.depth.min(3.)));
            let shape = if i == 0 { 0. } else { frame.progress };
            let panel = div()
                .absolute()
                .left(px(indent))
                .right(px(indent))
                .bottom_0()
                .h(px(TAB * scale + 12.))
                .rounded_t(px(14. - 2. * shape))
                .rounded_b(px(12. * shape))
                .bg(fill)
                .opacity(card.opacity)
                .shadow(vec![
                    BoxShadow::new(px(0.), px(0.), t.c("composer-line")).spread_radius(px(0.5)),
                ])
                .when(content_visible, |d| {
                    let row = self.queue_card(session, i, inside - 2. * indent, frame, window, cx);
                    #[cfg(feature = "visual-tests")]
                    let d = if active {
                        crate::ui::test_target(d, &format!("queue-card-{i}"))
                    } else {
                        d
                    };
                    d.child(row.opacity(card.content))
                });
            stack = stack.child(Translate {
                offset: point(px(0.), px(12. - card.rise)),
                child: panel.into_any_element(),
            });
        }
        if header {
            stack = stack.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .rounded(px(10.))
                    .bg(t.c("composer-queue"))
                    .child(self.queue_header(session, inside, cx)),
            );
        }
        Some(
            div()
                .relative()
                .w_full()
                .h(px(folded))
                .flex_shrink_0()
                .child(stack),
        )
    }

    fn queue_card(
        &self,
        session: usize,
        index: usize,
        width: f32,
        frame: Frame,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let t = self.theme;
        let scale = t.ui_scale();
        let queue = &self.sessions[session].queue;
        let item = &queue.items[index];
        let count = queue.items.len();
        let first = index == 0;
        let front = index == frame.offset.round() as usize;
        let focused = self.active == session;
        let interactive =
            focused && !frame.scrolling && (first || frame.open && frame.progress > 0.8);
        let paused = queue.paused && first;
        let narrow = width < 300.;
        let actions = count == 1 || frame.open && !frame.scrolling;
        let action_width = if self.sessions[session].running || count > 1 {
            78.
        } else {
            52.
        } * scale
            + 4.;
        let show_count = count > 1
            && front
            && !(frame.open
                && (self.composer.queue_fan.focus.contains_focused(window, cx)
                    || self.is_queue_entry_busy_live(session, &item.entry)));
        let number = row()
            .min_w(px(18.))
            .h(px(18. * scale))
            .px(px(5.))
            .flex_shrink_0()
            .rounded(px(6.))
            .justify_center()
            .text_size(px(11. * scale))
            .font_weight(FontWeight::MEDIUM)
            .bg(t.c("composer-card"))
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("composer-line-strong")).spread_radius(px(0.5)),
            ])
            .child((index + 1).to_string());
        let end = row()
            .relative()
            .w(px(action_width))
            .h(px(26. * scale))
            .justify_end()
            .flex_shrink_0()
            .when(show_count, |d| {
                d.child(
                    row()
                        .absolute()
                        .inset_0()
                        .justify_end()
                        .gap(px(4.))
                        .pr(px(4.))
                        .text_size(px(12. * scale))
                        .when(actions, |d| d.group_hover("queue-row", |s| s.opacity(0.)))
                        .child(if t.zh {
                            format!("{count} 条")
                        } else {
                            format!("{count} queued")
                        })
                        .child(chevron_down_up(
                            ("queue-count", index),
                            !frame.open,
                            12.,
                            t.c("composer-muted"),
                            t,
                        )),
                )
            })
            .when(actions && interactive, |d| {
                d.child(self.queue_actions(session, index, cx))
            });

        row()
            .id(SharedString::from(format!("queued-{}", item.entry)))
            .group("queue-row")
            .h(px(TAB * scale))
            .w_full()
            .min_w_0()
            .pl(px(if narrow { 6. } else { 12. }))
            .pr(px(if narrow { 4. } else { 10. }))
            .gap(px(if narrow { 4. } else { 8. }))
            .rounded_t(px(12.))
            .when(interactive && count > 1, |d| {
                d.role(Role::Button)
                    .aria_label(format!("{} · {}", index + 1, item.text))
                    .aria_expanded(frame.open)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")).opacity(1.))
                    .cursor_pointer()
                    .hover(|s| s.opacity(1.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if this.active == session && this.sessions[session].queue.items.len() > 1 {
                            this.open_queue_fan(cx);
                            let queue = &mut this.sessions[session].queue;
                            queue.expanded = !queue.expanded;
                            queue.confirm_remove_all = false;
                            cx.notify();
                        }
                    }))
            })
            .child(number)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(t.c("composer-text"))
                    .group_hover("queue-row", |s| s.text_color(t.c("composer-ink")))
                    .child(item.text.clone()),
            )
            .when(paused && width >= 380., |d| {
                d.child(
                    div()
                        .text_size(px(12. * scale))
                        .child(t.tr("Paused", "已暂停")),
                )
            })
            .when(paused, |d| d.child(self.queue_resume(session, cx)))
            .child(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_front_rows_and_folded_edges_are_built() {
        let folded = Frame::default();
        assert_eq!(folded.slots(10_000), 0..3);
        assert_eq!(folded.card(1, 1.).rise, 6.);
        assert_eq!(folded.card(2, 1.).content, 0.);
        let expanded = Frame {
            open: true,
            progress: 1.,
            ..folded
        };
        assert_eq!(expanded.slots(10_000), 0..6);
        assert_eq!(expanded.card(1, 1.).rise, 34.);
        assert_eq!(expanded.card(2, 1.25).rise, 85.);
        assert_eq!(expanded.card(3, 1.25).rise, 91.);
        assert_eq!(expanded.card(3, 1.25).content, 0.);
        let scrolled = Frame {
            offset: 9_997.,
            ..expanded
        };
        assert_eq!(scrolled.slots(10_000), 9_997..10_000);
        assert_eq!(scrolled.card(9_997, 1.).rise, 0.);
        assert_eq!(scrolled.card(9_999, 1.).rise, 68.);
    }

    #[test]
    fn wheel_motion_clamps_to_new_queue_length_and_respects_reduced_motion() {
        let mut scroll = Scroll::default();
        let start = Instant::now();
        scroll.set(3., 5., start);
        assert!(scroll.sample(5., start + Duration::from_millis(70), false));
        assert!((1.8..2.).contains(&scroll.position));
        assert!(!scroll.sample(1., start + Duration::from_millis(71), false));
        assert_eq!(scroll.position, 1.);
        assert_eq!(scroll.target, 1.);
        scroll.set(8., 3., start);
        assert!(!scroll.sample(3., start, true));
        assert_eq!(scroll.position, 3.);
    }
}
