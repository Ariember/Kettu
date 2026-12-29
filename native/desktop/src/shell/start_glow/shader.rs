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

    fn sample(&self, x: f32, y: f32) -> f32 {
        let x = x / self.scale - self.origin[0];
        let y = y / self.scale - self.origin[1];
        let i = (y as usize) * self.stride + x as usize;
        let (x, y) = (x.fract(), y.fract());
        let corner = |offset: usize, dx: f32, dy: f32| {
            let [a, b] = self.cells[i + offset];
            mix(
                a[0] * dx + a[1] * dy + a[2] * self.z,
                b[0] * dx + b[1] * dy + b[2] * (self.z - 1.),
                self.blend,
            )
        };
        let u = fade(x);
        mix(
            mix(corner(0, x, y), corner(1, x - 1., y), u),
            mix(
                corner(self.stride, x, y - 1.),
                corner(self.stride + 1, x - 1., y - 1.),
                u,
            ),
            fade(y),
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
        let width = (w / 7.).ceil().clamp(1., 208.) as u32;
        let height = (h / 7.).ceil().clamp(1., 160.) as u32;
        let image = RgbaImage::from_fn(width, height, |i, j| {
            let x = left + (i as f32 + 0.5) * (w / width as f32);
            let y = top + (j as f32 + 0.5) * (h / height as f32);
            let bulge = swell.sample(x, y) + 0.3 * fine.sample(x, y);
            let toward = (x * px + y * py) / (x.hypot(y) * lean + 1.);
            let reach = (104. + 105. * bulge + 34. * toward * presence) * mix(0.35, 1., light.open);
            let dx = (x.abs() - 320. + self.radius).max(0.);
            let dy = (y.abs() - self.half_height + self.radius).max(0.);
            let away = (dx.hypot(dy) - self.radius).max(0.);
            let edge = (-(away / reach.max(44.)).powf(1.1)).exp();
            let wide = (-1.6 * ((x / 560.).powi(2) + (y / 330.).powi(2))).exp();
            let above_list = mix(1., 0.62, smooth(40., 150., y) * smooth(620., 120., x.abs()));
            let alpha = (edge * 0.36 + wide * 0.1) * above_list * light.strength;
            let along = x / 400. * cos + y / 260. * sin + 0.75 * drift.sample(x, y);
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
        for x in [-340., -170., 0., 170., 340.] {
            assert!((field.sample(x - 0.01, -14.) - field.sample(x + 0.01, -14.)).abs() < 0.001);
        }
    }
}
