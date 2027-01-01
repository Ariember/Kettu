//! Bounded raster image format detection and header dimension checks matching
//! `native/desktop/preview/live-thread-media.ts` and `crate::thread::images`.

use crate::base64::encode_base64;
use crate::thread::images::MediaResult;

pub(super) const MAX_THREAD_IMAGE_BYTES: usize = 10 * 1024 * 1024;
pub(super) const MAX_THREAD_IMAGE_DIMENSION: u32 = 8_192;
pub(super) const MAX_THREAD_IMAGE_PIXELS: u64 = 32_000_000;

pub(super) fn is_supported_raster_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/x-icon"
    )
}

pub(super) fn is_raster_image_filename(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || stem.ends_with('/') || stem.ends_with('\\') {
        return false;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico"
    )
}

pub(super) fn detect_raster_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return Some("image/bmp");
    }
    if bytes.len() >= 4 && &bytes[..4] == b"\x00\x00\x01\x00" {
        return Some("image/x-icon");
    }
    None
}

// Returns raw coded dimensions matching `live-thread-media.ts` and `image::ImageReader::into_dimensions`
// (without EXIF orientation swapping).
pub(super) fn parse_image_dimensions(mime: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    match mime {
        "image/png" => {
            if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
                return None;
            }
            let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            (width > 0 && height > 0).then_some((width, height))
        }
        "image/gif" => {
            if bytes.len() < 10 {
                return None;
            }
            let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
            let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
            (width > 0 && height > 0).then_some((width, height))
        }
        "image/jpeg" => parse_jpeg_dimensions(bytes),
        "image/webp" => parse_webp_dimensions(bytes),
        "image/bmp" => {
            if bytes.len() < 26 {
                return None;
            }
            let width = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
            let height = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
            if width <= 0 {
                return None;
            }
            let abs_height = height.unsigned_abs();
            (abs_height > 0).then_some((width as u32, abs_height))
        }
        "image/x-icon" => {
            if bytes.len() < 8 {
                return None;
            }
            let width = if bytes[6] == 0 {
                256
            } else {
                u32::from(bytes[6])
            };
            let height = if bytes[7] == 0 {
                256
            } else {
                u32::from(bytes[7])
            };
            Some((width, height))
        }
        _ => None,
    }
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2usize;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xff {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xff {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        let is_sof = matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf);
        if is_sof && seg_len >= 7 {
            let height = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
            return (width > 0 && height > 0).then_some((width, height));
        }
        i += seg_len;
    }
    None
}

fn parse_webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 30 {
        return None;
    }
    match &bytes[12..16] {
        b"VP8X" => {
            let width = 1
                + (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16));
            let height = 1
                + (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16));
            (width > 0 && height > 0).then_some((width, height))
        }
        b"VP8L" if bytes[20] == 0x2f => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let width = (bits & 0x3fff) + 1;
            let height = ((bits >> 14) & 0x3fff) + 1;
            (width > 0 && height > 0).then_some((width, height))
        }
        b"VP8 " if bytes[23] == 0x9d && bytes[24] == 0x01 && bytes[25] == 0x2a => {
            let width = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff);
            let height = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff);
            (width > 0 && height > 0).then_some((width, height))
        }
        _ => None,
    }
}

pub(super) fn dims_within_limit(dims: Option<(u32, u32)>) -> bool {
    let Some((width, height)) = dims else {
        return true;
    };
    width >= 1
        && height >= 1
        && width <= MAX_THREAD_IMAGE_DIMENSION
        && height <= MAX_THREAD_IMAGE_DIMENSION
        && u64::from(width) * u64::from(height) <= MAX_THREAD_IMAGE_PIXELS
}

pub(super) fn finalize_raster_bytes(bytes: &[u8], expected_mime: Option<&str>) -> MediaResult {
    if bytes.is_empty() {
        return MediaResult::NotFound;
    }
    if bytes.len() > MAX_THREAD_IMAGE_BYTES {
        return MediaResult::TooLarge;
    }
    let Some(detected) = detect_raster_mime(bytes) else {
        return MediaResult::NotMedia;
    };
    if let Some(expected) = expected_mime {
        let normalized = expected.trim().to_ascii_lowercase();
        if is_supported_raster_mime(&normalized) && normalized != detected {
            return MediaResult::NotMedia;
        }
    }
    let dims = parse_image_dimensions(detected, bytes);
    if !dims_within_limit(dims) {
        return MediaResult::TooLarge;
    }
    MediaResult::Ready {
        mime: detected.to_owned(),
        size: bytes.len(),
        width: dims.map(|(w, _)| w),
        height: dims.map(|(_, h)| h),
        base64: encode_base64(bytes),
    }
}
