//! Soft fields from the v0.2.0 new-session shader. GPUI scales a small
//! BGRA texture, so the CPU cost is independent of the monitor's DPI.
use gpui::RenderImage;
use image::{Frame, Rgba, RgbaImage};
use std::sync::Arc;

use super::palette::Palette;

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

// Every sample in a lattice cell shares the eight gradient vectors. Cache
// just the two adjacent time slices for the visible portion of each field.
struct Noise {
    cells: Vec<[[f32; 3]; 2]>,
    stride: usize,
    origin: [f32; 2],
    scale: f32,
    z: f32,
    blend: f32,
}

impl Noise {
    fn new([x, y, w, h]: [f32; 4], scale: f32, time: f32) -> Self {
        let origin = [(x / scale).floor(), (y / scale).floor()];
        let stride = (w / scale).ceil() as usize + 2;
        let rows = (h / scale).ceil() as usize + 2;
        let mut cells = Vec::with_capacity(stride * rows);
        for j in 0..rows {
            for i in 0..stride {
                let x = origin[0] + i as f32;
                let y = origin[1] + j as f32;
                cells.push([
                    gradient(x, y, time.floor()),
                    gradient(x, y, time.floor() + 1.),
                ]);
            }
        }
        let z = time.fract();
        Self {
            cells,
            stride,
            origin,
            scale,
            z,
            blend: fade(z),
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
            let [a, b] = self.cells[i + offset];
            mix(
                a[0] * dx + a[1] * dy + a[2] * self.z,
                b[0] * dx + b[1] * dy + b[2] * (self.z - 1.),
                self.blend,
            )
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
        let t = light.time * 0.32;
        let swell = Noise::new(self.region, 330., t * 0.5);
        let fine = Noise::new(self.region, 170., t * 0.7 + 5.);
        let drift = Noise::new(self.region, 420., t * 0.4 + 11.);
        let [px, py, presence] = light.pointer;
        let (px, py) = (px * presence, py * presence);
        let lean = px.hypot(py);
        let (sin, cos) = (0.35 * (t * 0.35).sin() + 0.25).sin_cos();
        const MAX_WIDTH: usize = 208;
        const MAX_HEIGHT: usize = 160;
        let width = (w / 7.).ceil().clamp(1., MAX_WIDTH as f32) as u32;
        let height = (h / 7.).ceil().clamp(1., MAX_HEIGHT as f32) as u32;
        // A column or row shares its lattice offsets and weights across all pixels.
        let fields = [&swell, &fine, &drift];
        let axis = |axis, origin: f32, step: f32| {
            move |i: usize| {
                let p = origin + (i as f32 + 0.5) * step;
                (p, fields.map(|field| field.coordinate(axis, p)))
            }
        };
        let cols: [_; MAX_WIDTH] = std::array::from_fn(axis(0, left, w / width as f32));
        let rows: [_; MAX_HEIGHT] = std::array::from_fn(axis(1, top, h / height as f32));
        let image = RgbaImage::from_fn(width, height, |i, j| {
            let (x, [sx, fx, drift_x]) = cols[i as usize];
            let (y, [sy, fy, drift_y]) = rows[j as usize];
            let dx = (x.abs() - 320. + self.radius).max(0.);
            let dy = (y.abs() - self.half_height + self.radius).max(0.);
            let away = (dx.hypot(dy) - self.radius).max(0.);
            let edge = if away == 0. {
                1.
            } else {
                let bulge = swell.sample(sx, sy) + 0.3 * fine.sample(fx, fy);
                let toward = if lean == 0. {
                    0.
                } else {
                    (x * px + y * py) / (x.hypot(y) * lean + 1.)
                };
                let reach =
                    (104. + 105. * bulge + 34. * toward * presence) * mix(0.35, 1., light.open);
                (-(away / reach.max(44.)).powf(1.1)).exp()
            };
            let wide = (-1.6 * ((x / 560.).powi(2) + (y / 330.).powi(2))).exp();
            let above_list = mix(1., 0.62, smooth(40., 150., y) * smooth(620., 120., x.abs()));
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
}
