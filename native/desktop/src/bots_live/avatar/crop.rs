//! Bot avatar crop framing (`{ x, y, scale }`), bounded raster + SVG decoding, and
//! background-thread image compression for custom avatar uploads.

use std::{io::Cursor, path::Path, sync::Arc};

use gpui::{Image, ImageFormat};
use image::{DynamicImage, RgbaImage, imageops};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::svg::{MAX_AVATAR_SVG_BYTES, is_safe_avatar_svg_bytes, rasterize_safe_svg};
use crate::base64::{decode_base64, encode_base64};

const MAX_DECODE_AVATAR_BYTES: usize = 128 * 1024;
const MAX_UPLOAD_SOURCE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_UPLOAD_ENCODED_BYTES: usize = 64 * 1024;
const AVATAR_PREVIEW_EDGE: u32 = 96;
const AVATAR_UPLOAD_EDGE: u32 = 160;
const AVATAR_CROP_PREVIEW_MAX_SIDE: u32 = 384;

/// Crop framing matching `src/shared/bots.ts` (`crop?: { x, y, scale }`) and upstream
/// `transform: translate(${x}%, ${y}%) scale(${scale})`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct AvatarCrop {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) scale: f32,
}

impl Default for AvatarCrop {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
        }
    }
}

impl AvatarCrop {
    pub(crate) fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.scale.is_finite()
            && (-100.0..=100.0).contains(&self.x)
            && (-100.0..=100.0).contains(&self.y)
            && (0.5..=4.0).contains(&self.scale)
    }

    pub(crate) fn is_identity(self) -> bool {
        self.x.abs() < 1e-4 && self.y.abs() < 1e-4 && (self.scale - 1.0).abs() < 1e-4
    }

    pub(crate) fn clamped(self) -> Self {
        if self.is_valid() {
            return self;
        }
        let x = if self.x.is_finite() {
            self.x.clamp(-100.0, 100.0)
        } else {
            0.0
        };
        let y = if self.y.is_finite() {
            self.y.clamp(-100.0, 100.0)
        } else {
            0.0
        };
        let scale = if self.scale.is_finite() {
            self.scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        Self { x, y, scale }
    }

    pub(crate) fn pan(&mut self, dx_percent: f32, dy_percent: f32) {
        self.x += dx_percent;
        self.y += dy_percent;
        *self = self.clamped();
    }

    pub(crate) fn zoom(&mut self, delta: f32) {
        self.scale += delta;
        *self = self.clamped();
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn to_json(self) -> Value {
        let c = self.clamped();
        json!({
            "x": (c.x * 100.0).round() / 100.0,
            "y": (c.y * 100.0).round() / 100.0,
            "scale": (c.scale * 100.0).round() / 100.0,
        })
    }
}

/// Computes the source crop rectangle `(x, y, width, height)` for a zoom-in/center crop
/// (`scale >= 1.0`). Returns `None` for empty images.
pub(crate) fn compute_crop_rect(
    img_w: u32,
    img_h: u32,
    crop: AvatarCrop,
) -> Option<(u32, u32, u32, u32)> {
    let base_side = img_w.min(img_h);
    if base_side == 0 {
        return None;
    }
    let c = crop.clamped();
    let zoom = c.scale.max(1.0);
    let side = ((base_side as f32) / zoom)
        .round()
        .clamp(1.0, base_side as f32) as u32;
    let center_x = (img_w as f32) * 0.5 - (c.x / 100.0) * (side as f32);
    let center_y = (img_h as f32) * 0.5 - (c.y / 100.0) * (side as f32);
    let max_x = img_w.saturating_sub(side) as f32;
    let max_y = img_h.saturating_sub(side) as f32;
    let x = (center_x - (side as f32) * 0.5).clamp(0.0, max_x).round() as u32;
    let y = (center_y - (side as f32) * 0.5).clamp(0.0, max_y).round() as u32;
    Some((x, y, side, side))
}

/// Applies `AvatarCrop` framing (`translate(x%, y%) scale(scale)`) and resizes to a square
/// `edge x edge` image. Handles both zoom-in (`scale >= 1.0`) and zoom-out (`0.5 <= scale < 1.0`).
pub(crate) fn apply_crop_and_resize(
    source: &DynamicImage,
    crop: AvatarCrop,
    edge: u32,
) -> Option<DynamicImage> {
    if edge == 0 || source.width() == 0 || source.height() == 0 {
        return None;
    }
    let c = crop.clamped();
    if c.is_identity() && source.width() == edge && source.height() == edge {
        return Some(source.clone());
    }
    if c.scale >= 1.0 {
        let (x, y, w, h) = compute_crop_rect(source.width(), source.height(), c)?;
        let cropped = source.crop_imm(x, y, w, h);
        let resized = imageops::resize(
            &cropped.to_rgba8(),
            edge,
            edge,
            imageops::FilterType::Lanczos3,
        );
        return Some(DynamicImage::ImageRgba8(resized));
    }

    // Zoom-out (`scale < 1.0`): cover-square first, then scale into a transparent canvas
    // shifted by `(x%, y%)` matching CSS `translate(x%, y%) scale(scale)`.
    let base_side = source.width().min(source.height());
    let square = source.crop_imm(
        (source.width() - base_side) / 2,
        (source.height() - base_side) / 2,
        base_side,
        base_side,
    );
    let scaled_edge = ((edge as f32) * c.scale).round().clamp(1.0, edge as f32) as u32;
    let scaled = imageops::resize(
        &square.to_rgba8(),
        scaled_edge,
        scaled_edge,
        imageops::FilterType::Lanczos3,
    );
    let mut canvas = RgbaImage::new(edge, edge);
    let offset_x = (((edge as f32) - (scaled_edge as f32)) * 0.5 + (c.x / 100.0) * (edge as f32))
        .round() as i64;
    let offset_y = (((edge as f32) - (scaled_edge as f32)) * 0.5 + (c.y / 100.0) * (edge as f32))
        .round() as i64;
    imageops::overlay(&mut canvas, &scaled, offset_x, offset_y);
    Some(DynamicImage::ImageRgba8(canvas))
}

fn encode_dynamic_png(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// Decodes a Bot avatar `data:` URL (PNG, JPEG, GIF, WebP, or sanitized SVG) into a GPUI `Image`,
/// optionally applying `tint_hex` (for `mode: "tinted"` SVG pack avatars) and `crop` framing.
pub(crate) fn decode_avatar_data_url_with_options(
    data: &str,
    crop: Option<AvatarCrop>,
    tint_hex: Option<&str>,
) -> Option<Arc<Image>> {
    let (header, encoded) = data.split_once(',')?;
    let source = match header {
        "data:image/svg+xml;base64" => {
            let bytes = decode_base64(encoded, MAX_AVATAR_SVG_BYTES)?;
            let rgba = rasterize_safe_svg(&bytes, AVATAR_PREVIEW_EDGE, tint_hex)?;
            DynamicImage::ImageRgba8(rgba)
        }
        "data:image/png;base64"
        | "data:image/jpeg;base64"
        | "data:image/gif;base64"
        | "data:image/webp;base64" => {
            let format = match header {
                "data:image/png;base64" => image::ImageFormat::Png,
                "data:image/jpeg;base64" => image::ImageFormat::Jpeg,
                "data:image/gif;base64" => image::ImageFormat::Gif,
                "data:image/webp;base64" => image::ImageFormat::WebP,
                _ => return None,
            };
            let bytes = decode_base64(encoded, MAX_DECODE_AVATAR_BYTES)?;
            let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(2048);
            limits.max_image_height = Some(2048);
            limits.max_alloc = Some(32 * 1024 * 1024);
            reader.limits(limits);
            reader.decode().ok()?
        }
        _ => return None,
    };

    let applied_crop = crop.unwrap_or_default().clamped();
    let final_img = apply_crop_and_resize(&source, applied_crop, AVATAR_PREVIEW_EDGE)?;
    let png = encode_dynamic_png(&final_img)?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

fn load_local_avatar_source(path: &Path) -> Result<DynamicImage, &'static str> {
    let meta = std::fs::metadata(path).map_err(|_| "invalid_request")?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_UPLOAD_SOURCE_BYTES {
        return Err("invalid_request");
    }
    let bytes = std::fs::read(path).map_err(|_| "invalid_request")?;
    let is_svg_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"));

    if is_svg_ext || is_safe_avatar_svg_bytes(&bytes) {
        let rgba =
            rasterize_safe_svg(&bytes, AVATAR_UPLOAD_EDGE * 2, None).ok_or("invalid_request")?;
        Ok(DynamicImage::ImageRgba8(rgba))
    } else {
        let mut reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| "invalid_request")?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().map_err(|_| "invalid_request")
    }
}

/// Loads a bounded preview image and original source dimensions `(width, height)` for the
/// interactive GPUI drag-crop modal. Intended to run on a background executor thread.
pub(crate) fn load_crop_preview_image(
    path: &Path,
) -> Result<(Arc<Image>, (u32, u32)), &'static str> {
    let source = load_local_avatar_source(path)?;
    let (w, h) = (source.width(), source.height());
    if w == 0 || h == 0 {
        return Err("invalid_request");
    }
    let preview = if w.max(h) > AVATAR_CROP_PREVIEW_MAX_SIDE {
        let scale = (AVATAR_CROP_PREVIEW_MAX_SIDE as f32) / (w.max(h) as f32);
        let tw = ((w as f32) * scale).round().max(1.0) as u32;
        let th = ((h as f32) * scale).round().max(1.0) as u32;
        DynamicImage::ImageRgba8(imageops::resize(
            &source.to_rgba8(),
            tw,
            th,
            imageops::FilterType::Triangle,
        ))
    } else {
        source
    };
    let png = encode_dynamic_png(&preview).ok_or("invalid_request")?;
    Ok((Arc::new(Image::from_bytes(ImageFormat::Png, png)), (w, h)))
}

/// Reads a user-selected local image file (PNG, JPEG, GIF, WebP, or safe SVG) on a background
/// thread, applies `crop` framing to 160x160, and encodes it to PNG or JPEG within the host's
/// 64 KiB Bot avatar limit.
pub(crate) fn compress_avatar_file_with_crop(
    path: &Path,
    crop: AvatarCrop,
) -> Result<(&'static str, String), &'static str> {
    let source = load_local_avatar_source(path)?;

    let c = crop.clamped();
    let resized = apply_crop_and_resize(&source, c, AVATAR_UPLOAD_EDGE).ok_or("invalid_request")?;

    let mut png = Cursor::new(Vec::new());
    if resized.write_to(&mut png, image::ImageFormat::Png).is_ok()
        && png.get_ref().len() <= MAX_UPLOAD_ENCODED_BYTES
    {
        return Ok(("image/png", encode_base64(png.get_ref())));
    }

    let rgb = resized.to_rgb8();
    let mut jpeg = Cursor::new(Vec::new());
    if rgb.write_to(&mut jpeg, image::ImageFormat::Jpeg).is_ok()
        && jpeg.get_ref().len() <= MAX_UPLOAD_ENCODED_BYTES
    {
        return Ok(("image/jpeg", encode_base64(jpeg.get_ref())));
    }

    let small = apply_crop_and_resize(&source, c, 96)
        .ok_or("invalid_request")?
        .to_rgb8();
    let mut small_jpeg = Cursor::new(Vec::new());
    if small
        .write_to(&mut small_jpeg, image::ImageFormat::Jpeg)
        .is_ok()
        && small_jpeg.get_ref().len() <= MAX_UPLOAD_ENCODED_BYTES
    {
        return Ok(("image/jpeg", encode_base64(small_jpeg.get_ref())));
    }

    Err("text_too_long")
}
