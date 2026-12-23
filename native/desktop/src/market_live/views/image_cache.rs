//! Async off-UI-thread decoding, safe `image/svg+xml` rasterization, and bounded
//! generation-fenced caching for `PluginPageBlock::Image` payloads.

use std::{
    collections::{HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    io::Cursor,
    sync::Arc,
};

use gpui::{Image, ImageFormat};
use image::RgbaImage;

use super::super::model::PluginPicture;
use crate::base64::decode_base64;

pub(super) const MAX_DECODED_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_DECODED_SVG_BYTES: usize = 512 * 1024;
const MAX_IMAGE_DIM: u32 = 8192;
const MAX_IMAGE_PIXELS: u64 = 48_000_000;
const MAX_IMAGE_ALLOC: u64 = 32 * 1024 * 1024;
const MAX_SVG_RASTER_DIM: u32 = 1440;
const MAX_SVG_RASTER_PIXELS: u64 = 4_000_000;
pub(super) const MAX_CACHED_VIEW_IMAGES: usize = 64;

const BANNED_SVG_ELEMENTS: [&str; 10] = [
    "<script",
    "<foreignobject",
    "<iframe",
    "<object",
    "<embed",
    "<audio",
    "<video",
    "<animate",
    "<set",
    "<!doctype",
];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ViewImageCacheKey {
    hash: String,
    src_hash: u64,
    width: u32,
    height: u32,
}

impl ViewImageCacheKey {
    pub(super) fn for_picture(pic: &PluginPicture) -> Self {
        let mut h = DefaultHasher::new();
        pic.src.as_deref().unwrap_or("").hash(&mut h);
        Self {
            hash: pic.hash.clone(),
            src_hash: h.finish(),
            width: pic.width,
            height: pic.height,
        }
    }
}

#[derive(Clone)]
pub(super) struct DecodedImagePayload {
    pub(super) image: Arc<Image>,
    pub(super) width: u32,
    pub(super) height: u32,
}

#[derive(Clone)]
pub(super) enum DecodedViewImage {
    Pending,
    Ready {
        image: Arc<Image>,
        width: u32,
        height: u32,
    },
    Failed,
}

#[derive(Default)]
pub(crate) struct ViewImageCache {
    entries: HashMap<ViewImageCacheKey, DecodedViewImage>,
    order: VecDeque<ViewImageCacheKey>,
    generation: u64,
}

impl ViewImageCache {
    pub(super) fn lookup(&self, pic: &PluginPicture) -> Option<&DecodedViewImage> {
        let exact = ViewImageCacheKey::for_picture(pic);
        if let Some(entry) = self.entries.get(&exact) {
            return Some(entry);
        }
        // Match upstream `PagePictures` semantics: when a refresh omits `src` for an
        // already-known hash, resolve against the cached decoded entry for that hash.
        if pic.src.is_none() && !pic.hash.is_empty() {
            if let Some((_, entry)) = self.entries.iter().find(|(k, v)| {
                k.hash == pic.hash
                    && k.width == pic.width
                    && k.height == pic.height
                    && matches!(v, DecodedViewImage::Ready { .. })
            }) {
                return Some(entry);
            }
            if let Some((_, entry)) = self
                .entries
                .iter()
                .find(|(k, v)| k.hash == pic.hash && matches!(v, DecodedViewImage::Ready { .. }))
            {
                return Some(entry);
            }
            if let Some((_, entry)) = self
                .entries
                .iter()
                .find(|(k, v)| k.hash == pic.hash && matches!(v, DecodedViewImage::Pending))
            {
                return Some(entry);
            }
        }
        None
    }

    pub(super) fn mark_pending(&mut self, key: ViewImageCacheKey) -> u64 {
        if !self.entries.contains_key(&key) {
            self.evict_if_full();
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, DecodedViewImage::Pending);
        self.generation
    }

    pub(super) fn finish(
        &mut self,
        generation: u64,
        key: ViewImageCacheKey,
        decoded: Option<DecodedImagePayload>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        if !self.entries.contains_key(&key) {
            self.evict_if_full();
            self.order.push_back(key.clone());
        }
        let next = match decoded {
            Some(payload) => DecodedViewImage::Ready {
                image: payload.image,
                width: payload.width,
                height: payload.height,
            },
            None => DecodedViewImage::Failed,
        };
        self.entries.insert(key, next);
        true
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    fn evict_if_full(&mut self) {
        while self.entries.len() >= MAX_CACHED_VIEW_IMAGES {
            let evict_idx = self
                .order
                .iter()
                .position(|k| !matches!(self.entries.get(k), Some(DecodedViewImage::Pending)))
                .unwrap_or(0);
            if let Some(removed) = self.order.remove(evict_idx) {
                self.entries.remove(&removed);
            } else {
                break;
            }
        }
    }
}

pub(super) fn compute_image_display_height(
    pic_w: u32,
    pic_h: u32,
    decoded_w: u32,
    decoded_h: u32,
    narrow: bool,
) -> f32 {
    let max_h = if narrow { 300. } else { 480. };
    let eff_w = if pic_w > 0 { pic_w } else { decoded_w };
    let eff_h = if pic_h > 0 { pic_h } else { decoded_h };
    if eff_w > 0 && eff_h > 0 {
        let ref_w = if narrow { 360. } else { 720. };
        let scaled = if (eff_w as f32) > ref_w {
            (eff_h as f32) * (ref_w / eff_w as f32)
        } else {
            eff_h as f32
        };
        scaled.clamp(24., max_h)
    } else if eff_h > 0 {
        (eff_h as f32).clamp(24., max_h)
    } else {
        180.
    }
}

/// Decodes a validated `data:image/*` payload off the UI thread.
/// Supports `png`, `jpeg`/`jpg`, `webp`, `gif` (base64) and safe `svg+xml` (base64 or UTF-8).
pub(super) fn decode_data_image(
    src: &str,
    hint_w: u32,
    hint_h: u32,
) -> Option<DecodedImagePayload> {
    if src.len() < 11 || !src[..11].eq_ignore_ascii_case("data:image/") {
        return None;
    }
    let rest = &src[11..];
    let (meta, payload) = rest.split_once(',')?;
    let mut parts = meta.split(';').map(str::trim);
    let subtype = parts.next()?.to_ascii_lowercase();
    let mut is_base64 = false;
    for param in parts {
        if param.is_empty() {
            continue;
        }
        if param.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        } else if let Some(charset) = param
            .strip_prefix("charset=")
            .or_else(|| param.strip_prefix("CHARSET="))
        {
            let lower = charset.trim().to_ascii_lowercase();
            if lower != "utf-8" && lower != "utf8" && lower != "us-ascii" {
                return None;
            }
        } else {
            return None;
        }
    }

    if subtype == "svg+xml" {
        let bytes = if is_base64 {
            decode_base64(payload, MAX_DECODED_SVG_BYTES)?
        } else {
            percent_decode_utf8_svg(payload, MAX_DECODED_SVG_BYTES)?
        };
        return rasterize_plugin_svg(&bytes, hint_w, hint_h);
    }

    if !is_base64 {
        return None;
    }

    let (gpui_format, img_format) = match subtype.as_str() {
        "png" => (ImageFormat::Png, image::ImageFormat::Png),
        "jpeg" | "jpg" => (ImageFormat::Jpeg, image::ImageFormat::Jpeg),
        "webp" => (ImageFormat::Webp, image::ImageFormat::WebP),
        "gif" => (ImageFormat::Gif, image::ImageFormat::Gif),
        _ => return None,
    };

    let bytes = decode_base64(payload, MAX_DECODED_IMAGE_BYTES)?;
    let (w, h) = validate_raster_bytes(&bytes, img_format)?;
    Some(DecodedImagePayload {
        image: Arc::new(Image::from_bytes(gpui_format, bytes)),
        width: w,
        height: h,
    })
}

fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    limits
}

fn validate_raster_bytes(bytes: &[u8], format: image::ImageFormat) -> Option<(u32, u32)> {
    let mut dim_reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    dim_reader.limits(image_limits());
    let (w, h) = dim_reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || (w as u64).saturating_mul(h as u64) > MAX_IMAGE_PIXELS {
        return None;
    }
    let mut decode_reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    decode_reader.limits(image_limits());
    decode_reader.decode().ok()?;
    Some((w, h))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8_svg(input: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let raw = input.as_bytes();
    let mut out = Vec::with_capacity(raw.len().min(max_bytes));
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hi = *raw.get(i + 1)?;
            let lo = *raw.get(i + 2)?;
            let byte = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
            out.push(byte);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
        if out.len() > max_bytes {
            return None;
        }
    }
    std::str::from_utf8(&out).ok()?;
    Some(out)
}

fn has_banned_svg_element(lower: &str) -> bool {
    if lower.contains("<!entity") {
        return true;
    }
    for tag in BANNED_SVG_ELEMENTS {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(tag) {
            let start = search_from + rel;
            let after = start + tag.len();
            if tag.starts_with("<!") {
                return true;
            }
            let next_byte = lower.as_bytes().get(after).copied();
            if matches!(
                next_byte,
                None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
            ) {
                return true;
            }
            search_from = after;
        }
    }
    false
}

fn has_inline_event_handler(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n')
            && bytes[i + 1] == b'o'
            && bytes[i + 2] == b'n'
        {
            let mut j = i + 3;
            let mut letters = 0usize;
            while j < bytes.len() && bytes[j].is_ascii_lowercase() {
                letters += 1;
                j += 1;
            }
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\r' | b'\n') {
                j += 1;
            }
            if letters > 0 && j < bytes.len() && bytes[j] == b'=' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn has_non_local_url_func(lower: &str) -> bool {
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("url(") {
        let mut idx = search_from + rel + 4;
        let bytes = lower.as_bytes();
        while idx < bytes.len() && matches!(bytes[idx], b' ' | b'\t' | b'\r' | b'\n' | b'\'' | b'"')
        {
            idx += 1;
        }
        if bytes.get(idx).copied() != Some(b'#') {
            return true;
        }
        search_from = idx;
    }
    false
}

fn strip_standard_xmlns(lower: &str) -> String {
    let mut cleaned = lower.to_owned();
    for std_ns in [
        "http://www.w3.org/2000/svg",
        "https://www.w3.org/2000/svg",
        "http://www.w3.org/1999/xlink",
        "https://www.w3.org/1999/xlink",
        "http://www.w3.org/xml/1998/namespace",
        "https://www.w3.org/xml/1998/namespace",
    ] {
        cleaned = cleaned.replace(std_ns, "");
    }
    cleaned
}

fn has_non_local_href(cleaned_lower: &str) -> bool {
    for attr in ["xlink:href=", "href="] {
        let mut search_from = 0usize;
        while let Some(rel) = cleaned_lower[search_from..].find(attr) {
            let start = search_from + rel;
            let prev = start
                .checked_sub(1)
                .and_then(|p| cleaned_lower.as_bytes().get(p).copied());
            let attr_boundary = matches!(prev, None | Some(b' ' | b'\t' | b'\r' | b'\n'));
            let mut idx = start + attr.len();
            if attr_boundary {
                let bytes = cleaned_lower.as_bytes();
                while idx < bytes.len()
                    && matches!(bytes[idx], b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'')
                {
                    idx += 1;
                }
                if bytes.get(idx).copied() != Some(b'#') {
                    return true;
                }
            }
            search_from = idx;
        }
    }
    false
}

/// Static SVG safety validator rejecting active content, entities, and external refs.
pub(super) fn is_safe_plugin_svg_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_DECODED_SVG_BYTES || bytes.contains(&0) {
        return false;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.contains("<svg ") || lower.contains("<svg>")) || !lower.ends_with("</svg>") {
        return false;
    }
    let inner_start = lower.find('>').map(|i| i + 1).unwrap_or(lower.len());
    let inner_end = lower.len().saturating_sub("</svg>".len());
    if inner_start >= inner_end || lower[inner_start..inner_end].trim().is_empty() {
        return false;
    }
    if has_banned_svg_element(&lower)
        || has_inline_event_handler(&lower)
        || lower.contains("javascript:")
        || lower.contains("vbscript:")
        || has_non_local_url_func(&lower)
    {
        return false;
    }
    let stripped = strip_standard_xmlns(&lower);
    if stripped.contains("http://")
        || stripped.contains("https://")
        || stripped.contains("file://")
        || stripped.contains("ftp://")
        || has_non_local_href(&stripped)
    {
        return false;
    }
    true
}

/// Rasterizes a validated SVG payload preserving its aspect ratio (or optional declared
/// dimensions) into a hi-DPI PNG `gpui::Image` with all external resource resolvers disabled.
fn rasterize_plugin_svg(bytes: &[u8], hint_w: u32, hint_h: u32) -> Option<DecodedImagePayload> {
    use resvg::{
        tiny_skia::{Pixmap, Transform},
        usvg,
    };

    if !is_safe_plugin_svg_bytes(bytes) {
        return None;
    }

    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options).ok()?;
    let (svg_w, svg_h) = (tree.size().width(), tree.size().height());
    if !svg_w.is_finite() || !svg_h.is_finite() || svg_w <= 0.0 || svg_h <= 0.0 {
        return None;
    }

    let (logical_w, logical_h) = match (hint_w > 0, hint_h > 0) {
        (true, true) => (hint_w as f32, hint_h as f32),
        (true, false) => (hint_w as f32, (hint_w as f32) * (svg_h / svg_w)),
        (false, true) => ((hint_h as f32) * (svg_w / svg_h), hint_h as f32),
        (false, false) => (svg_w, svg_h),
    };
    if !logical_w.is_finite() || !logical_h.is_finite() || logical_w <= 0.0 || logical_h <= 0.0 {
        return None;
    }

    // Rasterize up to 2x for crisp hi-DPI display while respecting dimension and pixel caps.
    let mut raster_scale = 2.0_f32;
    let max_side = (logical_w * raster_scale).max(logical_h * raster_scale);
    if max_side > MAX_SVG_RASTER_DIM as f32 {
        raster_scale *= (MAX_SVG_RASTER_DIM as f32) / max_side;
    }
    let area = (logical_w * raster_scale) * (logical_h * raster_scale);
    if area > MAX_SVG_RASTER_PIXELS as f32 {
        raster_scale *= ((MAX_SVG_RASTER_PIXELS as f32) / area).sqrt();
    }

    let raster_w = (logical_w * raster_scale)
        .round()
        .clamp(1.0, MAX_SVG_RASTER_DIM as f32) as u32;
    let raster_h = (logical_h * raster_scale)
        .round()
        .clamp(1.0, MAX_SVG_RASTER_DIM as f32) as u32;
    if (raster_w as u64).saturating_mul(raster_h as u64) > MAX_SVG_RASTER_PIXELS {
        return None;
    }

    let mut pixmap = Pixmap::new(raster_w, raster_h)?;
    let sx = (raster_w as f32) / svg_w;
    let sy = (raster_h as f32) / svg_h;
    resvg::render(&tree, Transform::from_scale(sx, sy), &mut pixmap.as_mut());

    let rgba = RgbaImage::from_raw(raster_w, raster_h, pixmap.take_demultiplied())?;
    let mut png = Cursor::new(Vec::new());
    rgba.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(DecodedImagePayload {
        image: Arc::new(Image::from_bytes(ImageFormat::Png, png.into_inner())),
        width: logical_w.round().clamp(1.0, MAX_IMAGE_DIM as f32) as u32,
        height: logical_h.round().clamp(1.0, MAX_IMAGE_DIM as f32) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plugin_page_image_decoder_supports_raster_and_safe_svg_and_rejects_unsafe() {
        // Valid 1x1 PNG data URL (also tolerating uppercase prefix and charset param).
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let decoded_png = decode_data_image(png, 0, 0).expect("1x1 png");
        assert_eq!((decoded_png.width, decoded_png.height), (1, 1));

        let upper_png = png.replacen(
            "data:image/png;base64,",
            "DATA:IMAGE/PNG;charset=utf-8;BASE64,",
            1,
        );
        assert!(decode_data_image(&upper_png, 0, 0).is_some());

        // Valid SVG via base64 and via UTF-8 percent-encoded data URL.
        let svg_raw = r##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60" viewBox="0 0 120 60"><rect width="120" height="60" fill="#2563eb"/></svg>"##;
        assert!(is_safe_plugin_svg_bytes(svg_raw.as_bytes()));

        let svg_b64 = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIxMjAiIGhlaWdodD0iNjAiIHZpZXdCb3g9IjAgMCAxMjAgNjAiPjxyZWN0IHdpZHRoPSIxMjAiIGhlaWdodD0iNjAiIGZpbGw9IiMyNTYzZWIiLz48L3N2Zz4=";
        let decoded_svg = decode_data_image(svg_b64, 0, 0).expect("base64 svg");
        assert_eq!((decoded_svg.width, decoded_svg.height), (120, 60));

        // Declared dimension hints preserve aspect ratio when one axis is given, or apply both.
        let decoded_svg_hint = decode_data_image(svg_b64, 240, 0).expect("svg with width hint");
        assert_eq!(
            (decoded_svg_hint.width, decoded_svg_hint.height),
            (240, 120)
        );

        let svg_utf8 = "data:image/svg+xml;charset=utf-8,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%2240%22%20height%3D%2220%22%3E%3Ccircle%20cx%3D%2210%22%20cy%3D%2210%22%20r%3D%228%22%20fill%3D%22red%22%2F%3E%3C%2Fsvg%3E";
        let decoded_utf8 = decode_data_image(svg_utf8, 0, 0).expect("utf-8 svg");
        assert_eq!((decoded_utf8.width, decoded_utf8.height), (40, 20));

        // Unsafe SVGs, corrupt images, and non-data URLs are rejected.
        for bad in [
            "https://example.com/a.png",
            "javascript:alert(1)",
            "data:image/png;base64,not-valid-base64!!!",
            "data:image/png;base64,AAAA",
            "data:image/svg+xml;charset=utf-8,%3Csvg%3E%3Cscript%3Ealert(1)%3C/script%3E%3C/svg%3E",
            "data:image/svg+xml;charset=utf-8,%3Csvg%20onload%3D%22alert(1)%22%3E%3Crect%20width%3D%2210%22%20height%3D%2210%22/%3E%3C/svg%3E",
            "data:image/svg+xml;charset=utf-8,%3Csvg%3E%3Cimage%20href%3D%22https://evil.example/x.png%22/%3E%3C/svg%3E",
            "data:image/svg+xml;charset=utf-8,%3Csvg%3E%3CforeignObject%3E%3Cdiv/%3E%3C/foreignObject%3E%3C/svg%3E",
            "data:image/svg+xml;charset=utf-8,%3Csvg%3E%3C/svg%3E",
        ] {
            assert!(
                decode_data_image(bad, 0, 0).is_none(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn view_image_cache_isolates_multi_image_sizes_hash_reuse_updates_and_generation() {
        let png_src = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=".to_owned();
        let svg_src = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIxMjAiIGhlaWdodD0iNjAiIHZpZXdCb3g9IjAgMCAxMjAgNjAiPjxyZWN0IHdpZHRoPSIxMjAiIGhlaWdodD0iNjAiIGZpbGw9IiMyNTYzZWIiLz48L3N2Zz4=".to_owned();

        let mut cache = ViewImageCache::default();

        // Two pictures in the same view sharing a hash but with different target sizes stay distinct.
        let pic_small = PluginPicture {
            hash: "h-svg".into(),
            src: Some(svg_src.clone()),
            width: 120,
            height: 60,
        };
        let pic_large = PluginPicture {
            hash: "h-svg".into(),
            src: Some(svg_src.clone()),
            width: 480,
            height: 240,
        };
        let k_small = ViewImageCacheKey::for_picture(&pic_small);
        let k_large = ViewImageCacheKey::for_picture(&pic_large);
        assert_ne!(k_small, k_large);

        let g1 = cache.mark_pending(k_small.clone());
        let g2 = cache.mark_pending(k_large.clone());
        assert!(matches!(
            cache.lookup(&pic_small),
            Some(DecodedViewImage::Pending)
        ));
        assert!(matches!(
            cache.lookup(&pic_large),
            Some(DecodedViewImage::Pending)
        ));

        assert!(cache.finish(g1, k_small, decode_data_image(&svg_src, 120, 60)));
        assert!(cache.finish(g2, k_large, decode_data_image(&svg_src, 480, 240)));

        assert!(matches!(
            cache.lookup(&pic_small),
            Some(DecodedViewImage::Ready {
                width: 120,
                height: 60,
                ..
            })
        ));
        assert!(matches!(
            cache.lookup(&pic_large),
            Some(DecodedViewImage::Ready {
                width: 480,
                height: 240,
                ..
            })
        ));

        // Hash-only refresh (src: None) resolves to the matching Ready entry by hash + size.
        let hash_only_large = PluginPicture {
            hash: "h-svg".into(),
            src: None,
            width: 480,
            height: 240,
        };
        assert!(matches!(
            cache.lookup(&hash_only_large),
            Some(DecodedViewImage::Ready {
                width: 480,
                height: 240,
                ..
            })
        ));

        // Updated src with same hash produces a cache miss so the new image decodes cleanly.
        let updated_src = PluginPicture {
            hash: "h-svg".into(),
            src: Some(png_src.clone()),
            width: 120,
            height: 60,
        };
        assert!(cache.lookup(&updated_src).is_none());

        // Clearing the cache invalidates stale in-flight completions from an older generation.
        let stale_key = ViewImageCacheKey::for_picture(&updated_src);
        let stale_gen = cache.mark_pending(stale_key.clone());
        cache.clear();
        assert!(!cache.finish(stale_gen, stale_key, decode_data_image(&png_src, 1, 1)));
        assert_eq!(cache.len(), 0);

        // Bounded eviction keeps capacity <= MAX_CACHED_VIEW_IMAGES without freezing new inserts.
        for i in 0..(MAX_CACHED_VIEW_IMAGES + 10) {
            let p = PluginPicture {
                hash: format!("img-{i}"),
                src: Some(png_src.clone()),
                width: 32,
                height: 32,
            };
            let k = ViewImageCacheKey::for_picture(&p);
            let cache_gen = cache.mark_pending(k.clone());
            assert!(cache.finish(cache_gen, k, decode_data_image(&png_src, 32, 32)));
        }
        assert_eq!(cache.len(), MAX_CACHED_VIEW_IMAGES);
        let newest = PluginPicture {
            hash: format!("img-{}", MAX_CACHED_VIEW_IMAGES + 9),
            src: Some(png_src),
            width: 32,
            height: 32,
        };
        assert!(matches!(
            cache.lookup(&newest),
            Some(DecodedViewImage::Ready { .. })
        ));

        // Display height respects aspect ratio, narrow/wide caps, and decoded fallback dimensions.
        assert_eq!(compute_image_display_height(0, 0, 120, 60, false), 60.0);
        assert_eq!(compute_image_display_height(1440, 720, 0, 0, false), 360.0);
        assert_eq!(compute_image_display_height(1440, 720, 0, 0, true), 180.0);
        assert_eq!(compute_image_display_height(200, 1000, 0, 0, false), 480.0);
        assert_eq!(compute_image_display_height(200, 1000, 0, 0, true), 300.0);
    }
}
