//! Soft fields from the v0.2.0 new-session shader. GPUI scales a small
//! BGRA texture, so the CPU cost is independent of the monitor's DPI.
use gpui::RenderImage;
use image::{Frame, Rgba, RgbaImage};
use std::sync::Arc;

use super::palette::Palette;

// Pad the uploaded texture by one texel on every side and crop back to the
// interior in `paint_image`. GPUI packs small images into a shared atlas with
// zero inter-tile padding and bilinearly filters across `[0, 1]`, so an
// unpadded edge blends up to 50% of adjacent atlas tiles and flickers as
// consecutive glow frames move between atlas slots.
pub(super) const GUTTER: u32 = 1;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Surface {
    // Relative to the composer center, in units of 1/640 of its width.
    pub region: [f32; 4],
    pub half_height: f32,
    pub radius: f32,
    pub palette: Palette,
}

#[derive(Clone, Copy)]
pub(super) struct Light {
    pub time: f32,
    pub open: f32,
    pub strength: f32,
    pub pointer: [f32; 3],
}

fn mix(a: f32, b: f32, weight: f32) -> f32 {
    a + (b - a) * weight
}

pub(super) fn smooth(a: f32, b: f32, value: f32) -> f32 {
    let k = ((value - a) / (b - a)).clamp(0., 1.);
    k * k * (3. - 2. * k)
}

fn fade(x: f32) -> f32 {
    x * x * x * (x * (x * 6. - 15.) + 10.)
}

fn gradient(x: f32, y: f32, z: f32) -> [f32; 3] {
    [
        127.1 * x + 311.7 * y + 74.7 * z,
        269.5 * x + 183.3 * y + 246.1 * z,
        113.5 * x + 271.9 * y + 124.6 * z,
    ]
    .map(|dot| {
        let value = dot.sin() * 43_758.547;
        2. * (value - value.floor()) - 1.
    })
}

#[derive(Clone, Copy)]
struct Coordinate {
    cell: usize,
    delta: f32,
    weight: f32,
}

// Time is constant across a frame. Blend the two time slices once per
// lattice point, leaving only the spatial dot product for each pixel.
struct Noise {
    cells: Vec<[f32; 3]>,
    stride: usize,
    origin: [f32; 2],
    scale: f32,
}

impl Noise {
    fn new([x, y, w, h]: [f32; 4], scale: f32, time: f32) -> Self {
        let origin = [(x / scale).floor(), (y / scale).floor()];
        let stride = (w / scale).ceil() as usize + 2;
        let rows = (h / scale).ceil() as usize + 2;
        let z = time.fract();
        let blend = fade(z);
        let mut cells = Vec::with_capacity(stride * rows);
        for j in 0..rows {
            for i in 0..stride {
                let x = origin[0] + i as f32;
                let y = origin[1] + j as f32;
                let a = gradient(x, y, time.floor());
                let b = gradient(x, y, time.floor() + 1.);
                cells.push([
                    mix(a[0], b[0], blend),
                    mix(a[1], b[1], blend),
                    mix(a[2] * z, b[2] * (z - 1.), blend),
                ]);
            }
        }
        Self {
            cells,
            stride,
            origin,
            scale,
        }
    }

    fn coordinate(&self, axis: usize, position: f32) -> Coordinate {
        let value = position / self.scale - self.origin[axis];
        let delta = value.fract();
        Coordinate {
            cell: value as usize,
            delta,
            weight: fade(delta),
        }
    }

    fn sample(&self, col: Coordinate, row: Coordinate) -> f32 {
        let i = row.cell * self.stride + col.cell;
        let (x, y) = (col.delta, row.delta);
        let corner = |offset: usize, dx: f32, dy: f32| {
            let [gx, gy, bias] = self.cells[i + offset];
            gx * dx + gy * dy + bias
        };
        let u = col.weight;
        mix(
            mix(corner(0, x, y), corner(1, x - 1., y), u),
            mix(
                corner(self.stride, x, y - 1.),
                corner(self.stride + 1, x - 1., y - 1.),
                u,
            ),
            row.weight,
        )
    }
}

impl Surface {
    pub fn draw(self, light: Light) -> Arc<RenderImage> {
        let [left, top, w, h] = self.region;
        const MAX_WIDTH: usize = 208;
        const MAX_HEIGHT: usize = 160;
        const PAD: usize = GUTTER as usize;
        let width = (w / 7.).ceil().clamp(1., MAX_WIDTH as f32) as u32;
        let height = (h / 7.).ceil().clamp(1., MAX_HEIGHT as f32) as u32;
        let step_x = w / width as f32;
        let step_y = h / height as f32;
        let pad_x = step_x * GUTTER as f32;
        let pad_y = step_y * GUTTER as f32;
        let padded_left = left - pad_x;
        let padded_top = top - pad_y;
        let padded_region = [padded_left, padded_top, w + 2. * pad_x, h + 2. * pad_y];
        let t = light.time * 0.32;
        let swell = Noise::new(padded_region, 330., t * 0.5);
        let fine = Noise::new(padded_region, 170., t * 0.7 + 5.);
        let drift = Noise::new(padded_region, 420., t * 0.4 + 11.);
        let [px, py, presence] = light.pointer;
        let (px, py) = (px * presence, py * presence);
        let lean = px.hypot(py);
        let (sin, cos) = (0.35 * (t * 0.35).sin() + 0.25).sin_cos();
        let padded_width = width + 2 * GUTTER;
        let padded_height = height + 2 * GUTTER;
        // The broad glow is a separable Gaussian. Sample its two axes
        // alongside the lattice coordinates, once per column and row.
        let fields = [&swell, &fine, &drift];
        let axis = |axis, origin: f32, step: f32| {
            move |i: usize| {
                let p = origin + (i as f32 + 0.5) * step;
                let (spread, fade) = if axis == 0 {
                    (560., smooth(620., 120., p.abs()))
                } else {
                    (330., smooth(40., 150., p))
                };
                let wide = (-1.6 * (p / spread).powi(2)).exp();
                (p, fields.map(|field| field.coordinate(axis, p)), wide, fade)
            }
        };
        let cols: [_; MAX_WIDTH + 2 * PAD] = std::array::from_fn(axis(0, padded_left, step_x));
        let rows: [_; MAX_HEIGHT + 2 * PAD] = std::array::from_fn(axis(1, padded_top, step_y));
        let image = RgbaImage::from_fn(padded_width, padded_height, |i, j| {
            let (x, [sx, fx, drift_x], wide_x, fade_x) = cols[i as usize];
            let (y, [sy, fy, drift_y], wide_y, fade_y) = rows[j as usize];
            let dx = (x.abs() - 320. + self.radius).max(0.);
            let dy = (y.abs() - self.half_height + self.radius).max(0.);
            let away = ((dx * dx + dy * dy).sqrt() - self.radius).max(0.);
            let edge = if away == 0. {
                1.
            } else {
                let bulge = swell.sample(sx, sy) + 0.3 * fine.sample(fx, fy);
                let toward = if lean == 0. {
                    0.
                } else {
                    (x * px + y * py) / ((x * x + y * y).sqrt() * lean + 1.)
                };
                let reach =
                    (104. + 105. * bulge + 34. * toward * presence) * mix(0.35, 1., light.open);
                (-(away / reach.max(44.)).powf(1.1)).exp()
            };
            let wide = wide_x * wide_y;
            let above_list = mix(1., 0.62, fade_y * fade_x);
            let alpha = (edge * 0.36 + wide * 0.1) * above_list * light.strength;
            let along = x / 400. * cos + y / 260. * sin + 0.75 * drift.sample(drift_x, drift_y);
            let [r, g, b] = self.palette.color(smooth(-1.15, 1.15, along));
            Rgba([b, g, r, (alpha * 255.).round() as u8])
        });
        Arc::new(RenderImage::new([Frame::new(image)]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_noise_crosses_cell_boundaries_without_a_seam() {
        let field = Noise::new([-510., -300., 1020., 600.], 170., 7.25);
        let sample = |x| field.sample(field.coordinate(0, x), field.coordinate(1, -14.));
        for x in [-340., -170., 0., 170., 340.] {
            assert!((sample(x - 0.01) - sample(x + 0.01)).abs() < 0.001);
        }
    }

    #[test]
    fn animation_stays_continuous_when_the_time_slice_changes() {
        let sample = |time| {
            let field = Noise::new([-510., -300., 1020., 600.], 170., time);
            field.sample(field.coordinate(0, -111.), field.coordinate(1, 123.))
        };
        let boundary = sample(8.);
        assert!((sample(7.9999) - boundary).abs() < 0.001);
        assert!((sample(8.0001) - boundary).abs() < 0.001);
        assert!((sample(8.5) - boundary).abs() > 0.001);
    }

    #[test]
    fn clipping_the_glow_preserves_the_noise_at_shared_positions() {
        let full = Noise::new([-510., -300., 1020., 600.], 170., 7.25);
        let clipped = Noise::new([-125., -80., 420., 280.], 170., 7.25);
        for x in [-100., 0., 240.] {
            for y in [-60., 50., 190.] {
                let sample =
                    |field: &Noise| field.sample(field.coordinate(0, x), field.coordinate(1, y));
                assert!((sample(&full) - sample(&clipped)).abs() < 0.00001);
            }
        }
    }

    #[test]
    fn drawn_surface_includes_continuous_one_texel_gutter_across_sizes() {
        let palette = Palette::new(crate::Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        });
        let light = Light {
            time: 42.,
            open: 1.,
            strength: 1.,
            pointer: [0.; 3],
        };
        for (region, expected_w, expected_h) in [
            ([-2., -2., 4., 4.], 1 + 2 * GUTTER, 1 + 2 * GUTTER),
            (
                [-500., -300., 1000., 600.],
                143 + 2 * GUTTER,
                86 + 2 * GUTTER,
            ),
            (
                [-1200., -900., 2400., 1800.],
                208 + 2 * GUTTER,
                160 + 2 * GUTTER,
            ),
        ] {
            let image = Surface {
                region,
                half_height: 56.,
                radius: 16.,
                palette,
            }
            .draw(light);
            let size = image.size(0);
            assert_eq!(size.width.0 as u32, expected_w);
            assert_eq!(size.height.0 as u32, expected_h);
            let bytes = image.as_bytes(0).expect("single frame");
            let w = size.width.0 as usize;
            let mid_y = size.height.0 as usize / 2;
            let px = |x: usize, y: usize| -> [u8; 4] {
                let offset = (y * w + x) * 4;
                bytes[offset..offset + 4].try_into().unwrap()
            };
            // Gutter texels continue the field smoothly without sharp jumps at the edges.
            for (gutter, inner) in [
                (px(0, mid_y), px(1, mid_y)),
                (px(w - 1, mid_y), px(w - 2, mid_y)),
            ] {
                for ch in 0..4 {
                    assert!(gutter[ch].abs_diff(inner[ch]) <= 12);
                }
            }
        }
    }
}
