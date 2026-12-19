//! A keyboard quit needs a second physical press in the same window. The
//! close button, tray menu and restart command keep their own exit semantics.
use crate::{
    Workbench,
    ui::{Theme, col, row},
};
use gpui::{
    Animation, AnimationExt, BoxShadow, ContentMask, Context, Corners, Div, FontWeight, Role,
    Window, canvas, div, fill, prelude::*, px, rgba,
};
use std::time::{Duration, Instant};

const QUIT_WINDOW: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Shortcut {
    expires: Option<Instant>,
}

impl Shortcut {
    fn press(&mut self, now: Instant, visible: bool) -> bool {
        if !visible || self.expires.is_some_and(|end| now < end) {
            self.expires = None;
            true
        } else {
            self.expires = Some(now + QUIT_WINDOW);
            false
        }
    }

    fn expire(&mut self, expected: Instant) -> bool {
        self.expires.take_if(|end| *end == expected).is_some()
    }
}

fn remaining(end: Instant, now: Instant, reduced_motion: bool) -> f32 {
    let left = end.saturating_duration_since(now);
    if reduced_motion {
        return if left.is_zero() { 0. } else { 1. };
    }
    (left.as_secs_f32() / QUIT_WINDOW.as_secs_f32()).min(1.)
}

fn key(t: Theme, label: &'static str, countdown: Option<Instant>) -> Div {
    let wide = label.len() > 1 && label != "⌘";
    row()
        .relative()
        .justify_center()
        .min_w(px(38.))
        .h(px(38.))
        .px(px(if wide { 12. } else { 10. }))
        .rounded(px(12.))
        .overflow_hidden()
        .bg(t.c("hud-key"))
        .shadow(vec![
            BoxShadow::new(px(0.), px(0.), rgba(0xffffff2e).into())
                .spread_radius(px(0.5))
                .inset(),
            BoxShadow::new(px(0.), px(1.), rgba(0x00000040).into()),
        ])
        .text_size(px(if wide { 16. } else { 18. }))
        .text_color(t.c("hud-ink"))
        .when_some(countdown, |key, end| {
            // A Div's overflow clip in GPUI is rectangular. Mask a rounded
            // keycap to keep the countdown's outer corners inside its rim.
            key.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let left = remaining(end, Instant::now(), t.reduce_motion);
                        if left <= 0. {
                            return;
                        }
                        let mut visible = bounds;
                        visible.size.width = bounds.size.width * left;
                        visible.origin.x += bounds.size.width - visible.size.width;
                        window.with_content_mask(Some(ContentMask { bounds: visible }), |window| {
                            window.paint_quad(
                                fill(bounds, t.c("hud-countdown"))
                                    .corner_radii(Corners::all(px(12.))),
                            );
                        });
                        if !t.reduce_motion {
                            window.request_animation_frame();
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
        })
        .child(div().relative().child(label))
}

impl Workbench {
    pub(crate) fn request_quit_by_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_settings.close_prompt {
            return;
        }
        let hint = &mut self.live_settings.desktop.quit;
        if hint.press(Instant::now(), window.is_visible()) {
            cx.notify();
            if self.can_quit_window(window, cx) {
                window.remove_window();
            }
            return;
        }
        let Some(deadline) = hint.expires else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIT_WINDOW).await;
            let _ = this.update(cx, |this, cx| {
                if this.live_settings.desktop.quit.expire(deadline) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn render_quit_hint(&self) -> Option<Div> {
        let end = self.live_settings.desktop.quit.expires?;
        if Instant::now() >= end {
            return None;
        }
        let t = self.theme;
        let (modifier, label) = if cfg!(target_os = "macos") {
            ("⌘", t.tr("Press ⌘Q again to quit", "再按一次 ⌘Q 退出"))
        } else {
            (
                "Ctrl",
                t.tr("Press Ctrl+Q again to quit", "再按一次 Ctrl+Q 退出"),
            )
        };
        let mut background = t.c("hud-bg");
        if t.reduce_transparency {
            background.a = 1.;
        }
        let panel = col()
            .id("quit-shortcut")
            .role(Role::Status)
            .aria_label(label)
            .items_center()
            .gap(px(10.))
            .px(px(24.))
            .pt(px(18.))
            .pb(px(14.))
            .rounded(px(16.))
            .bg(background)
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), t.c("hud-edge"))
                    .spread_radius(px(0.5))
                    .inset(),
                BoxShadow::new(px(0.), px(12.), rgba(0x00000059).into())
                    .blur_radius(px(16.))
                    .spread_radius(px(-8.)),
            ])
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("hud-text"))
            .child(
                row()
                    .gap(px(6.))
                    .child(key(t, modifier, None))
                    .child(key(t, "Q", Some(end))),
            )
            .child(t.tr("Press again to quit", "再按一次退出"));
        let layer = row().absolute().inset_0().justify_center();
        Some(if t.reduce_motion {
            layer.child(panel)
        } else {
            layer.child(panel.with_animation(
                "quit-hint-in",
                Animation::new(Duration::from_millis(180)).with_easing(gpui::ease_out_quint()),
                |panel, p| panel.opacity(p),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_tracks_the_keyboard_deadline_even_after_a_delayed_first_paint() {
        let start = Instant::now();
        let end = start + QUIT_WINDOW;
        let half = start + QUIT_WINDOW / 2;
        assert_eq!(remaining(end, start, false), 1.);
        assert_eq!(remaining(end, half, false), 0.5);
        assert_eq!(remaining(end, half, true), 1.);
        assert_eq!(remaining(end, end, true), 0.);
        assert_eq!(remaining(end, end + Duration::from_millis(1), false), 0.);
    }

    #[test]
    fn only_a_fresh_second_press_within_two_seconds_requests_quit() {
        let time = Instant::now();
        let mut keys = Shortcut::default();
        assert!(!keys.press(time, true));
        assert_eq!(keys.expires, Some(time + QUIT_WINDOW));
        assert!(keys.press(time + Duration::from_millis(1999), true));
        assert!(keys.expires.is_none());
        assert!(!keys.press(time + QUIT_WINDOW, true));
        assert!(!keys.press(time + QUIT_WINDOW * 2, true));
        assert!(!keys.expire(time + QUIT_WINDOW * 2));
        assert!(keys.expire(time + QUIT_WINDOW * 3));
        assert!(keys.expires.is_none());
        assert!(keys.press(time + QUIT_WINDOW * 4, false));
        assert!(keys.expires.is_none());
    }
}
