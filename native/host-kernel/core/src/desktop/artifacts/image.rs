use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::types::MAX_IMAGE_BYTES;

const MAX_IMAGE_DIMENSION: u32 = 8_192;
const MAX_IMAGE_PIXELS: u64 = 16_777_216;
const MAX_INSPECT_CHUNKS: usize = 128;

pub(crate) fn detect_safe_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    None
}

enum InspectedImage {
    Ok {
        width: u32,
        height: u32,
    },
    TooLarge {
        width: u32,
        height: u32,
    },
    Animated {
        width: Option<u32>,
        height: Option<u32>,
    },
    Unsupported,
}

fn dims_within_limit(width: u32, height: u32) -> bool {
    width >= 1
        && height >= 1
        && width <= MAX_IMAGE_DIMENSION
        && height <= MAX_IMAGE_DIMENSION
        && u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS
}

fn read_be_u16(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at + 2)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn read_le_u16(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_be_u32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn inspect_png(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 33 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return InspectedImage::Unsupported;
    }
    if read_be_u32(bytes, 8) != Some(13) || bytes.get(12..16) != Some(b"IHDR".as_slice()) {
        return InspectedImage::Unsupported;
    }
    let (Some(width), Some(height)) = (read_be_u32(bytes, 16), read_be_u32(bytes, 20)) else {
        return InspectedImage::Unsupported;
    };
    if width == 0 || height == 0 {
        return InspectedImage::Unsupported;
    }
    let mut pos = 8usize;
    let mut chunks = 0usize;
    while pos + 12 <= bytes.len() && chunks < MAX_INSPECT_CHUNKS {
        chunks += 1;
        let Some(chunk_len) = read_be_u32(bytes, pos) else {
            return InspectedImage::Unsupported;
        };
        let Some(chunk_type) = bytes.get(pos + 4..pos + 8) else {
            return InspectedImage::Unsupported;
        };
        let Some(next) = pos
            .checked_add(12)
            .and_then(|v| v.checked_add(chunk_len as usize))
        else {
            return InspectedImage::Unsupported;
        };
        if next > bytes.len() || next <= pos {
            return InspectedImage::Unsupported;
        }
        if chunk_type == b"acTL" {
            return InspectedImage::Animated {
                width: Some(width),
                height: Some(height),
            };
        }
        if chunk_type == b"IDAT" || chunk_type == b"IEND" {
            break;
        }
        pos = next;
    }
    if dims_within_limit(width, height) {
        InspectedImage::Ok { width, height }
    } else {
        InspectedImage::TooLarge { width, height }
    }
}

fn inspect_jpeg(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 || bytes[2] != 0xff {
        return InspectedImage::Unsupported;
    }
    let mut pos = 2usize;
    let mut chunks = 0usize;
    while pos + 1 < bytes.len() && chunks < MAX_INSPECT_CHUNKS * 4 {
        chunks += 1;
        if bytes[pos] != 0xff {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xff {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
            continue;
        }
        let Some(seg_len) = read_be_u16(bytes, pos).map(usize::from) else {
            break;
        };
        if seg_len < 2 || pos.saturating_add(seg_len) > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        );
        if is_sof && seg_len >= 7 {
            let (Some(height), Some(width)) = (
                read_be_u16(bytes, pos + 3).map(u32::from),
                read_be_u16(bytes, pos + 5).map(u32::from),
            ) else {
                return InspectedImage::Unsupported;
            };
            if width == 0 || height == 0 {
                return InspectedImage::Unsupported;
            }
            return if dims_within_limit(width, height) {
                InspectedImage::Ok { width, height }
            } else {
                InspectedImage::TooLarge { width, height }
            };
        }
        pos += seg_len;
    }
    InspectedImage::Unsupported
}

fn skip_gif_sub_blocks(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        let len = bytes[pos] as usize;
        pos += 1;
        if len == 0 {
            return Some(pos);
        }
        pos = pos.checked_add(len)?;
        if pos > bytes.len() {
            return None;
        }
    }
    None
}

fn inspect_gif(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 14 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return InspectedImage::Unsupported;
    }
    let (Some(width), Some(height)) = (
        read_le_u16(bytes, 6).map(u32::from),
        read_le_u16(bytes, 8).map(u32::from),
    ) else {
        return InspectedImage::Unsupported;
    };
    if width == 0 || height == 0 {
        return InspectedImage::Unsupported;
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if (packed & 0x80) != 0 {
        pos += 3 * (1usize << ((packed & 0x07) + 1));
        if pos > bytes.len() {
            return InspectedImage::Unsupported;
        }
    }
    let mut frames = 0usize;
    let mut max_w = width;
    let mut max_h = height;
    let mut blocks = 0usize;
    while pos < bytes.len() && blocks < MAX_INSPECT_CHUNKS * 4 {
        blocks += 1;
        let introducer = bytes[pos];
        pos += 1;
        if introducer == 0x3b {
            break;
        }
        if introducer == 0x21 {
            if pos >= bytes.len() {
                return InspectedImage::Unsupported;
            }
            pos += 1;
            let Some(next) = skip_gif_sub_blocks(bytes, pos) else {
                return InspectedImage::Unsupported;
            };
            pos = next;
        } else if introducer == 0x2c {
            if pos + 9 > bytes.len() {
                return InspectedImage::Unsupported;
            }
            let (Some(img_w), Some(img_h)) = (
                read_le_u16(bytes, pos + 4).map(u32::from),
                read_le_u16(bytes, pos + 6).map(u32::from),
            ) else {
                return InspectedImage::Unsupported;
            };
            let img_packed = bytes[pos + 8];
            pos += 9;
            if img_w == 0 || img_h == 0 {
                return InspectedImage::Unsupported;
            }
            max_w = max_w.max(img_w);
            max_h = max_h.max(img_h);
            frames += 1;
            if frames > 1 {
                return InspectedImage::Animated {
                    width: Some(max_w),
                    height: Some(max_h),
                };
            }
            if (img_packed & 0x80) != 0 {
                pos += 3 * (1usize << ((img_packed & 0x07) + 1));
                if pos > bytes.len() {
                    return InspectedImage::Unsupported;
                }
            }
            if pos >= bytes.len() {
                return InspectedImage::Unsupported;
            }
            pos += 1;
            let Some(next) = skip_gif_sub_blocks(bytes, pos) else {
                return InspectedImage::Unsupported;
            };
            pos = next;
        } else {
            return InspectedImage::Unsupported;
        }
    }
    if frames != 1 {
        return InspectedImage::Unsupported;
    }
    if dims_within_limit(max_w, max_h) {
        InspectedImage::Ok {
            width: max_w,
            height: max_h,
        }
    } else {
        InspectedImage::TooLarge {
            width: max_w,
            height: max_h,
        }
    }
}

pub(crate) fn build_image_response(id: &str, version: i64, path: &str, bytes: &[u8]) -> Value {
    if bytes.len() > MAX_IMAGE_BYTES {
        return json!({
            "action": "image",
            "status": "too_large",
            "id": id,
            "version": version,
            "path": path,
            "size": bytes.len(),
            "maxBytes": MAX_IMAGE_BYTES,
        });
    }
    let Some(mime_type) = detect_safe_image_mime(bytes) else {
        return json!({
            "action": "image",
            "status": "unsupported",
            "id": id,
            "version": version,
            "path": path,
            "size": bytes.len(),
        });
    };
    let inspected = match mime_type {
        "image/png" => inspect_png(bytes),
        "image/jpeg" => inspect_jpeg(bytes),
        "image/gif" => inspect_gif(bytes),
        _ => InspectedImage::Unsupported,
    };
    match inspected {
        InspectedImage::Ok { width, height } => json!({
            "action": "image",
            "status": "ready",
            "id": id,
            "version": version,
            "path": path,
            "mimeType": mime_type,
            "size": bytes.len(),
            "width": width,
            "height": height,
            "base64": STANDARD.encode(bytes),
        }),
        InspectedImage::TooLarge { width, height } => json!({
            "action": "image",
            "status": "too_large",
            "id": id,
            "version": version,
            "path": path,
            "size": bytes.len(),
            "maxBytes": MAX_IMAGE_BYTES,
            "width": width,
            "height": height,
        }),
        InspectedImage::Animated { width, height } => {
            let mut obj = serde_json::Map::new();
            obj.insert("action".into(), json!("image"));
            obj.insert("status".into(), json!("animated"));
            obj.insert("id".into(), json!(id));
            obj.insert("version".into(), json!(version));
            obj.insert("path".into(), json!(path));
            obj.insert("size".into(), json!(bytes.len()));
            if let (Some(w), Some(h)) = (width, height) {
                obj.insert("width".into(), json!(w));
                obj.insert("height".into(), json!(h));
            }
            Value::Object(obj)
        }
        InspectedImage::Unsupported => json!({
            "action": "image",
            "status": "unsupported",
            "id": id,
            "version": version,
            "path": path,
            "size": bytes.len(),
        }),
    }
}
