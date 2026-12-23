//! Safe SVG validation, optional `currentColor` tinting, and bounded `resvg` rasterization
//! for Bot avatar packs (`data:image/svg+xml;base64,...` and local `.svg` files).
//! Mirrors `@shared/avatar-packs.ts:validateAvatarSvg` and blocks all external resource loading.

use gpui::Rgba;
use image::RgbaImage;

use crate::{pages::kit::BotPalette, ui::Theme};

pub(crate) const MAX_AVATAR_SVG_BYTES: usize = 128 * 1024;

const BANNED_ELEMENTS: [&str; 10] = [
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

fn has_banned_element(lower: &str) -> bool {
    if lower.contains("<!entity") {
        return true;
    }
    for tag in BANNED_ELEMENTS {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(tag) {
            let start = search_from + rel;
            let after = start + tag.len();
            if tag.starts_with("<!") {
                return true;
            }
            let next_byte = lower.as_bytes().get(after).copied();
            let boundary = matches!(
                next_byte,
                None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
            );
            if boundary {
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

/// Static SVG safety validator matching `src/shared/avatar-packs.ts:validateAvatarSvg`.
/// Rejects scripts, inline handlers, `foreignObject`, SMIL elements, XML entities,
/// `javascript:`/`vbscript:`, non-local `url(...)`/`href`, and external URLs.
pub(crate) fn is_safe_avatar_svg_bytes(bytes: &[u8]) -> bool {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_SVG_BYTES || bytes.contains(&0) {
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
    // Reject empty `<svg></svg>` with no drawable elements.
    let inner_start = lower.find('>').map(|i| i + 1).unwrap_or(lower.len());
    let inner_end = lower.len().saturating_sub("</svg>".len());
    if inner_start >= inner_end || lower[inner_start..inner_end].trim().is_empty() {
        return false;
    }
    if has_banned_element(&lower)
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

/// Converts a `BotPalette`'s foreground color in the active theme into `#RRGGBB` for
/// `mode: "tinted"` SVG avatar packs.
pub(crate) fn palette_tint_hex(palette: BotPalette, t: Theme) -> String {
    let (_, fg) = palette.colors(t);
    let rgba = Rgba::from(fg);
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Replaces `currentColor` (ASCII case-insensitive) with a validated `#RRGGBB` hex color
/// for `mode: "tinted"` SVG avatar packs.
pub(crate) fn apply_svg_tint(svg_text: &str, hex_color: &str) -> String {
    let valid_hex = hex_color.len() == 7
        && hex_color.starts_with('#')
        && hex_color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit);
    if !valid_hex {
        return svg_text.to_owned();
    }
    let needle = "currentcolor";
    let lower = svg_text.to_ascii_lowercase();
    if !lower.contains(needle) {
        return svg_text.to_owned();
    }
    let mut out = String::with_capacity(svg_text.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(needle) {
        let pos = cursor + rel;
        out.push_str(&svg_text[cursor..pos]);
        out.push_str(hex_color);
        cursor = pos + needle.len();
    }
    out.push_str(&svg_text[cursor..]);
    out
}

/// Validates and rasterizes an SVG payload into a centered square `edge_px x edge_px` RGBA image
/// via `resvg`, with all external image/font href resolvers disabled.
pub(crate) fn rasterize_safe_svg(
    bytes: &[u8],
    edge_px: u32,
    tint_hex: Option<&str>,
) -> Option<RgbaImage> {
    use resvg::{
        tiny_skia::{Pixmap, Transform},
        usvg,
    };

    if edge_px == 0 || !is_safe_avatar_svg_bytes(bytes) {
        return None;
    }

    let tinted_owned;
    let source_bytes: &[u8] = if let Some(hex) = tint_hex {
        let text = std::str::from_utf8(bytes).ok()?;
        tinted_owned = apply_svg_tint(text, hex);
        tinted_owned.as_bytes()
    } else {
        bytes
    };

    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(source_bytes, &options).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }

    let edge_f = edge_px as f32;
    let scale = (edge_f / w).min(edge_f / h);
    let dx = (edge_f - w * scale) * 0.5;
    let dy = (edge_f - h * scale) * 0.5;
    let mut pixmap = Pixmap::new(edge_px, edge_px)?;
    let transform = Transform::from_scale(scale, scale).post_translate(dx, dy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    RgbaImage::from_raw(edge_px, edge_px, pixmap.take_demultiplied())
}
