//! Relative OKLCH colors from new-session.css, including theme overrides.
use super::shader::smooth;
use crate::Theme;
use gpui::Hsla;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Palette([[f32; 3]; 4]);

fn hue(color: Hsla) -> f32 {
    let rgb = color.to_rgb();
    let [r, g, b] = [rgb.r, rgb.g, rgb.b].map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let b = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    if a.abs() + b.abs() < 0.00001 {
        0.
    } else {
        b.atan2(a).to_degrees()
    }
}

fn oklch(lightness: f32, chroma: f32, hue: f32) -> [f32; 3] {
    let (sin, cos) = hue.to_radians().sin_cos();
    let (a, b) = (chroma * cos, chroma * sin);
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
    .map(|v| {
        let v = v.clamp(0., 1.);
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }
    })
}

impl Palette {
    pub fn new(theme: Theme) -> Self {
        let cool = hue(theme.c("control-on"));
        let warm = hue(theme.c("send"));
        Self(if theme.dark {
            [
                oklch(0.62, 0.2, cool),
                oklch(0.59, 0.21, cool + 24.),
                oklch(0.66, 0.17, warm - 38.),
                oklch(0.73, 0.19, warm - 10.),
            ]
        } else {
            [
                oklch(0.7, 0.17, cool),
                oklch(0.68, 0.16, cool + 26.),
                oklch(0.78, 0.14, warm - 38.),
                oklch(0.81, 0.13, warm + 20.),
            ]
        })
    }

    pub fn color(self, x: f32) -> [u8; 3] {
        let (i, k) = if x < 0.4 {
            (0, smooth(0., 0.4, x))
        } else if x < 0.72 {
            (1, smooth(0.4, 0.72, x))
        } else {
            (2, smooth(0.72, 1., x))
        };
        let [a, b] = [self.0[i], self.0[i + 1]];
        std::array::from_fn(|j| ((a[j] + (b[j] - a[j]) * k) * 255.).round() as u8)
    }
}
