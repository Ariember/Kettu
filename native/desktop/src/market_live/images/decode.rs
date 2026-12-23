//! Background-thread decoding, validation, scaling, and dark/light contrast adaptation
//! for Marketplace images (`crate::market_live::images`).
//!
//! Mirrors upstream `src/agent-host/plugins/icon.ts`, `src/shared/avatar-packs.ts`, and
//! `SiteIconImage` (`poorOnTheme` CIE lightness check + `invert(1) hue-rotate(180deg)`).

use std::io::Cursor;
use std::sync::Arc;

use gpui::{Image, ImageFormat};
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader, Rgba, RgbaImage};

use crate::base64::decode_base64;

const MAX_ICON_BYTES: usize = 512 * 1024;
const MAX_PREVIEW_BYTES: usize = 5 * 1024 * 1024;
const MAX_AVATAR_BYTES: usize = 128 * 1024;

const ICON_MAX_EDGE: u32 = 128;
const AVATAR_MAX_EDGE: u32 = 128;
const PREVIEW_MAX_EDGE: u32 = 768;

const SAMPLE_EDGE: u32 = 32;
const MIN_CLEAR_RATIO: f32 = 0.10;
const MIN_POOR_RATIO: f32 = 0.85;
const DARK_BELOW_LSTAR: f32 = 35.0;
const LIGHT_ABOVE_LSTAR: f32 = 85.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DecodeKind {
    Icon,
    ThemeImage,
    AvatarPreview,
    Screenshot,
}

#[derive(Clone)]
pub(crate) struct DecodedAsset {
    pub(crate) light: Arc<Image>,
    pub(crate) dark: Arc<Image>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) full_bleed: bool,
    pub(crate) estimated_bytes: usize,
}

impl DecodedAsset {
    pub(crate) fn for_theme(&self, dark: bool) -> Arc<Image> {
        if dark {
            self.dark.clone()
        } else {
            self.light.clone()
        }
    }
}

/// Decodes a verified `data:image/...;base64,...` URL into a scaled GPUI `DecodedAsset`.
/// Must run on a background executor thread (never on the UI thread).
pub(super) fn decode_market_data_url(data_url: &str, kind: DecodeKind) -> Option<DecodedAsset> {
    let (header, encoded) = data_url.split_once(',')?;
    match kind {
        DecodeKind::AvatarPreview => decode_avatar_preview(header, encoded),
        DecodeKind::Icon => decode_icon(header, encoded),
        DecodeKind::ThemeImage | DecodeKind::Screenshot => decode_preview(header, encoded),
    }
}

fn raster_format_for_header(header: &str) -> Option<image::ImageFormat> {
    match header {
        "data:image/png;base64" => Some(image::ImageFormat::Png),
        "data:image/webp;base64" => Some(image::ImageFormat::WebP),
        "data:image/jpeg;base64" => Some(image::ImageFormat::Jpeg),
        _ => None,
    }
}

fn decode_raster(
    bytes: Vec<u8>,
    format: image::ImageFormat,
    max_dim: u32,
    max_alloc: u64,
) -> Option<DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_dim);
    limits.max_image_height = Some(max_dim);
    limits.max_alloc = Some(max_alloc);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    if decoded.width() == 0 || decoded.height() == 0 {
        return None;
    }
    Some(decoded)
}

fn encode_png(image: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn estimated_texture_bytes(
    width: u32,
    height: u32,
    encoded_bytes: usize,
    variants: usize,
) -> usize {
    let rgba_bytes = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4)
        .saturating_mul(variants);
    rgba_bytes.saturating_add(encoded_bytes)
}

fn decode_icon(header: &str, encoded: &str) -> Option<DecodedAsset> {
    let format = raster_format_for_header(header)?;
    let bytes = decode_base64(encoded, MAX_ICON_BYTES)?;
    let decoded = decode_raster(bytes, format, 2048, 32 * 1024 * 1024)?;

    let scaled = if decoded.width() > ICON_MAX_EDGE || decoded.height() > ICON_MAX_EDGE {
        decoded.thumbnail(ICON_MAX_EDGE, ICON_MAX_EDGE)
    } else {
        decoded
    };
    let width = scaled.width();
    let height = scaled.height();

    let (clear_ratio, poor_dark, poor_light) = analyze_theme_contrast(&scaled);
    let full_bleed = clear_ratio < MIN_CLEAR_RATIO;

    let base_png = encode_png(&scaled)?;
    let base_bytes = base_png.len();
    let base_img = Arc::new(Image::from_bytes(ImageFormat::Png, base_png));

    let (light, dark, encoded_bytes, variants) = if !full_bleed && (poor_dark || poor_light) {
        let inverted = DynamicImage::ImageRgba8(invert_lightness_hue_preserve(&scaled.to_rgba8()));
        let inv_png = encode_png(&inverted)?;
        let inv_bytes = inv_png.len();
        let inv_img = Arc::new(Image::from_bytes(ImageFormat::Png, inv_png));
        let light_img = if poor_light {
            inv_img.clone()
        } else {
            base_img.clone()
        };
        let dark_img = if poor_dark { inv_img } else { base_img.clone() };
        (light_img, dark_img, base_bytes.saturating_add(inv_bytes), 2)
    } else {
        (base_img.clone(), base_img, base_bytes, 1)
    };

    Some(DecodedAsset {
        light,
        dark,
        width,
        height,
        full_bleed,
        estimated_bytes: estimated_texture_bytes(width, height, encoded_bytes, variants),
    })
}

fn decode_preview(header: &str, encoded: &str) -> Option<DecodedAsset> {
    let format = raster_format_for_header(header)?;
    let bytes = decode_base64(encoded, MAX_PREVIEW_BYTES)?;
    let decoded = decode_raster(bytes, format, 4096, 64 * 1024 * 1024)?;

    let scaled = if decoded.width() > PREVIEW_MAX_EDGE || decoded.height() > PREVIEW_MAX_EDGE {
        decoded.thumbnail(PREVIEW_MAX_EDGE, PREVIEW_MAX_EDGE)
    } else {
        decoded
    };
    let width = scaled.width();
    let height = scaled.height();
    let png = encode_png(&scaled)?;
    let estimated_bytes = estimated_texture_bytes(width, height, png.len(), 1);
    let img = Arc::new(Image::from_bytes(ImageFormat::Png, png));

    Some(DecodedAsset {
        light: img.clone(),
        dark: img,
        width,
        height,
        full_bleed: true,
        estimated_bytes,
    })
}

fn decode_avatar_preview(header: &str, encoded: &str) -> Option<DecodedAsset> {
    match header {
        "data:image/svg+xml;base64" => {
            let bytes = decode_base64(encoded, MAX_AVATAR_BYTES)?;
            if !is_safe_svg_bytes(&bytes) {
                return None;
            }
            let estimated_bytes =
                estimated_texture_bytes(AVATAR_MAX_EDGE, AVATAR_MAX_EDGE, bytes.len(), 1);
            let img = Arc::new(Image::from_bytes(ImageFormat::Svg, bytes));
            Some(DecodedAsset {
                light: img.clone(),
                dark: img,
                width: AVATAR_MAX_EDGE,
                height: AVATAR_MAX_EDGE,
                full_bleed: true,
                estimated_bytes,
            })
        }
        "data:image/png;base64" | "data:image/webp;base64" => {
            let format = if header == "data:image/png;base64" {
                image::ImageFormat::Png
            } else {
                image::ImageFormat::WebP
            };
            let bytes = decode_base64(encoded, MAX_AVATAR_BYTES)?;
            let decoded = decode_raster(bytes, format, 1024, 16 * 1024 * 1024)?;
            let side = decoded.width().min(decoded.height());
            if side == 0 {
                return None;
            }
            let square = decoded.crop_imm(
                (decoded.width() - side) / 2,
                (decoded.height() - side) / 2,
                side,
                side,
            );
            let thumb = if side > AVATAR_MAX_EDGE {
                square.thumbnail(AVATAR_MAX_EDGE, AVATAR_MAX_EDGE)
            } else {
                square
            };
            let width = thumb.width();
            let height = thumb.height();
            let png = encode_png(&thumb)?;
            let estimated_bytes = estimated_texture_bytes(width, height, png.len(), 1);
            let img = Arc::new(Image::from_bytes(ImageFormat::Png, png));
            Some(DecodedAsset {
                light: img.clone(),
                dark: img,
                width,
                height,
                full_bleed: true,
                estimated_bytes,
            })
        }
        _ => None,
    }
}

pub(super) fn is_safe_svg_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let lower = text.trim().to_ascii_lowercase();
    if !lower.contains("<svg") || !lower.ends_with("</svg>") {
        return false;
    }
    for banned in [
        "<!doctype",
        "<!entity",
        "<script",
        "<foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "<image",
        "<use",
        "javascript:",
        "vbscript:",
        "data:text/html",
        "xlink:href",
        "onload=",
        "onerror=",
        "onclick=",
        "onmouseover=",
    ] {
        if lower.contains(banned) {
            return false;
        }
    }
    // Reject any embedded remote URLs except standard XML/SVG namespace declarations.
    let stripped = lower
        .replace("http://www.w3.org/2000/svg", "")
        .replace("https://www.w3.org/2000/svg", "")
        .replace("http://www.w3.org/1999/xlink", "");
    !(stripped.contains("http://") || stripped.contains("https://") || stripped.contains("url("))
}

fn srgb_to_linear(channel: u8) -> f32 {
    let c = f32::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Evaluates whether a sampled 32x32 icon has a transparent ground and mostly dark/light
/// pixels that would vanish on dark or light surfaces (mirrors upstream `SiteIconImage`).
pub(super) fn analyze_theme_contrast(image: &DynamicImage) -> (f32, bool, bool) {
    let sample = image
        .resize_exact(SAMPLE_EDGE, SAMPLE_EDGE, FilterType::Triangle)
        .to_rgba8();
    let total = (SAMPLE_EDGE * SAMPLE_EDGE) as f32;
    let mut clear = 0u32;
    let mut solid = 0u32;
    let mut poor_dark = 0u32;
    let mut poor_light = 0u32;

    for Rgba([r, g, b, a]) in sample.pixels() {
        if *a < 128 {
            clear += 1;
            continue;
        }
        solid += 1;
        let y =
            0.2126 * srgb_to_linear(*r) + 0.7152 * srgb_to_linear(*g) + 0.0722 * srgb_to_linear(*b);
        let lstar = if y > 0.008856 {
            116.0 * y.cbrt() - 16.0
        } else {
            903.3 * y
        };
        if lstar < DARK_BELOW_LSTAR {
            poor_dark += 1;
        }
        if lstar > LIGHT_ABOVE_LSTAR {
            poor_light += 1;
        }
    }

    let clear_ratio = (clear as f32) / total;
    if solid == 0 || clear_ratio < MIN_CLEAR_RATIO {
        return (clear_ratio, false, false);
    }
    let solid_f = solid as f32;
    (
        clear_ratio,
        (poor_dark as f32) / solid_f >= MIN_POOR_RATIO,
        (poor_light as f32) / solid_f >= MIN_POOR_RATIO,
    )
}

/// Applies W3C CSS `filter: invert(1) hue-rotate(180deg)` per pixel while preserving alpha.
pub(super) fn invert_lightness_hue_preserve(src: &RgbaImage) -> RgbaImage {
    let mut out = RgbaImage::new(src.width(), src.height());
    for (x, y, Rgba([r, g, b, a])) in src.enumerate_pixels() {
        if *a == 0 {
            out.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            continue;
        }
        let ir = 1.0 - f32::from(*r) / 255.0;
        let ig = 1.0 - f32::from(*g) / 255.0;
        let ib = 1.0 - f32::from(*b) / 255.0;
        let nr = (-0.574 * ir + 1.430 * ig + 0.144 * ib).clamp(0.0, 1.0);
        let ng = (0.426 * ir + 0.430 * ig + 0.144 * ib).clamp(0.0, 1.0);
        let nb = (0.426 * ir + 1.430 * ig - 0.856 * ib).clamp(0.0, 1.0);
        out.put_pixel(
            x,
            y,
            Rgba([
                (nr * 255.0).round() as u8,
                (ng * 255.0).round() as u8,
                (nb * 255.0).round() as u8,
                *a,
            ]),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64::encode_base64;

    fn make_png_data_url(rgba: &RgbaImage) -> String {
        let mut buf = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(rgba.clone())
            .write_to(&mut buf, image::ImageFormat::Png)
            .expect("png encode");
        format!("data:image/png;base64,{}", encode_base64(&buf.into_inner()))
    }

    #[test]
    fn rejects_external_urls_and_svg_for_icons_and_previews() {
        assert!(decode_market_data_url("https://example.com/a.png", DecodeKind::Icon).is_none());
        let svg = format!(
            "data:image/svg+xml;base64,{}",
            encode_base64(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>")
        );
        assert!(decode_market_data_url(&svg, DecodeKind::Icon).is_none());
        assert!(decode_market_data_url(&svg, DecodeKind::ThemeImage).is_none());
        assert!(decode_market_data_url(&svg, DecodeKind::Screenshot).is_none());
        assert!(decode_market_data_url(&svg, DecodeKind::AvatarPreview).is_some());
    }

    #[test]
    fn rejects_unsafe_svg_in_avatar_previews() {
        let evil = format!(
            "data:image/svg+xml;base64,{}",
            encode_base64(
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>"
            )
        );
        assert!(decode_market_data_url(&evil, DecodeKind::AvatarPreview).is_none());
        let remote = format!(
            "data:image/svg+xml;base64,{}",
            encode_base64(
                b"<svg xmlns=\"http://www.w3.org/2000/svg\"><a href=\"https://evil.example\"></a></svg>"
            )
        );
        assert!(decode_market_data_url(&remote, DecodeKind::AvatarPreview).is_none());
    }

    #[test]
    fn transparent_dark_icon_generates_distinct_dark_mode_variant() {
        let mut img = RgbaImage::from_pixel(64, 64, Rgba([0, 0, 0, 0]));
        for y in 16..48 {
            for x in 16..48 {
                img.put_pixel(x, y, Rgba([12, 12, 12, 255]));
            }
        }
        let url = make_png_data_url(&img);
        let decoded = decode_market_data_url(&url, DecodeKind::Icon).expect("decode icon");
        assert!(!decoded.full_bleed);
        assert!(!Arc::ptr_eq(&decoded.light, &decoded.dark));
    }

    #[test]
    fn opaque_full_bleed_icon_reuses_same_image_in_both_themes() {
        let img = RgbaImage::from_pixel(64, 64, Rgba([18, 22, 28, 255]));
        let url = make_png_data_url(&img);
        let decoded = decode_market_data_url(&url, DecodeKind::Icon).expect("decode icon");
        assert!(decoded.full_bleed);
        assert!(Arc::ptr_eq(&decoded.light, &decoded.dark));
    }

    #[test]
    fn downscales_oversized_preview_preserving_aspect_ratio() {
        let img = RgbaImage::from_pixel(1600, 800, Rgba([80, 120, 200, 255]));
        let url = make_png_data_url(&img);
        let decoded = decode_market_data_url(&url, DecodeKind::ThemeImage).expect("decode preview");
        assert_eq!(decoded.width, PREVIEW_MAX_EDGE);
        assert_eq!(decoded.height, PREVIEW_MAX_EDGE / 2);
    }

    #[test]
    fn lightness_inversion_turns_black_to_white_and_preserves_transparent() {
        let mut src = RgbaImage::new(2, 1);
        src.put_pixel(0, 0, Rgba([0, 0, 0, 255]));
        src.put_pixel(1, 0, Rgba([10, 20, 30, 0]));
        let inv = invert_lightness_hue_preserve(&src);
        assert_eq!(*inv.get_pixel(0, 0), Rgba([255, 255, 255, 255]));
        assert_eq!(*inv.get_pixel(1, 0), Rgba([0, 0, 0, 0]));
    }
}
