use std::{cell::Cell, time::Instant};

use gpui::{
    App, HitboxBehavior, Hsla, Rgba, Transformation, Window, canvas, fill, point, prelude::*, px,
    radians, size,
};

use crate::{
    host::live::ModeLook,
    shell::glide::bezier,
    ui::{Glyph, Theme, motion::Tween},
};

// Keep the hit target and the text stationary as the background changes.
pub(super) fn button_fill(
    idle: Hsla,
    hover: Hsla,
    radius: f32,
    duration: f32,
    t: Theme,
) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hit, window, cx| {
            let color = if hit.is_hovered(window) { hover } else { idle }.to_rgb();
            let target = [color.r, color.g, color.b, color.a];
            let now = Instant::now();
            let state = window
                .use_keyed_state("button-fill", cx, |_, _| Cell::new(Tween::new(target, now)));
            let mut fade = state.read(cx).get();
            let ([r, g, b, a], moving) = fade.sample(
                target,
                now,
                duration,
                [0.25, 0.1, 0.25, 1.],
                t.reduce_motion,
            );
            state.read(cx).set(fade);
            if moving {
                window.request_animation_frame();
            }
            if a > 0. {
                window.paint_quad(
                    fill(bounds, Rgba { r, g, b, a })
                        .corner_radii(px(radius).min(bounds.size.height / 2.)),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

#[derive(Clone, Copy)]
struct PermissionChange {
    look: ModeLook,
    start: Option<Instant>,
}

#[derive(Clone, Copy)]
pub(super) struct PermissionFace {
    pub(super) opacity: f32,
    logo: f32,
}

impl PermissionChange {
    fn sample(&mut self, look: ModeLook, now: Instant, reduced: bool) -> PermissionFace {
        if look != self.look {
            self.look = look;
            self.start = Some(now);
        }
        let elapsed = self.start.map_or(f32::INFINITY, |start| {
            now.saturating_duration_since(start).as_secs_f32() * 1000.
        });
        if reduced || elapsed >= 520. {
            self.start = None;
            return PermissionFace {
                opacity: 1.,
                logo: 1.,
            };
        }
        let ease = |ms| bezier(elapsed / ms, [0.25, 1., 0.5, 1.]);
        PermissionFace {
            opacity: ease(460.),
            logo: ease(520.),
        }
    }
}

impl PermissionFace {
    pub(super) fn new(
        session: usize,
        look: ModeLook,
        t: Theme,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let state = window.use_keyed_state(("permission-face", session), cx, |_, _| {
            Cell::new(PermissionChange { look, start: None })
        });
        let mut change = state.read(cx).get();
        let face = change.sample(look, Instant::now(), t.reduce_motion);
        state.read(cx).set(change);
        if change.start.is_some() {
            window.request_animation_frame();
        }
        face
    }

    pub(super) fn icon(self, glyph: Glyph) -> Glyph {
        if self.logo >= 1. {
            return glyph;
        }
        let scale = 0.6 + 0.4 * self.logo;
        glyph.with_transformation(
            Transformation::scale(size(scale, scale))
                .with_rotation(radians((-12_f32).to_radians() * (1. - self.logo)))
                .with_translation(point(px(0.), px(6. * (1. - self.opacity))))
                .with_alpha(self.logo * self.opacity),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_a_permission_change_animates_and_reduced_motion_settles_immediately() {
        let now = Instant::now();
        let mut change = PermissionChange {
            look: ModeLook::Asks,
            start: None,
        };
        let mut sample =
            |look, ms, reduced| change.sample(look, now + Duration::from_millis(ms), reduced);
        assert_eq!(sample(ModeLook::Asks, 0, false).opacity, 1.);
        assert_eq!(sample(ModeLook::Edits, 5, false).opacity, 0.);
        let mid = sample(ModeLook::Edits, 85, false);
        assert!(mid.opacity > mid.logo && mid.opacity < 1. && mid.logo > 0.);
        assert_eq!(sample(ModeLook::Edits, 530, false).logo, 1.);
        assert_eq!(sample(ModeLook::Plan, 540, true).opacity, 1.);
        assert_eq!(sample(ModeLook::Plan, 541, false).logo, 1.);
        assert!(change.start.is_none());
    }
}
