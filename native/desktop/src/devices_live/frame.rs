//! Bounded off-UI-thread PNG/JPEG device frame validation, decoding, and
//! normalized viewport coordinate mapping for the live Devices pane.
use std::sync::Arc;

use gpui::{Bounds, Pixels, Point};

use super::protocol::{FrameFormat, RawDeviceFrame};
use crate::{base64::decode_base64, composer::ImagePreview, pages::kit::px_val};

pub(crate) const MAX_DEVICE_PNG_BYTES: usize = 3 * 1024 * 1024;
pub(crate) const MAX_DEVICE_IMAGE_DIMENSION: u32 = 8_192;
pub(crate) const MAX_DEVICE_IMAGE_PIXELS: u64 = 12_000_000;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8; 3] = &[0xff, 0xd8, 0xff];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DecodedDeviceFrame {
    pub(crate) device_id: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) seq: Option<u64>,
    pub(crate) preview: ImagePreview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameDecodeError {
    InvalidBase64,
    TooLarge,
    InvalidImage,
    DimensionLimit,
    DimensionMismatch,
}

pub(crate) fn dims_within_limit(width: u32, height: u32) -> bool {
    width >= 1
        && height >= 1
        && width <= MAX_DEVICE_IMAGE_DIMENSION
        && height <= MAX_DEVICE_IMAGE_DIMENSION
        && u64::from(width) * u64::from(height) <= MAX_DEVICE_IMAGE_PIXELS
}

/// Fast pre-check on wire metadata before dispatching background base64/image decoding.
pub(crate) fn validate_raw_frame(raw: &RawDeviceFrame) -> Result<(), FrameDecodeError> {
    if raw.device_id.is_empty() {
        return Err(FrameDecodeError::InvalidImage);
    }
    if !dims_within_limit(raw.width, raw.height) {
        return Err(FrameDecodeError::DimensionLimit);
    }
    if raw.data.is_empty() || raw.data.starts_with("data:") {
        return Err(FrameDecodeError::InvalidBase64);
    }
    let max_encoded = MAX_DEVICE_PNG_BYTES.div_ceil(3) * 4;
    if raw.data.len() > max_encoded {
        return Err(FrameDecodeError::TooLarge);
    }
    Ok(())
}

/// Decodes a bare base64 PNG or JPEG device frame off the UI thread with strict dual-side bounds.
pub(crate) fn decode_device_frame(
    raw: RawDeviceFrame,
) -> Result<DecodedDeviceFrame, FrameDecodeError> {
    validate_raw_frame(&raw)?;
    let bytes =
        decode_base64(&raw.data, MAX_DEVICE_PNG_BYTES).ok_or(FrameDecodeError::InvalidBase64)?;
    if bytes.len() > MAX_DEVICE_PNG_BYTES {
        return Err(FrameDecodeError::TooLarge);
    }
    match raw.format {
        FrameFormat::Png => {
            if !bytes.starts_with(PNG_MAGIC) {
                return Err(FrameDecodeError::InvalidImage);
            }
        }
        FrameFormat::Jpeg => {
            if !bytes.starts_with(JPEG_MAGIC) {
                return Err(FrameDecodeError::InvalidImage);
            }
        }
    }
    let preview =
        ImagePreview::from_bytes(Arc::from(bytes)).ok_or(FrameDecodeError::InvalidImage)?;
    let ext = preview.extension();
    let format_matches = match raw.format {
        FrameFormat::Png => ext.eq_ignore_ascii_case("png"),
        FrameFormat::Jpeg => ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"),
    };
    if !format_matches {
        return Err(FrameDecodeError::InvalidImage);
    }
    let (actual_w, actual_h) = preview.dimensions().ok_or(FrameDecodeError::InvalidImage)?;
    if !dims_within_limit(actual_w, actual_h) {
        return Err(FrameDecodeError::DimensionLimit);
    }
    if actual_w != raw.width || actual_h != raw.height {
        return Err(FrameDecodeError::DimensionMismatch);
    }
    Ok(DecodedDeviceFrame {
        device_id: raw.device_id,
        width: actual_w,
        height: actual_h,
        seq: raw.seq,
        preview,
    })
}

/// Fits a device frame inside the available stage box while preserving aspect ratio.
pub(crate) fn fit_device_viewport(
    avail_w: f32,
    avail_h: f32,
    frame_w: u32,
    frame_h: u32,
) -> Option<(f32, f32)> {
    if !avail_w.is_finite()
        || !avail_h.is_finite()
        || avail_w <= 0.0
        || avail_h <= 0.0
        || frame_w == 0
        || frame_h == 0
    {
        return None;
    }
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    if avail_w * fh <= avail_h * fw {
        Some((avail_w, (avail_w * fh / fw).min(avail_h)))
    } else {
        Some(((avail_h * fw / fh).min(avail_w), avail_h))
    }
}

/// Converts a window-space pointer position into clamped `[0.0, 1.0]` coordinates
/// inside the painted viewport bounds (used for drag move/end even past the frame edge).
pub(crate) fn clamp_device_point(
    bounds: Bounds<Pixels>,
    position: Point<Pixels>,
) -> Option<(f64, f64)> {
    let bw = px_val(bounds.size.width);
    let bh = px_val(bounds.size.height);
    if !bw.is_finite() || !bh.is_finite() || bw <= 0.0 || bh <= 0.0 {
        return None;
    }
    let rel_x = ((px_val(position.x) - px_val(bounds.origin.x)) / bw).clamp(0.0, 1.0);
    let rel_y = ((px_val(position.y) - px_val(bounds.origin.y)) / bh).clamp(0.0, 1.0);
    if !rel_x.is_finite() || !rel_y.is_finite() {
        return None;
    }
    Some((f64::from(rel_x), f64::from(rel_y)))
}

/// Converts a window-space pointer click into normalized `[0.0, 1.0]` coordinates
/// inside the painted viewport bounds. Returns `None` if the click lands outside.
pub(crate) fn normalize_device_tap(
    bounds: Bounds<Pixels>,
    position: Point<Pixels>,
) -> Option<(f64, f64)> {
    let bw = px_val(bounds.size.width);
    let bh = px_val(bounds.size.height);
    if !bw.is_finite() || !bh.is_finite() || bw <= 0.0 || bh <= 0.0 {
        return None;
    }
    let rel_x = (px_val(position.x) - px_val(bounds.origin.x)) / bw;
    let rel_y = (px_val(position.y) - px_val(bounds.origin.y)) / bh;
    if !rel_x.is_finite()
        || !rel_y.is_finite()
        || !(0.0..=1.0).contains(&rel_x)
        || !(0.0..=1.0).contains(&rel_y)
    {
        return None;
    }
    Some((f64::from(rel_x), f64::from(rel_y)))
}
