//! Compare two actual window captures at their original resolution.
use image::{ImageFormat, ImageReader, RgbaImage};
use serde::Serialize;
use std::{env, error::Error, fs::File, io::BufReader, path::Path, process::ExitCode};

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Comparison {
    reference: (u32, u32),
    gpui: (u32, u32),
    compared: u64,
    reference_only: u64,
    gpui_only: u64,
    changed_rgb: u64,
    channel_delta_at_least_32: u64,
    changed_alpha: u64,
}

impl Comparison {
    fn identical(&self) -> bool {
        self.reference == self.gpui && self.changed_rgb == 0 && self.changed_alpha == 0
    }
}

fn compare(reference: &RgbaImage, gpui: &RgbaImage) -> Comparison {
    // At fractional DPI, the clients may round the same size differently.
    // Keep the top left fixed and count each unmatched strip separately.
    let width = reference.width().min(gpui.width());
    let height = reference.height().min(gpui.height());
    let area = |w: u32, h: u32| u64::from(w) * u64::from(h);
    let compared = area(width, height);
    let mut result = Comparison {
        reference: reference.dimensions(),
        gpui: gpui.dimensions(),
        compared,
        reference_only: area(reference.width(), reference.height()) - compared,
        gpui_only: area(gpui.width(), gpui.height()) - compared,
        ..Default::default()
    };
    for (left, right) in reference.rows().zip(gpui.rows()) {
        for (a, b) in left.zip(right) {
            result.changed_rgb += u64::from(a.0[..3] != b.0[..3]);
            result.channel_delta_at_least_32 +=
                u64::from((0..3).any(|i| a[i].abs_diff(b[i]) >= 32));
            result.changed_alpha += u64::from(a[3] != b[3]);
        }
    }
    result
}

fn screenshot(path: &Path) -> Result<RgbaImage, Box<dyn Error>> {
    let file = BufReader::new(File::open(path)?);
    let image = ImageReader::with_format(file, ImageFormat::Png).decode()?;
    if image.color().bytes_per_pixel() > image.color().channel_count() {
        return Err("Use 8-bit PNG captures to avoid losing precision".into());
    }
    Ok(image.into_rgba8())
}

fn run() -> Result<ExitCode, Box<dyn Error>> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let [left, right] = args.as_slice() else {
        return Err("Usage: compare REFERENCE.png GPUI.png".into());
    };
    let result = compare(&screenshot(left.as_ref())?, &screenshot(right.as_ref())?);
    println!("{}", serde_json::to_string(&result)?);
    Ok(if result.identical() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    run().unwrap_or_else(|error| {
        eprintln!("Cannot compare captures: {error}");
        ExitCode::from(2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn counts_each_changed_pixel_once_and_checks_the_threshold_in_each_channel() {
        let left = RgbaImage::new(3, 1);
        let mut right = left.clone();
        assert!(compare(&left, &right).identical());
        right.put_pixel(0, 0, Rgba([31, 31, 31, 0]));
        right.put_pixel(1, 0, Rgba([0, 0, 32, 0]));
        right.put_pixel(2, 0, Rgba([255, 255, 255, 0]));
        let result = compare(&left, &right);
        assert_eq!(result.changed_rgb, 3);
        assert_eq!(result.channel_delta_at_least_32, 2);
        assert!(!result.identical());
    }

    #[test]
    fn unmatched_edges_are_reported_without_shifting_later_rows() {
        let mut left = RgbaImage::new(3, 2);
        let mut right = RgbaImage::new(2, 3);
        for image in [&mut left, &mut right] {
            image.put_pixel(1, 1, Rgba([100, 150, 210, 255]));
        }
        let result = compare(&left, &right);
        assert_eq!(result.compared, 4);
        assert_eq!((result.reference_only, result.gpui_only), (2, 2));
        assert_eq!((result.changed_rgb, result.changed_alpha), (0, 0));
        assert!(!result.identical());
    }

    #[test]
    fn differing_alpha_alone_fails_exact_comparison() {
        let left = RgbaImage::new(1, 1);
        let right = RgbaImage::from_pixel(1, 1, Rgba([0, 0, 0, 1]));
        let result = compare(&left, &right);
        assert_eq!((result.changed_rgb, result.changed_alpha), (0, 1));
        assert!(!result.identical());
    }
}
