//! A pulse travels out from the fox, the agent mark and the inline status dots.
use super::Theme;
use gpui::{
    Animation, AnimationExt, Bounds, Div, ElementId, canvas, div, fill, point, prelude::*, px, size,
};
use std::time::Duration;

// Share the turn indicators' 60 ms wakeups. Only the short entrance runs at vsync.
pub(crate) const PERIOD_MS: u64 = 1440;
const STEPS: usize = (PERIOD_MS / 60) as usize;
const DOTS: usize = 6;

pub(crate) fn pulse(phase: f32, delay: f32) -> f32 {
    let distance = ((phase - delay + 0.5).rem_euclid(1.) - 0.5).abs();
    let weight = (1. - distance / 0.32).max(0.);
    weight * weight * (3. - 2. * weight)
}

pub(crate) fn mark(id: impl Into<ElementId>, emblem: impl IntoElement, edge: f32, t: Theme) -> Div {
    let scale = t.ui_scale();
    let color = t.c("thread-fox");
    let trail = move |phase: f32| {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let center = bounds.center();
                let available = (bounds.size.width.as_f32() - edge) / 2.;
                // GPUI snaps each edge separately. Vary only ink so small circles
                // cannot wobble by a device pixel at fractional display scales.
                let radius = px(2. * scale);
                let diameter = radius * 2.;
                for i in 0..DOTS {
                    let x = (12. + 8. * i as f32) * scale;
                    if x + 3. * scale > available {
                        break;
                    }
                    let level = if t.reduce_motion {
                        0.
                    } else {
                        pulse(phase, i as f32 / 9.)
                    };
                    let taper = 1. - i as f32 * 0.12;
                    let ink = color.opacity((0.24 + 0.76 * level) * taper);
                    for side in [-1., 1.] {
                        let offset = point(px(side * (edge / 2. + x)) - radius, -radius);
                        let dot = Bounds::new(center + offset, size(diameter, diameter));
                        window.paint_quad(fill(dot, ink).corner_radii(radius));
                    }
                }
            },
        )
        .size_full()
    };
    let layer = div().absolute().inset_0();
    let dots = if t.reduce_motion {
        layer.child(trail(0.)).into_any_element()
    } else {
        layer
            .with_animation(
                id,
                Animation::new(Duration::from_millis(PERIOD_MS))
                    .repeat_synced()
                    .with_steps(STEPS),
                move |el, phase| el.child(trail(phase)),
            )
            .into_any_element()
    };
    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .w(px(edge + 112. * scale))
        .max_w_full()
        .h(px(edge))
        .flex_none()
        .child(dots)
        .child(emblem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_pulse_moves_outward_without_a_jump_at_the_loop_seam() {
        let mut previous_peak = None;
        for i in 0..DOTS {
            let delay = i as f32 / 9.;
            let sample = |step: usize| pulse(step as f32 / STEPS as f32, delay);
            let mut peak = 0;
            for step in 0..STEPS {
                assert!((0.0..=1.).contains(&sample(step)));
                assert!((sample(step) - sample(step + 1)).abs() < 0.2);
                if sample(step) > sample(peak) {
                    peak = step;
                }
            }
            assert!(sample(peak) > 0.98);
            assert!(previous_peak.is_none_or(|last| peak > last));
            previous_peak = Some(peak);
            assert!((sample(0) - sample(STEPS)).abs() < 1e-6);
        }
    }
}
