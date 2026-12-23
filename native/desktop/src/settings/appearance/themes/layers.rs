//! Mirrors ThemeRegionBackground: media is behind the content and has
//! separate fit, position and opacity from the optional overlay.
use super::*;
use art::Layer;
use gpui::{Bounds, DevicePixels, ObjectFit, Pixels, RenderImage, Size, canvas, point, rgba, size};
use std::time::Duration;

fn position(value: &str) -> (f32, f32) {
    let percent = |v: &str| {
        v.strip_suffix('%')?
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0., 100.) / 100.)
    };
    if let Some((x, y)) = value.split_once(' ')
        && let Some(x) = percent(x)
        && let Some(y) = percent(y)
    {
        return (x, y);
    }
    let mut out = (0.5, 0.5);
    for keyword in value.split_ascii_whitespace() {
        match keyword {
            "left" => out.0 = 0.,
            "right" => out.0 = 1.,
            "top" => out.1 = 0.,
            "bottom" => out.1 = 1.,
            _ => (),
        }
    }
    out
}

fn fitted(
    bounds: Bounds<Pixels>,
    target: Size<DevicePixels>,
    fit: &str,
    x: f32,
    y: f32,
) -> Bounds<Pixels> {
    let fit = match fit {
        "contain" => ObjectFit::Contain,
        "fill" => ObjectFit::Fill,
        _ => ObjectFit::Cover,
    };
    let mut image = fit.get_bounds(bounds, target);
    image.origin = bounds.origin
        + point(
            (bounds.size.width - image.size.width) * x,
            (bounds.size.height - image.size.height) * y,
        );
    image
}

fn delay_ms(image: &RenderImage, i: usize) -> u128 {
    let (num, den) = image.delay(i).numer_denom_ms();
    let delay = u128::from(num) / u128::from(den.max(1));
    if delay < 10 { 100 } else { delay }
}

fn animated_frame(image: &RenderImage, elapsed: Duration) -> usize {
    let n = image.frame_count();
    if n <= 1 {
        return 0;
    }
    let cycle = (0..n).map(|i| delay_ms(image, i)).sum::<u128>();
    let mut offset = elapsed.as_millis() % cycle;
    for i in 0..n {
        let delay = delay_ms(image, i);
        if offset < delay {
            return i;
        }
        offset -= delay;
    }
    0
}

fn tile_axis(area: f32, nominal: u32, block: i32, position: f32) -> (f32, usize) {
    let span = block.max(1) as f32;
    let offset = -((nominal as f32 - area) * position).rem_euclid(nominal.max(1) as f32);
    (offset, ((area - offset) / span).ceil() as usize)
}

fn should_animate_layer(
    frames: usize,
    reduce_motion: bool,
    background_motion: bool,
    window_active: bool,
) -> bool {
    frames > 1 && !reduce_motion && (background_motion || window_active)
}

impl Layer {
    fn paint(self, t: Theme, radius: f32, background_motion: bool) -> Div {
        let image = if t.reduce_transparency {
            self.image
        } else {
            self.blurred.unwrap_or(self.image)
        };
        let spec = self.spec;
        let (x, y) = position(&spec.position);
        let mut background = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .rounded(px(radius));
        if spec.opacity > 0. {
            let repeat = spec.fit == "tile";
            background = background.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let frame = if should_animate_layer(
                            image.frame_count(),
                            t.reduce_motion,
                            background_motion,
                            window.is_window_active(),
                        ) {
                            window.request_animation_frame();
                            animated_frame(&image, self.start.elapsed())
                        } else {
                            0
                        };
                        let target = image.size(frame);
                        let mut draw = |dest| {
                            if window
                                .paint_image(
                                    bounds,
                                    dest,
                                    gpui::Corners::all(px(radius)),
                                    image.clone(),
                                    frame,
                                    false,
                                )
                                .is_err()
                            {
                                eprintln!("Cannot paint theme background");
                            }
                        };
                        if repeat {
                            let (left, columns) = tile_axis(
                                bounds.size.width.as_f32(),
                                self.natural.0,
                                target.width.0,
                                x,
                            );
                            let (top, rows) = tile_axis(
                                bounds.size.height.as_f32(),
                                self.natural.1,
                                target.height.0,
                                y,
                            );
                            let (w, h) = (target.width.0 as f32, target.height.0 as f32);
                            for row in 0..rows {
                                for column in 0..columns {
                                    let origin = bounds.origin
                                        + point(
                                            px(left + w * column as f32),
                                            px(top + h * row as f32),
                                        );
                                    draw(Bounds::new(origin, size(px(w), px(h))));
                                }
                            }
                        } else {
                            draw(fitted(bounds, target, &spec.fit, x, y));
                        }
                    },
                )
                .size_full()
                .opacity(spec.opacity.clamp(0., 1.)),
            );
        }
        if let Some(rgb) = spec.overlay {
            let mut color = rgba(rgb);
            color.a *= spec.overlay_opacity.clamp(0., 1.);
            background = background.child(div().absolute().inset_0().rounded(px(radius)).bg(color));
        }
        background
    }
}

impl Package {
    pub(super) fn background(
        &self,
        region: &str,
        t: Theme,
        radius: f32,
        background_motion: bool,
    ) -> Option<Div> {
        self.art.layers[usize::from(t.dark)]
            .get(region)
            .cloned()
            .map(|layer| layer.paint(t, radius, background_motion))
    }
}

impl Settings {
    pub(crate) fn theme_background(&self, region: &str, t: Theme, radius: f32) -> Option<Div> {
        self.appearance
            .themes
            .active
            .background(region, t, radius, self.background_motion)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_motion_pauses_unfocused_layer_animations_unless_opted_in() {
        assert!(!should_animate_layer(1, false, true, true));
        assert!(should_animate_layer(4, false, false, true));
        assert!(!should_animate_layer(4, false, false, false));
        assert!(should_animate_layer(4, false, true, false));
        assert!(!should_animate_layer(4, true, true, true));
    }

    #[test]
    fn fit_preserves_corner_anchor_and_percentages() {
        let area = Bounds::new(point(px(10.), px(40.)), size(px(100.), px(100.)));
        let source = size(DevicePixels(200), DevicePixels(100));
        let (x, y) = position("right bottom");
        let cover = fitted(area, source, "cover", x, y);
        assert_eq!(cover.origin, point(px(-90.), px(40.)));
        let (x, y) = position("25% 75%");
        let contain = fitted(area, source, "contain", x, y);
        assert_eq!(contain.origin, point(px(10.), px(77.5)));
        assert_eq!(fitted(area, source, "fill", x, y), area);
        assert_eq!(position("center"), (0.5, 0.5));
        assert_eq!(position("left top"), (0., 0.));
        let (first, blocks) = tile_axis(600., 8, 256, 0.5);
        assert!(first <= 0. && first > -8.);
        assert!(first + blocks as f32 * 256. >= 600.);
    }
}
