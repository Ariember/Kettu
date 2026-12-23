//! Interface zoom over conversations with `Mod+Wheel` (Ctrl on Windows/Linux,
//! Cmd on macOS), mirroring `src/renderer/src/app/wheel-zoom.ts`.

use std::{cell::Cell, sync::OnceLock, time::Instant};

use gpui::{
    AnyElement, Context, HitboxBehavior, Modifiers, ScrollDelta, ScrollEvent, ScrollSource,
    TouchPhase, Window, canvas, prelude::*,
};

use crate::Workbench;

/// A turn of the wheel ends when it pauses this long (ms).
const PAUSE_MS: u64 = 300;
/// Minimum interval between two steps of a smooth-scrolling trackpad (ms).
const SMOOTH_STEP_GAP_MS: u64 = 250;
/// Minimum line delta for a notched wheel step.
const LINE_EPSILON: f32 = 0.01;
/// Pixel travel required for one smooth-scroll zoom step on Windows/Linux.
const SMOOTH_PIXEL_STEP: f32 = 48.0;
/// Pixel travel required for one smooth-scroll zoom step on macOS trackpads.
const MAC_SMOOTH_PIXEL_STEP: f32 = 72.0;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum ZoomStep {
    Reset,
    Out,
    In,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct WheelTurn {
    pub(crate) notched: bool,
    pub(crate) sum: f32,
    pub(crate) at_ms: u64,
    pub(crate) stepped_at_ms: Option<u64>,
}

thread_local! {
    static WHEEL_TURN: Cell<Option<WheelTurn>> = const { Cell::new(None) };
}

fn monotonic_ms() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let elapsed = ORIGIN.get_or_init(Instant::now).elapsed().as_millis();
    u64::try_from(elapsed).unwrap_or(u64::MAX)
}

pub(crate) fn reset_wheel_turn() {
    WHEEL_TURN.with(|slot| slot.set(None));
}

/// Whether `modifiers` carry the platform's wheel-zoom modifier without `Alt`.
pub(crate) fn is_zoom_wheel_modifiers(modifiers: Modifiers, is_mac: bool) -> bool {
    if modifiers.alt {
        return false;
    }
    if is_mac {
        modifiers.platform && !modifiers.control
    } else {
        modifiers.control && !modifiers.platform
    }
}

/// Feeds one wheel event into the active turn and returns whether it steps zoom.
pub(crate) fn turn_wheel(
    turn: Option<WheelTurn>,
    delta: ScrollDelta,
    at_ms: u64,
    is_mac: bool,
) -> (WheelTurn, Option<ZoomStep>) {
    let ongoing = turn.filter(|prev| at_ms.saturating_sub(prev.at_ms) < PAUSE_MS);
    match delta {
        ScrollDelta::Lines(lines) => {
            let dy = lines.y;
            let next = WheelTurn {
                notched: true,
                sum: 0.0,
                at_ms,
                stepped_at_ms: if dy.abs() > LINE_EPSILON {
                    Some(at_ms)
                } else {
                    ongoing.and_then(|t| t.stepped_at_ms)
                },
            };
            let step = if dy > LINE_EPSILON {
                Some(ZoomStep::In)
            } else if dy < -LINE_EPSILON {
                Some(ZoomStep::Out)
            } else {
                None
            };
            (next, step)
        }
        ScrollDelta::Pixels(pixels) => {
            let dy = pixels.y.as_f32();
            let stepped_at_ms = ongoing.and_then(|t| t.stepped_at_ms);
            let mut next = WheelTurn {
                notched: false,
                sum: 0.0,
                at_ms,
                stepped_at_ms,
            };
            if dy.abs() <= LINE_EPSILON {
                return (next, None);
            }
            if stepped_at_ms.is_some_and(|prev| at_ms.saturating_sub(prev) < SMOOTH_STEP_GAP_MS) {
                return (next, None);
            }
            let before = ongoing.filter(|t| !t.notched).map_or(0.0, |t| t.sum);
            let sum = if before * dy < 0.0 { dy } else { before + dy };
            let threshold = if is_mac {
                MAC_SMOOTH_PIXEL_STEP
            } else {
                SMOOTH_PIXEL_STEP
            } * 0.95;
            if sum.abs() < threshold {
                next.sum = sum;
                return (next, None);
            }
            next.stepped_at_ms = Some(at_ms);
            let step = if sum > 0.0 {
                ZoomStep::In
            } else {
                ZoomStep::Out
            };
            (next, Some(step))
        }
    }
}

impl Workbench {
    pub(crate) fn apply_zoom_step(
        &mut self,
        step: ZoomStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pct = self.settings.zoom_pct;
        let next = match step {
            ZoomStep::Reset => 100,
            ZoomStep::Out => crate::settings_live::step_zoom(pct, false),
            ZoomStep::In => crate::settings_live::step_zoom(pct, true),
        };
        if next == pct {
            return false;
        }
        self.settings.zoom_pct = next;
        self.settings.sync_typography_to_theme(&mut self.theme);
        self.apply_theme(window, cx);
        self.sync_live_settings(cx);
        true
    }

    /// Handles `Mod+Wheel` over a conversation thread, consuming the scroll event
    /// so the thread does not scroll while stepping interface zoom.
    pub(crate) fn handle_thread_wheel_zoom(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.source != ScrollSource::Pointer
            || matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
            || self.overlay.is_some()
            || self.settings.recording_shortcut()
            || !is_zoom_wheel_modifiers(event.modifiers, cfg!(target_os = "macos"))
        {
            return false;
        }
        let now = monotonic_ms();
        let step = WHEEL_TURN.with(|slot| {
            let (next, step) = turn_wheel(slot.get(), event.delta, now, cfg!(target_os = "macos"));
            slot.set(Some(next));
            step
        });
        cx.stop_propagation();
        window.prevent_default();
        if let Some(step) = step {
            let _ = self.apply_zoom_step(step, window, cx);
        }
        true
    }

    /// Transparent capture layer for `Mod+Wheel` over the conversation thread.
    /// Runs in `DispatchPhase::Capture` with `HitboxBehavior::Normal` so occluded
    /// popups/floating cards take precedence and zoom events stop before the
    /// thread list scrolls.
    pub(crate) fn wheel_zoom_capture_layer(&self, cx: &Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let view = view.clone();
                let hitbox_id = hitbox.id;
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if !phase.capture() || !hitbox_id.should_handle_scroll(window) {
                        return;
                    }
                    let handled = view
                        .update(cx, |this, cx| {
                            this.handle_thread_wheel_zoom(event, window, cx)
                        })
                        .unwrap_or(false);
                    if handled {
                        cx.stop_propagation();
                        window.prevent_default();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    #[test]
    fn zoom_wheel_modifiers_follow_platform_and_reject_alt() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl_alt = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };
        let cmd_ctrl = Modifiers {
            platform: true,
            control: true,
            ..Default::default()
        };
        assert!(is_zoom_wheel_modifiers(ctrl, false));
        assert!(!is_zoom_wheel_modifiers(cmd, false));
        assert!(!is_zoom_wheel_modifiers(ctrl_alt, false));
        assert!(!is_zoom_wheel_modifiers(cmd_ctrl, false));

        assert!(is_zoom_wheel_modifiers(cmd, true));
        assert!(!is_zoom_wheel_modifiers(ctrl, true));
        assert!(!is_zoom_wheel_modifiers(cmd_ctrl, true));
    }

    #[test]
    fn notched_wheel_steps_immediately_in_either_direction() {
        let (t1, s1) = turn_wheel(None, ScrollDelta::Lines(point(0.0, 1.0)), 100, false);
        assert_eq!(s1, Some(ZoomStep::In));
        assert!(t1.notched);

        let (t2, s2) = turn_wheel(Some(t1), ScrollDelta::Lines(point(0.0, -1.0)), 120, false);
        assert_eq!(s2, Some(ZoomStep::Out));
        assert!(t2.notched);

        let (_, s3) = turn_wheel(Some(t2), ScrollDelta::Lines(point(0.0, 0.0)), 140, false);
        assert_eq!(s3, None);
    }

    #[test]
    fn smooth_trackpad_accumulates_resets_on_reversal_and_throttles_flicks() {
        let (t1, s1) = turn_wheel(
            None,
            ScrollDelta::Pixels(point(px(0.0), px(25.0))),
            1000,
            false,
        );
        assert_eq!(s1, None);
        assert!(!t1.notched);

        // Second small event crosses the 48 * 0.95 threshold.
        let (t2, s2) = turn_wheel(
            Some(t1),
            ScrollDelta::Pixels(point(px(0.0), px(25.0))),
            1020,
            false,
        );
        assert_eq!(s2, Some(ZoomStep::In));

        // Events within SMOOTH_STEP_GAP_MS (250ms) are throttled.
        let (t3, s3) = turn_wheel(
            Some(t2),
            ScrollDelta::Pixels(point(px(0.0), px(80.0))),
            1150,
            false,
        );
        assert_eq!(s3, None);

        // After the gap, reversing direction resets sum and steps out once past threshold.
        let (t4, s4) = turn_wheel(
            Some(t3),
            ScrollDelta::Pixels(point(px(0.0), px(-30.0))),
            1300,
            false,
        );
        assert_eq!(s4, None);
        let (_, s5) = turn_wheel(
            Some(t4),
            ScrollDelta::Pixels(point(px(0.0), px(-25.0))),
            1330,
            false,
        );
        assert_eq!(s5, Some(ZoomStep::Out));
    }

    #[test]
    fn pause_clears_accumulated_smooth_scroll_delta() {
        let (t1, s1) = turn_wheel(
            None,
            ScrollDelta::Pixels(point(px(0.0), px(40.0))),
            1000,
            false,
        );
        assert_eq!(s1, None);
        // Pause >= 300ms drops the previous 40px accumulation.
        let (_, s2) = turn_wheel(
            Some(t1),
            ScrollDelta::Pixels(point(px(0.0), px(20.0))),
            1350,
            false,
        );
        assert_eq!(s2, None);
    }
}
