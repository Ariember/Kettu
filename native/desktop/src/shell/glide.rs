//! Match side-panel-glide.ts and the kp-glide keyframes in affect.css.
//! Only clipping, placement and opacity change between frames. Text, editors
//! and virtual lists get their final width once, even when reversing a glide.
use crate::{Pane, layout::GAP};
use std::time::Instant;

const SPLIT_MS: f32 = 420.;
const OVERLAY_MS: f32 = 260.;

#[derive(Clone, Copy)]
struct Tween {
    start: Instant,
    open: bool,
    hidden: f32,
    opacity: f32,
    overlay: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Surface {
    pub pane: Option<Pane>,
    pub offset: f32,
    pub opacity: f32,
    pub closing: bool,
    pub moving: bool,
    pub wing: f32,
    pub clip: f32,
}

#[derive(Default)]
pub(crate) struct Glide {
    session: Option<usize>,
    held: Option<Pane>,
    shown: bool,
    tween: Option<Tween>,
}

// CSS cubic-bezier maps time on x to progress on y.
fn bezier(time: f32, [x1, y1, x2, y2]: [f32; 4]) -> f32 {
    if time <= 0. || time >= 1. {
        return time.clamp(0., 1.);
    }
    let at = |t: f32, a, b| 3. * (1. - t).powi(2) * t * a + 3. * (1. - t) * t * t * b + t.powi(3);
    let (mut left, mut right) = (0., 1.);
    for _ in 0..16 {
        let t = (left + right) * 0.5;
        if at(t, x1, x2) < time {
            left = t;
        } else {
            right = t;
        }
    }
    at((left + right) * 0.5, y1, y2)
}

impl Tween {
    fn sample(self, now: Instant) -> (f32, f32, bool) {
        let ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.;
        let duration = if self.overlay { OVERLAY_MS } else { SPLIT_MS };
        let fade = if !self.open {
            200.
        } else if self.overlay {
            220.
        } else {
            260.
        };
        let position = bezier(ms / duration, [0.22, 1., 0.36, 1.]);
        let alpha = bezier(ms / fade, [0.25, 0.1, 0.25, 1.]);
        let end = if self.open { 0. } else { 1. };
        (
            self.hidden + (end - self.hidden) * position,
            self.opacity + (1. - end - self.opacity) * alpha,
            ms >= duration,
        )
    }
}

impl Glide {
    pub(crate) fn held(&self) -> Option<Pane> {
        self.held
    }

    pub(super) fn update(
        &mut self,
        session: Option<usize>,
        pane: Option<Pane>,
        width: f32,
        overlay: bool,
        reduced: bool,
        now: Instant,
    ) -> Surface {
        let open = pane.is_some();
        if reduced
            || self.session != session
            || session.is_none()
            || self.tween.is_some_and(|anim| anim.overlay != overlay)
            || open && self.shown && pane != self.held
        {
            self.tween = None;
            self.held = pane;
        } else if open != self.shown {
            let (hidden, opacity, _) = self.tween.map(|anim| anim.sample(now)).unwrap_or(if open {
                (1., 0., false)
            } else {
                (0., 1., false)
            });
            self.tween = Some(Tween {
                start: now,
                open,
                hidden,
                opacity,
                overlay,
            });
            self.held = pane.or(self.held);
        }
        self.session = session;
        self.shown = open;
        if let Some(anim) = self.tween {
            let (hidden, opacity, done) = anim.sample(now);
            if !done {
                let offset = hidden * if anim.overlay { 16. } else { width + GAP };
                return Surface {
                    pane: self.held,
                    offset,
                    opacity,
                    closing: !open,
                    moving: true,
                    wing: if open && !overlay { offset } else { 0. },
                    clip: if !open && !overlay {
                        width + GAP - offset
                    } else {
                        0.
                    },
                };
            }
            self.held = pane;
            self.tween = None;
        }
        Surface {
            pane,
            opacity: 1.,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn reverses_without_a_jump_and_releases_the_hidden_pane() {
        let mut g = Glide::default();
        let mut now = Instant::now();
        assert!(!g.update(Some(1), None, 0., false, false, now).moving);
        let open = g.update(Some(1), Some(Pane::Board), 480., false, false, now);
        assert_eq!(open.wing, 488.);
        now += Duration::from_millis(60);
        let mid = g.update(Some(1), Some(Pane::Board), 480., false, false, now);
        assert!(mid.opacity > 0. && mid.opacity < 1.);
        assert!(mid.offset > 0. && mid.offset < open.offset);
        let close = g.update(Some(1), None, 480., false, false, now);
        assert_eq!(close.offset, mid.offset);
        assert_eq!(close.opacity, mid.opacity);
        assert!(close.closing);
        assert_eq!(close.pane, Some(Pane::Board));
        assert_eq!(close.clip + close.offset, 488.);
        now += Duration::from_millis(421);
        assert!(
            g.update(Some(1), None, 480., false, false, now)
                .pane
                .is_none()
        );
        assert!(g.held().is_none());
    }

    #[test]
    fn snaps_on_tab_or_session_change_and_respects_reduced_motion() {
        let mut g = Glide::default();
        let now = Instant::now();
        assert!(
            !g.update(Some(0), Some(Pane::Deck), 648., false, false, now)
                .moving
        );
        assert!(
            !g.update(Some(0), Some(Pane::Files), 480., false, false, now)
                .moving
        );
        assert!(!g.update(Some(1), None, 0., false, false, now).moving);
        assert_eq!(
            g.update(Some(1), Some(Pane::Files), 600., true, false, now)
                .offset,
            16.
        );
        assert!(!g.update(Some(1), None, 600., true, true, now).moving);
        assert!(g.held().is_none());
    }
}
