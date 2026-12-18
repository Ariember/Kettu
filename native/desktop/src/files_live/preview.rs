use super::Failure;
use gpui::{Image, ImageFormat, SharedString};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

pub(crate) const IMAGE_PREVIEW_LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const MAX_IMAGE_DIMENSION: u32 = 8_192;
pub(crate) const MAX_IMAGE_PIXELS: u64 = 16_777_216;
const MAX_INSPECT_CHUNKS: usize = 128;
const ZOOM_STEPS: &[u16] = &[25, 50, 75, 100, 125, 150, 200, 300, 400];
const MIN_ZOOM: u16 = 25;
const MAX_ZOOM: u16 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MediaKind {
    Image,
    Audio,
    Video,
    Document,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PreviewReason {
    TooLarge,
    Animated,
    #[default]
    Unsupported,
}

#[derive(Clone)]
pub(crate) struct ImageDoc {
    pub image: Arc<Image>,
    pub bytes: Arc<[u8]>,
    pub format: ImageFormat,
    pub dimensions: (u32, u32),
    pub size: u64,
    pub zoom_pct: Option<u16>,
}

impl ImageDoc {
    pub(crate) fn gpui_image(&self) -> Image {
        Image::from_bytes(self.format, self.bytes.to_vec())
    }

    pub(crate) fn format_label(&self) -> &'static str {
        match self.format {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::Gif => "GIF",
            ImageFormat::Webp => "WEBP",
            _ => "IMAGE",
        }
    }

    pub(crate) fn step_zoom(&mut self, zoom_in: bool) {
        let current = self.zoom_pct.unwrap_or(100);
        let next = if zoom_in {
            ZOOM_STEPS
                .iter()
                .copied()
                .find(|&step| step > current)
                .unwrap_or(MAX_ZOOM)
        } else {
            ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&step| step < current)
                .unwrap_or(MIN_ZOOM)
        };
        self.zoom_pct = Some(next);
    }

    pub(crate) fn reset_zoom(&mut self) {
        self.zoom_pct = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MediaDoc {
    pub media_kind: MediaKind,
    pub mime_type: SharedString,
    pub size: u64,
    pub dimensions: Option<(u32, u32)>,
    pub limit: Option<u64>,
    pub reason: PreviewReason,
}

pub(crate) enum DecodedPreview {
    Text {
        text: String,
        size: u64,
        version: Option<String>,
        redacted: bool,
    },
    Image(ImageDoc),
    Media(MediaDoc),
    Binary(u64),
    TooLarge {
        size: u64,
        limit: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum WirePreview {
    Text {
        text: String,
        size: u64,
        version: Option<String>,
        redacted: bool,
    },
    Image {
        #[serde(rename = "mimeType")]
        mime_type: String,
        size: u64,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        data: String,
    },
    Media {
        #[serde(rename = "mediaKind")]
        media_kind: MediaKind,
        #[serde(rename = "mimeType")]
        mime_type: String,
        size: u64,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(rename = "tooLarge", default)]
        too_large: bool,
        #[serde(default)]
        limit: Option<u64>,
        #[serde(default)]
        reason: Option<PreviewReason>,
    },
    Binary {
        size: u64,
    },
    TooLarge {
        size: u64,
        #[serde(default)]
        limit: Option<u64>,
    },
}

/// Matches the media/document extensions handled by `files.read({ asText: false })`,
/// excluding `.svg` so SVG stays directly inspectable and editable as safe text.
pub(crate) fn is_media_preview_path(path: &str) -> bool {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "avif"
            | "bmp"
            | "ico"
            | "mp3"
            | "wav"
            | "m4a"
            | "aac"
            | "ogg"
            | "oga"
            | "opus"
            | "flac"
            | "weba"
            | "mp4"
            | "m4v"
            | "webm"
            | "mov"
            | "mkv"
            | "pdf"
            | "docx"
            | "xlsx"
            | "xls"
            | "pptx"
    )
}

fn dims_within_limit(w: u32, h: u32) -> bool {
    w >= 1
        && h >= 1
        && w <= MAX_IMAGE_DIMENSION
        && h <= MAX_IMAGE_DIMENSION
        && u64::from(w) * u64::from(h) <= MAX_IMAGE_PIXELS
}

enum InspectedImage {
    Ok(u32, u32),
    TooLarge(u32, u32),
    Animated(Option<(u32, u32)>),
    Unsupported,
}

// Run off the UI thread so base64 decoding, header dimension parsing, and animation checks
// never stall GPUI or risk unbounded decode memory on malformed/oversized images.
pub(crate) fn decode_preview(value: Value) -> Result<DecodedPreview, Failure> {
    let wire: WirePreview = serde_json::from_value(value).map_err(|_| Failure::Failed)?;
    match wire {
        WirePreview::Text {
            text,
            size,
            version,
            redacted,
        } => Ok(DecodedPreview::Text {
            text,
            size,
            version,
            redacted,
        }),
        WirePreview::Binary { size } => Ok(DecodedPreview::Binary(size)),
        WirePreview::TooLarge { size, limit } => Ok(DecodedPreview::TooLarge { size, limit }),
        WirePreview::Media {
            media_kind,
            mime_type,
            size,
            width,
            height,
            too_large,
            limit,
            reason,
        } => {
            let reason = reason.unwrap_or(if too_large {
                PreviewReason::TooLarge
            } else {
                PreviewReason::Unsupported
            });
            Ok(DecodedPreview::Media(MediaDoc {
                media_kind,
                mime_type: mime_type.into(),
                size,
                dimensions: width.zip(height).filter(|&(w, h)| w > 0 && h > 0),
                limit,
                reason,
            }))
        }
        WirePreview::Image {
            mime_type,
            size,
            width,
            height,
            data,
        } => {
            if size > IMAGE_PREVIEW_LIMIT as u64 {
                return Ok(DecodedPreview::Media(MediaDoc {
                    media_kind: MediaKind::Image,
                    mime_type: mime_type.into(),
                    size,
                    dimensions: width.zip(height).filter(|&(w, h)| w > 0 && h > 0),
                    limit: Some(IMAGE_PREVIEW_LIMIT as u64),
                    reason: PreviewReason::TooLarge,
                }));
            }
            let bytes = decode_base64(&data, IMAGE_PREVIEW_LIMIT).ok_or(Failure::Failed)?;
            let format = detect_image_format(&bytes).ok_or(Failure::Failed)?;
            if format_mime(format) != mime_type {
                return Err(Failure::Failed);
            }
            let actual_size = bytes.len() as u64;
            match inspect_image_bytes(format, &bytes) {
                InspectedImage::Ok(w, h) => {
                    let image = Arc::new(Image::from_bytes(format, bytes.clone()));
                    Ok(DecodedPreview::Image(ImageDoc {
                        image,
                        bytes: Arc::from(bytes),
                        format,
                        dimensions: (w, h),
                        size: actual_size,
                        zoom_pct: None,
                    }))
                }
                InspectedImage::TooLarge(w, h) => Ok(DecodedPreview::Media(MediaDoc {
                    media_kind: MediaKind::Image,
                    mime_type: mime_type.into(),
                    size: actual_size,
                    dimensions: Some((w, h)),
                    limit: Some(IMAGE_PREVIEW_LIMIT as u64),
                    reason: PreviewReason::TooLarge,
                })),
                InspectedImage::Animated(dimensions) => Ok(DecodedPreview::Media(MediaDoc {
                    media_kind: MediaKind::Image,
                    mime_type: mime_type.into(),
                    size: actual_size,
                    dimensions,
                    limit: None,
                    reason: PreviewReason::Animated,
                })),
                InspectedImage::Unsupported => Ok(DecodedPreview::Media(MediaDoc {
                    media_kind: MediaKind::Image,
                    mime_type: mime_type.into(),
                    size: actual_size,
                    dimensions: None,
                    limit: None,
                    reason: PreviewReason::Unsupported,
                })),
            }
        }
    }
}

fn format_mime(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Gif => "image/gif",
        ImageFormat::Webp => "image/webp",
        _ => "",
    }
}

fn decode_base64(input: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    let (chunks, remainder) = raw.as_chunks::<4>();
    if chunks.is_empty() || !remainder.is_empty() {
        return None;
    }
    let max_encoded = max_bytes.div_ceil(3) * 4;
    if raw.len() > max_encoded {
        return None;
    }
    let mut out = Vec::with_capacity(chunks.len() * 3);
    let total_chunks = chunks.len();
    for (idx, chunk) in chunks.iter().enumerate() {
        let last = idx + 1 == total_chunks;
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        match (chunk[2], chunk[3]) {
            (b'=', b'=') => {
                if !last || (b & 0x0F) != 0 {
                    return None;
                }
                out.push((a << 2) | (b >> 4));
            }
            (c_byte, b'=') => {
                let c = b64_val(c_byte)?;
                if !last || (c & 0x03) != 0 {
                    return None;
                }
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
            }
            (b'=', _) => return None,
            (c_byte, d_byte) => {
                let c = b64_val(c_byte)?;
                let d = b64_val(d_byte)?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
        }
        if out.len() > max_bytes {
            return None;
        }
    }
    Some(out)
}

fn b64_val(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn detect_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some(ImageFormat::Webp)
    } else {
        None
    }
}

fn inspect_image_bytes(format: ImageFormat, bytes: &[u8]) -> InspectedImage {
    match format {
        ImageFormat::Png => inspect_png(bytes),
        ImageFormat::Jpeg => inspect_jpeg(bytes),
        ImageFormat::Gif => inspect_gif(bytes),
        ImageFormat::Webp => inspect_webp(bytes),
        _ => InspectedImage::Unsupported,
    }
}

fn inspect_png(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return InspectedImage::Unsupported;
    }
    let Ok(ihdr_len_bytes): Result<[u8; 4], _> = bytes[8..12].try_into() else {
        return InspectedImage::Unsupported;
    };
    if u32::from_be_bytes(ihdr_len_bytes) != 13 || &bytes[12..16] != b"IHDR" {
        return InspectedImage::Unsupported;
    }
    let (Ok(wb), Ok(hb)) = (bytes[16..20].try_into(), bytes[20..24].try_into()) else {
        return InspectedImage::Unsupported;
    };
    let w = u32::from_be_bytes(wb);
    let h = u32::from_be_bytes(hb);
    if w == 0 || h == 0 {
        return InspectedImage::Unsupported;
    }
    let mut pos = 8usize;
    let mut chunks = 0usize;
    while pos.saturating_add(12) <= bytes.len() && chunks < MAX_INSPECT_CHUNKS {
        chunks += 1;
        let Ok(len_bytes): Result<[u8; 4], _> = bytes[pos..pos + 4].try_into() else {
            return InspectedImage::Unsupported;
        };
        let chunk_len = u32::from_be_bytes(len_bytes) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let Some(next) = pos.checked_add(12).and_then(|p| p.checked_add(chunk_len)) else {
            return InspectedImage::Unsupported;
        };
        if next > bytes.len() {
            return InspectedImage::Unsupported;
        }
        if kind == b"acTL" {
            return InspectedImage::Animated(Some((w, h)));
        }
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        pos = next;
    }
    if dims_within_limit(w, h) {
        InspectedImage::Ok(w, h)
    } else {
        InspectedImage::TooLarge(w, h)
    }
}

fn inspect_jpeg(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 4 || !bytes.starts_with(b"\xff\xd8\xff") {
        return InspectedImage::Unsupported;
    }
    let mut i = 2usize;
    let mut chunks = 0usize;
    while i + 1 < bytes.len() && chunks < MAX_INSPECT_CHUNKS * 4 {
        chunks += 1;
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let Ok(len_bytes): Result<[u8; 2], _> = bytes[i..i + 2].try_into() else {
            break;
        };
        let seg_len = usize::from(u16::from_be_bytes(len_bytes));
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        );
        if is_sof && seg_len >= 7 {
            let (Ok(hb), Ok(wb)) = (
                bytes[i + 3..i + 5].try_into(),
                bytes[i + 5..i + 7].try_into(),
            ) else {
                return InspectedImage::Unsupported;
            };
            let h = u32::from(u16::from_be_bytes(hb));
            let w = u32::from(u16::from_be_bytes(wb));
            if w == 0 || h == 0 {
                return InspectedImage::Unsupported;
            }
            return if dims_within_limit(w, h) {
                InspectedImage::Ok(w, h)
            } else {
                InspectedImage::TooLarge(w, h)
            };
        }
        i += seg_len;
    }
    InspectedImage::Unsupported
}

fn skip_gif_sub_blocks(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        let len = usize::from(bytes[pos]);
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
    if bytes.len() < 14 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return InspectedImage::Unsupported;
    }
    let (Ok(wb), Ok(hb)) = (bytes[6..8].try_into(), bytes[8..10].try_into()) else {
        return InspectedImage::Unsupported;
    };
    let mut max_w = u32::from(u16::from_le_bytes(wb));
    let mut max_h = u32::from(u16::from_le_bytes(hb));
    if max_w == 0 || max_h == 0 {
        return InspectedImage::Unsupported;
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if (packed & 0x80) != 0 {
        let gct = 3usize * (1usize << (usize::from(packed & 0x07) + 1));
        pos = pos.saturating_add(gct);
        if pos > bytes.len() {
            return InspectedImage::Unsupported;
        }
    }
    let mut frames = 0usize;
    let mut blocks = 0usize;
    while pos < bytes.len() && blocks < MAX_INSPECT_CHUNKS * 4 {
        blocks += 1;
        let introducer = bytes[pos];
        pos += 1;
        match introducer {
            0x3B => break,
            0x21 => {
                if pos >= bytes.len() {
                    return InspectedImage::Unsupported;
                }
                pos += 1;
                let Some(next) = skip_gif_sub_blocks(bytes, pos) else {
                    return InspectedImage::Unsupported;
                };
                pos = next;
            }
            0x2C => {
                if pos + 9 > bytes.len() {
                    return InspectedImage::Unsupported;
                }
                let (Ok(iwb), Ok(ihb)) = (
                    bytes[pos + 4..pos + 6].try_into(),
                    bytes[pos + 6..pos + 8].try_into(),
                ) else {
                    return InspectedImage::Unsupported;
                };
                let img_w = u32::from(u16::from_le_bytes(iwb));
                let img_h = u32::from(u16::from_le_bytes(ihb));
                let img_packed = bytes[pos + 8];
                pos += 9;
                if img_w == 0 || img_h == 0 {
                    return InspectedImage::Unsupported;
                }
                max_w = max_w.max(img_w);
                max_h = max_h.max(img_h);
                frames += 1;
                if frames > 1 {
                    return InspectedImage::Animated(Some((max_w, max_h)));
                }
                if (img_packed & 0x80) != 0 {
                    let lct = 3usize * (1usize << (usize::from(img_packed & 0x07) + 1));
                    pos = pos.saturating_add(lct);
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
            }
            _ => return InspectedImage::Unsupported,
        }
    }
    if frames != 1 {
        return InspectedImage::Unsupported;
    }
    if dims_within_limit(max_w, max_h) {
        InspectedImage::Ok(max_w, max_h)
    } else {
        InspectedImage::TooLarge(max_w, max_h)
    }
}

fn inspect_webp(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 20 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return InspectedImage::Unsupported;
    }
    let mut pos = 12usize;
    let mut dims: Option<(u32, u32)> = None;
    let mut chunks = 0usize;
    while pos.saturating_add(8) <= bytes.len() && chunks < MAX_INSPECT_CHUNKS {
        chunks += 1;
        let fourcc = &bytes[pos..pos + 4];
        let Ok(len_bytes): Result<[u8; 4], _> = bytes[pos + 4..pos + 8].try_into() else {
            return InspectedImage::Unsupported;
        };
        let chunk_len = u32::from_le_bytes(len_bytes) as usize;
        let payload = pos + 8;
        let Some(end) = payload.checked_add(chunk_len) else {
            return InspectedImage::Unsupported;
        };
        if end > bytes.len() {
            return InspectedImage::Unsupported;
        }
        let Some(next) = end.checked_add(chunk_len & 1) else {
            return InspectedImage::Unsupported;
        };
        match fourcc {
            b"ANIM" | b"ANMF" => return InspectedImage::Animated(dims),
            b"VP8X" => {
                if chunk_len < 10 {
                    return InspectedImage::Unsupported;
                }
                let flags = bytes[payload];
                let w = 1
                    + (u32::from(bytes[payload + 4])
                        | (u32::from(bytes[payload + 5]) << 8)
                        | (u32::from(bytes[payload + 6]) << 16));
                let h = 1
                    + (u32::from(bytes[payload + 7])
                        | (u32::from(bytes[payload + 8]) << 8)
                        | (u32::from(bytes[payload + 9]) << 16));
                dims = Some((w, h));
                if (flags & 0x02) != 0 {
                    return InspectedImage::Animated(dims);
                }
            }
            b"VP8L" if dims.is_none() => {
                if chunk_len < 5 || bytes[payload] != 0x2F {
                    return InspectedImage::Unsupported;
                }
                let Ok(bits_bytes): Result<[u8; 4], _> = bytes[payload + 1..payload + 5].try_into()
                else {
                    return InspectedImage::Unsupported;
                };
                let bits = u32::from_le_bytes(bits_bytes);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                dims = Some((w, h));
            }
            b"VP8 " if dims.is_none() => {
                if chunk_len < 10
                    || (bytes[payload] & 0x01) != 0
                    || &bytes[payload + 3..payload + 6] != b"\x9d\x01\x2a"
                {
                    return InspectedImage::Unsupported;
                }
                let (Ok(wb), Ok(hb)) = (
                    bytes[payload + 6..payload + 8].try_into(),
                    bytes[payload + 8..payload + 10].try_into(),
                ) else {
                    return InspectedImage::Unsupported;
                };
                let w = u32::from(u16::from_le_bytes(wb) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes(hb) & 0x3FFF);
                dims = Some((w, h));
            }
            _ => {}
        }
        pos = next;
    }
    let Some((w, h)) = dims.filter(|&(w, h)| w > 0 && h > 0) else {
        return InspectedImage::Unsupported;
    };
    if dims_within_limit(w, h) {
        InspectedImage::Ok(w, h)
    } else {
        InspectedImage::TooLarge(w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg==";

    fn encode_b64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let a = chunk[0];
            let b = *chunk.get(1).unwrap_or(&0);
            let c = *chunk.get(2).unwrap_or(&0);
            out.push(TABLE[(a >> 2) as usize] as char);
            out.push(TABLE[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
            out.push(if chunk.len() >= 2 {
                TABLE[(((b & 0x0F) << 2) | (c >> 6)) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() == 3 {
                TABLE[(c & 0x3F) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    fn make_png(width: u32, height: u32, animated: bool) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut push_chunk = |kind: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&[0; 4]);
        };
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        push_chunk(b"IHDR", &ihdr);
        if animated {
            push_chunk(b"acTL", &[0; 8]);
        }
        push_chunk(b"IDAT", &[0]);
        push_chunk(b"IEND", &[]);
        out
    }

    #[test]
    fn recognizes_media_extensions_while_keeping_svg_as_editable_text() {
        assert!(is_media_preview_path("assets/logo.PNG"));
        assert!(is_media_preview_path("docs/spec.pdf"));
        assert!(is_media_preview_path("clips/demo.mp4"));
        assert!(!is_media_preview_path("assets/icon.svg"));
        assert!(!is_media_preview_path("src/main.rs"));
        assert!(!is_media_preview_path("README"));
    }

    #[test]
    fn decodes_valid_png_and_blocks_pixel_bombs_and_animations() {
        let decoded = decode_preview(json!({
            "kind": "image",
            "mimeType": "image/png",
            "size": 67,
            "data": TINY_PNG_B64
        }))
        .unwrap();
        let DecodedPreview::Image(doc) = decoded else {
            panic!("expected image doc");
        };
        assert_eq!(doc.format, ImageFormat::Png);
        assert_eq!(doc.dimensions, (1, 1));
        assert_eq!(doc.format_label(), "PNG");

        // Pixel bomb (5000x5000 = 25 MP > 16 MP) stays non-previewable media.
        let bomb = make_png(5000, 5000, false);
        let decoded_bomb = decode_preview(json!({
            "kind": "image",
            "mimeType": "image/png",
            "size": bomb.len(),
            "data": encode_b64(&bomb)
        }))
        .unwrap();
        assert!(matches!(
            decoded_bomb,
            DecodedPreview::Media(MediaDoc {
                reason: PreviewReason::TooLarge,
                dimensions: Some((5000, 5000)),
                ..
            })
        ));

        // APNG stays non-previewable animated media.
        let apng = make_png(64, 64, true);
        let decoded_apng = decode_preview(json!({
            "kind": "image",
            "mimeType": "image/png",
            "size": apng.len(),
            "data": encode_b64(&apng)
        }))
        .unwrap();
        assert!(matches!(
            decoded_apng,
            DecodedPreview::Media(MediaDoc {
                reason: PreviewReason::Animated,
                dimensions: Some((64, 64)),
                ..
            })
        ));

        // MIME mismatch & invalid base64 fail.
        assert!(
            decode_preview(json!({
                "kind": "image",
                "mimeType": "image/jpeg",
                "size": 67,
                "data": TINY_PNG_B64
            }))
            .is_err()
        );
        assert!(decode_base64("abc", 16).is_none());
        assert!(decode_base64("AB==", 16).is_none());
        assert!(decode_base64("AAAA", 2).is_none());
    }

    #[test]
    fn decodes_media_metadata_and_too_large_limits() {
        let doc = decode_preview(json!({
            "kind": "media",
            "mediaKind": "document",
            "mimeType": "application/pdf",
            "size": 2048,
            "tooLarge": false,
            "reason": "unsupported"
        }))
        .unwrap();
        assert!(matches!(
            doc,
            DecodedPreview::Media(MediaDoc {
                media_kind: MediaKind::Document,
                size: 2048,
                reason: PreviewReason::Unsupported,
                ..
            })
        ));
        let large = decode_preview(json!({
            "kind": "too-large",
            "size": 2_000_000,
            "limit": 1_048_576
        }))
        .unwrap();
        assert!(matches!(
            large,
            DecodedPreview::TooLarge {
                size: 2_000_000,
                limit: Some(1_048_576)
            }
        ));
    }
}
