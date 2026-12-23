//! Off-UI-thread decoding for DecisionEntry raster media previews.
//! Accepts only bounded static raster images (PNG, JPEG, GIF, WebP) fetched from
//! the host's authoritative `sessions.blob` store; never decodes SVG or arbitrary bytes.
use std::{io::Cursor, sync::Arc};

use gpui::{Image, ImageFormat};

use crate::base64::decode_base64;

const MAX_MEDIA_BYTES: usize = 2 * 1024 * 1024;
const MAX_PREVIEW_W: u32 = 480;
const MAX_PREVIEW_H: u32 = 320;

#[derive(Clone)]
pub(super) enum MediaEntry {
    Loading,
    Loaded(Arc<Image>),
    Failed(String),
}

pub(super) fn decode_decision_image(mime: &str, data_base64: &str) -> Option<Arc<Image>> {
    let format = match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/gif" => image::ImageFormat::Gif,
        "image/webp" => image::ImageFormat::WebP,
        _ => return None,
    };
    let bytes = decode_base64(data_base64, MAX_MEDIA_BYTES)?;
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    if decoded.width() == 0 || decoded.height() == 0 {
        return None;
    }
    let resized = if decoded.width() > MAX_PREVIEW_W || decoded.height() > MAX_PREVIEW_H {
        decoded.thumbnail(MAX_PREVIEW_W, MAX_PREVIEW_H)
    } else {
        decoded
    };
    let mut png = Cursor::new(Vec::new());
    resized.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        png.into_inner(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_1X1: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn decodes_only_valid_static_raster_images() {
        assert!(decode_decision_image("image/png", PNG_1X1).is_some());
        assert!(decode_decision_image("image/svg+xml", PNG_1X1).is_none());
        assert!(decode_decision_image("text/html", PNG_1X1).is_none());
        assert!(decode_decision_image("image/jpeg", PNG_1X1).is_none());
        assert!(decode_decision_image("image/png", "not-valid-base64!!!").is_none());
    }
}
