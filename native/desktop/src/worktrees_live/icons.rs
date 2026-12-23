//! Custom project icon model, presets, color swatches, emoji list, bounded
//! background rasterization (PNG/WebP/JPEG/GIF/ICO/SVG via `image` + `resvg`),
//! and GPUI binary image rendering for both Project Settings and Sidebar.
use std::{io::Cursor, path::Path, sync::Arc};

use gpui::{AnyElement, Hsla, Image, ImageFormat, ObjectFit, div, hsla, img, prelude::*, px};
use image::{ImageReader, Limits, RgbaImage, imageops};
use serde::{Deserialize, Serialize};

use crate::{
    base64::{decode_base64, encode_base64},
    ui::{Theme, icon},
};

const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CACHED_IMAGE_BYTES: usize = 32 * 1024;
const MAX_ICON_PX: u32 = 64;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum ProjectIcon {
    Icon {
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
    },
    Emoji {
        value: String,
    },
    Image {
        value: String,
        #[serde(default, rename = "dataUrl", skip_serializing_if = "Option::is_none")]
        data_url: Option<String>,
    },
}

/// Curated subset of upstream `PROJECT_ICON_NAMES` mapped to Hugeicons compiled into desktop.
pub(crate) const BUILTIN_ICONS: &[(&str, &str, &str, &str)] = &[
    ("folder", "Folder01Icon", "Folder", "文件夹"),
    ("code", "CodeIcon", "Code", "代码"),
    ("terminal", "CommandLineIcon", "Terminal", "终端"),
    ("git-branch", "GitBranchIcon", "Branch", "分支"),
    ("bug", "Bug01Icon", "Bug", "调试"),
    ("wrench", "Wrench01Icon", "Tools", "工具"),
    ("settings", "Settings02Icon", "Settings", "设置"),
    ("globe", "Globe02Icon", "Web", "网页"),
    ("database", "DatabaseIcon", "Database", "数据库"),
    ("sparkles", "SparklesIcon", "AI", "智能"),
    ("rocket", "RocketIcon", "Rocket", "发布"),
    ("layers", "Layers01Icon", "Layers", "分层"),
    ("file", "File01Icon", "Docs", "文档"),
    ("chart", "ChartLineData01Icon", "Chart", "图表"),
    ("shield", "Shield01Icon", "Security", "安全"),
    ("lock", "LockIcon", "Private", "私密"),
    ("star", "StarIcon", "Star", "星标"),
];

pub(crate) const COLOR_SWATCHES: &[(Option<&str>, &str, &str)] = &[
    (None, "Default", "默认"),
    (Some("red"), "Red", "红色"),
    (Some("orange"), "Orange", "橙色"),
    (Some("yellow"), "Yellow", "黄色"),
    (Some("green"), "Green", "绿色"),
    (Some("blue"), "Blue", "蓝色"),
    (Some("purple"), "Purple", "紫色"),
    (Some("pink"), "Pink", "粉色"),
    (Some("slate"), "Slate", "灰蓝"),
];

pub(crate) const CURATED_EMOJIS: &[&str] = &[
    "🚀", "⚡", "🔥", "🧠", "🤖", "🛠️", "📦", "🌐", "💻", "📱", "🗄️", "🔒", "🧪", "🎨", "📚", "📝",
    "🎯", "🌟", "💎", "🦊", "🐙", "🧩", "⚙️", "🌱",
];

pub(crate) fn hugeicon_for_project_icon(name: &str) -> &'static str {
    for &(wire, glyph, _, _) in BUILTIN_ICONS {
        if wire == name {
            return glyph;
        }
    }
    "Folder01Icon"
}

pub(crate) fn icon_color_hsla(color: Option<&str>, t: Theme) -> Option<Hsla> {
    let dark = t.dark;
    let c = match color? {
        "red" => hsla(0.0, 0.72, if dark { 0.66 } else { 0.50 }, 1.0),
        "orange" => hsla(0.07, 0.82, if dark { 0.64 } else { 0.48 }, 1.0),
        "yellow" => hsla(0.12, 0.85, if dark { 0.62 } else { 0.42 }, 1.0),
        "green" => hsla(0.38, 0.62, if dark { 0.58 } else { 0.40 }, 1.0),
        "blue" => hsla(0.58, 0.78, if dark { 0.65 } else { 0.48 }, 1.0),
        "purple" => hsla(0.75, 0.68, if dark { 0.70 } else { 0.52 }, 1.0),
        "pink" => hsla(0.92, 0.70, if dark { 0.68 } else { 0.52 }, 1.0),
        "slate" => hsla(0.59, 0.16, if dark { 0.68 } else { 0.44 }, 1.0),
        _ => return None,
    };
    Some(c)
}

fn image_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    limits
}

/// Extracts the largest embedded PNG frame from a Windows `.ico` container, if present.
fn extract_ico_png(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 22 || bytes[0..4] != [0x00, 0x00, 0x01, 0x00] {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 || count > 64 || 6 + count * 16 > bytes.len() {
        return None;
    }
    let mut best: Option<(u32, &[u8])> = None;
    for i in 0..count {
        let entry = &bytes[6 + i * 16..6 + (i + 1) * 16];
        let w = if entry[0] == 0 { 256 } else { entry[0] as u32 };
        let h = if entry[1] == 0 { 256 } else { entry[1] as u32 };
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if size < 8 || offset.checked_add(size).is_none_or(|end| end > bytes.len()) {
            continue;
        }
        let slice = &bytes[offset..offset + size];
        if slice.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
            let area = w * h;
            if best.is_none_or(|(best_area, _)| area > best_area) {
                best = Some((area, slice));
            }
        }
    }
    best.map(|(_, slice)| slice)
}

fn rasterize_svg_rgba(bytes: &[u8], max_px: u32) -> Option<RgbaImage> {
    use resvg::{
        tiny_skia::{Pixmap, Transform},
        usvg,
    };
    std::str::from_utf8(bytes).ok()?;
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let max_side = w.max(h);
    if !max_side.is_finite() || max_side <= 0.0 {
        return None;
    }
    let scale = max_px as f32 / max_side;
    let width = (w * scale).round().clamp(1.0, max_px as f32) as u32;
    let height = (h * scale).round().clamp(1.0, max_px as f32) as u32;
    let mut pixmap = Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    RgbaImage::from_raw(width, height, pixmap.take_demultiplied())
}

fn decode_raw_to_rgba(bytes: &[u8], hint_mime: Option<&str>) -> Option<RgbaImage> {
    if bytes.is_empty() || bytes.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let looks_svg = hint_mime == Some("image/svg+xml")
        || (!bytes.contains(&0)
            && std::str::from_utf8(&bytes[..bytes.len().min(512)]).is_ok_and(|head| {
                let s = head
                    .trim_start_matches('\u{feff}')
                    .trim_start()
                    .to_ascii_lowercase();
                s.starts_with("<svg")
                    || s.starts_with("<?xml")
                    || s.starts_with("<!doctype svg")
                    || s.starts_with("<!--")
            }));
    if looks_svg {
        return rasterize_svg_rgba(bytes, MAX_ICON_PX);
    }

    if let Some(png_frame) = extract_ico_png(bytes) {
        let mut reader = ImageReader::with_format(Cursor::new(png_frame), image::ImageFormat::Png);
        reader.limits(image_limits());
        return reader.decode().ok().map(|img| img.to_rgba8());
    }

    let mut reader = match hint_mime {
        Some("image/png") => ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png),
        Some("image/webp") => {
            ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::WebP)
        }
        Some("image/jpeg") => {
            ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg)
        }
        Some("image/gif") => ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Gif),
        _ => ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?,
    };
    reader.limits(image_limits());
    reader.decode().ok().map(|img| img.to_rgba8())
}

fn encode_bounded_png(rgba: &RgbaImage) -> Option<Vec<u8>> {
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    for edge in [MAX_ICON_PX, 48, 32] {
        let max_side = w.max(h);
        let resized = if max_side > edge {
            let nw = (w * edge / max_side).max(1);
            let nh = (h * edge / max_side).max(1);
            imageops::resize(rgba, nw, nh, imageops::FilterType::Lanczos3)
        } else {
            rgba.clone()
        };
        let mut out = Cursor::new(Vec::new());
        if resized.write_to(&mut out, image::ImageFormat::Png).is_ok()
            && out.get_ref().len() <= MAX_CACHED_IMAGE_BYTES
        {
            return Some(out.into_inner());
        }
    }
    None
}

fn parse_image_data_url(data_url: &str) -> Option<(&'static str, Vec<u8>)> {
    let (header, encoded) = data_url.split_once(',')?;
    let mime = match header {
        "data:image/png;base64" => "image/png",
        "data:image/webp;base64" => "image/webp",
        "data:image/svg+xml;base64" => "image/svg+xml",
        "data:image/x-icon;base64" | "data:image/vnd.microsoft.icon;base64" => "image/x-icon",
        _ => return None,
    };
    let bytes = decode_base64(encoded, MAX_SOURCE_BYTES)?;
    Some((mime, bytes))
}

/// Decodes a host-supplied or detected `data:image/*` URL into a static GPUI `Image`
/// on a background thread (supporting PNG, WebP, SVG via `resvg`, and PNG-in-ICO).
pub(crate) fn decode_project_icon_image(data_url: &str) -> Option<Arc<Image>> {
    let (mime, bytes) = parse_image_data_url(data_url)?;
    let rgba = decode_raw_to_rgba(&bytes, Some(mime))?;
    let png = encode_bounded_png(&rgba)?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

/// Validates, rasterizes, and downscales a user-picked local image file into a <= 64px,
/// <= 32 KiB PNG `data:` URL accepted by `projects.update`.
pub(crate) fn prepare_project_icon_file(path: &Path) -> Result<String, &'static str> {
    let meta = std::fs::metadata(path).map_err(|_| "invalid_request")?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SOURCE_BYTES as u64 {
        return Err("invalid_request");
    }
    let bytes = std::fs::read(path).map_err(|_| "invalid_request")?;
    let rgba = decode_raw_to_rgba(&bytes, None).ok_or("invalid_request")?;
    let png = encode_bounded_png(&rgba).ok_or("text_too_long")?;
    Ok(format!("data:image/png;base64,{}", encode_base64(&png)))
}

/// Scales and rasterizes a detected repository icon `data:` URL into a <= 64px,
/// <= 32 KiB PNG `data:` URL accepted by `projects.update`.
pub(crate) fn prepare_project_icon_data_url(data_url: &str) -> Result<String, &'static str> {
    let (mime, bytes) = parse_image_data_url(data_url).ok_or("invalid_request")?;
    let rgba = decode_raw_to_rgba(&bytes, Some(mime)).ok_or("invalid_request")?;
    let png = encode_bounded_png(&rgba).ok_or("text_too_long")?;
    Ok(format!("data:image/png;base64,{}", encode_base64(&png)))
}

/// Renders a project's custom icon (decoded image, emoji, or tinted built-in icon)
/// or falls back to the standard folder/repo mark.
pub(crate) fn render_project_icon_mark(
    spec: Option<&ProjectIcon>,
    cached_image: Option<&Arc<Image>>,
    is_git: bool,
    size: f32,
    default_color: Hsla,
    t: Theme,
) -> AnyElement {
    match spec {
        Some(ProjectIcon::Image { .. }) => {
            if let Some(image) = cached_image {
                return img(image.clone())
                    .size(px(size))
                    .rounded(px(3.))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element();
            }
        }
        Some(ProjectIcon::Emoji { value }) if !value.trim().is_empty() => {
            return div()
                .size(px(size))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px((size * 0.88).max(11.)))
                .line_height(px(size))
                .child(value.clone())
                .into_any_element();
        }
        Some(ProjectIcon::Icon { value, color }) => {
            let tint = icon_color_hsla(color.as_deref(), t).unwrap_or(default_color);
            return icon(hugeicon_for_project_icon(value), size, tint).into_any_element();
        }
        _ => {}
    }
    icon(
        if is_git {
            "GitBranchIcon"
        } else {
            "Folder01Icon"
        },
        size,
        default_color,
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY_PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    const TINY_SVG: &str = "data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIxNiIgaGVpZ2h0PSIxNiI+PHJlY3Qgd2lkdGg9IjE2IiBoZWlnaHQ9IjE2IiBmaWxsPSIjMzM2NmZmIi8+PC9zdmc+";

    #[test]
    fn decodes_and_prepares_png_and_svg_project_icons() {
        assert!(decode_project_icon_image(TINY_PNG).is_some());
        assert!(decode_project_icon_image(TINY_SVG).is_some());
        assert!(decode_project_icon_image("https://example.invalid/logo.png").is_none());

        let prepared_png = prepare_project_icon_data_url(TINY_PNG).unwrap();
        assert!(prepared_png.starts_with("data:image/png;base64,"));
        let prepared_svg = prepare_project_icon_data_url(TINY_SVG).unwrap();
        assert!(prepared_svg.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn project_icon_roundtrips_all_variants() {
        for raw in [
            serde_json::json!({ "kind": "icon", "value": "rocket", "color": "blue" }),
            serde_json::json!({ "kind": "emoji", "value": "🚀" }),
            serde_json::json!({ "kind": "image", "value": "abcd1234.png", "dataUrl": TINY_PNG }),
        ] {
            let parsed: ProjectIcon = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(serde_json::to_value(&parsed).unwrap(), raw);
        }
    }
}
