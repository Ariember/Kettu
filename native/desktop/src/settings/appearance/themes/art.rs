//! Rasterize validated package images away from the render thread. Each
//! package owns its textures, so selecting the built-in theme drops them all.
mod reuse;
use super::*;
use gpui::RenderImage;
use image::{AnimationDecoder, Frame, ImageDecoder, RgbaImage, imageops};
use std::io::Cursor;
use std::time::Instant;
use wire::Picture;

pub(super) const MAX_DECODED: usize = 160 * 1024 * 1024;
const MAX_SINGLE: u64 = 64 * 1024 * 1024;
const BACKDROP: u32 = 2048;
const ICON: u32 = 128;

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(MAX_SINGLE);
    limits
}

fn svg(bytes: &[u8], limit: u32, tile: bool) -> Option<RgbaImage> {
    use resvg::{
        tiny_skia::{Pixmap, Transform},
        usvg,
    };
    // ThemeStore already rejects remote/embedded images. Deny image hrefs
    // at the renderer too, including local paths and nested data URLs.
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
    let mut scale = limit as f32 / w.max(h);
    if tile {
        scale = scale.min(1.)
    }
    if !scale.is_finite() || scale <= 0. {
        return None;
    }
    let width = (w * scale).round().clamp(1., limit as f32) as u32;
    let height = (h * scale).round().clamp(1., limit as f32) as u32;
    let mut bitmap = Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut bitmap.as_mut(),
    );
    RgbaImage::from_raw(width, height, bitmap.take_demultiplied())
}

fn scale_to(image: RgbaImage, limit: u32) -> RgbaImage {
    let (w, h) = image.dimensions();
    let largest = w.max(h);
    if largest <= limit {
        return image;
    }
    let target = |side: u32| (side * limit / largest).max(1);
    imageops::thumbnail(&image, target(w), target(h))
}

fn decode(bytes: &[u8], mime: &str, limit: u32, tile: bool) -> Option<RgbaImage> {
    let format = match mime {
        "image/svg+xml" => return svg(bytes, limit, tile),
        "image/png" => image::ImageFormat::Png,
        "image/jpeg" => image::ImageFormat::Jpeg,
        "image/gif" => image::ImageFormat::Gif,
        "image/webp" => image::ImageFormat::WebP,
        _ => return None,
    };
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits());
    let decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) * 4 > MAX_SINGLE {
        return None;
    }
    let image = image::DynamicImage::from_decoder(decoder)
        .ok()?
        .into_rgba8();
    Some(scale_to(image, limit))
}

fn bgra(mut image: RgbaImage) -> RgbaImage {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    image
}

fn square(image: &RgbaImage, size: u32) -> RgbaImage {
    let (w, h) = image.dimensions();
    let larger = w.max(h);
    let target = |side: u32| (side * size / larger).max(1);
    let (width, height) = (target(w), target(h));
    let scaled = imageops::resize(image, width, height, imageops::FilterType::Lanczos3);
    if width == height {
        return scaled;
    }
    let mut out = RgbaImage::new(size, size);
    imageops::replace(
        &mut out,
        &scaled,
        i64::from((size - width) / 2),
        i64::from((size - height) / 2),
    );
    out
}

// Expand small repeated patterns into larger, whole tiles. For an 8×8
// pattern this avoids issuing tens of thousands of paint calls per frame.
fn repeat(image: RgbaImage) -> RgbaImage {
    let (w, h) = image.dimensions();
    let width = w * 256u32.div_ceil(w);
    let height = h * 256u32.div_ceil(h);
    if width == w && height == h {
        return image;
    }
    let mut out = RgbaImage::new(width, height);
    for y in (0..height).step_by(h as usize) {
        for x in (0..width).step_by(w as usize) {
            imageops::replace(&mut out, &image, x as i64, y as i64);
        }
    }
    out
}

#[derive(Clone)]
pub(super) struct Layer {
    pub image: Arc<RenderImage>,
    pub blurred: Option<Arc<RenderImage>>,
    pub spec: Picture,
    pub natural: (u32, u32),
    pub start: Instant,
    source: reuse::Source,
    frozen: bool,
    size: usize,
}

#[derive(Default)]
pub(super) struct Artwork {
    pub icons: BTreeMap<u32, Arc<RenderImage>>,
    pub layers: [BTreeMap<String, Layer>; 2],
    pub covers: [Option<Arc<RenderImage>>; 2],
    pub apps: [Option<Arc<RgbaImage>>; 2],
    pub trays: [Option<Arc<RgbaImage>>; 2],
    pub bytes: usize,
}

fn animation<'a>(bytes: &'a [u8], mime: &str) -> Option<image::Frames<'a>> {
    let cursor = Cursor::new(bytes);
    match mime {
        "image/webp" => {
            let mut decoder = image::codecs::webp::WebPDecoder::new(cursor).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            decoder.set_limits(limits()).ok()?;
            Some(decoder.into_frames())
        }
        "image/gif" => {
            let mut decoder = image::codecs::gif::GifDecoder::new(cursor).ok()?;
            decoder.set_limits(limits()).ok()?;
            Some(decoder.into_frames())
        }
        _ => None,
    }
}

fn blur(mut premultiplied: RgbaImage, amount: f32) -> RgbaImage {
    for pixel in premultiplied.pixels_mut() {
        let a = u16::from(pixel[3]);
        if a < 255 {
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * a + 127) / 255) as u8;
            }
        }
    }
    let mut result = imageops::fast_blur(&premultiplied, amount.clamp(0.1, 64.));
    for pixel in result.pixels_mut() {
        let a = u16::from(pixel[3]);
        if a > 0 && a < 255 {
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    result
}

fn layer(
    bytes: &[u8],
    mime: &str,
    source: reuse::Source,
    spec: Picture,
    budget: &mut usize,
) -> Option<Layer> {
    let tile = spec.fit == "tile";
    let mut frozen = false;
    let mut frames = Vec::new();
    let mut blurred = Vec::new();
    let mut natural = (0, 0);
    let mut used = 0;
    let mut push = |image: RgbaImage, delay: image::Delay| -> bool {
        if frames.is_empty() {
            natural = image.dimensions()
        }
        let image = bgra(if tile { repeat(image) } else { image });
        let size = image.as_raw().len();
        let cost = if spec.blur > 0. { 2 * size } else { size };
        if frames.len() >= 180
            || used + cost > *budget
            || (frames.len() > 1 && used + cost > MAX_SINGLE as usize)
        {
            return false;
        }
        used += cost;
        if spec.blur > 0. {
            blurred.push(Frame::from_parts(
                blur(image.clone(), spec.blur),
                0,
                0,
                delay,
            ));
        }
        frames.push(Frame::from_parts(image, 0, 0, delay));
        true
    };
    if let Some(animation) = animation(bytes, mime) {
        for frame in animation {
            let frame = frame.ok()?;
            let delay = frame.delay();
            if !push(scale_to(frame.into_buffer(), BACKDROP), delay) {
                frozen = true;
                break;
            }
        }
    } else {
        push(
            decode(bytes, mime, BACKDROP, tile)?,
            image::Delay::from_numer_denom_ms(100, 1),
        );
    }
    if frames.is_empty() {
        return None;
    }
    if frozen {
        frames.truncate(1);
        blurred.truncate(1);
        used = frames[0].buffer().as_raw().len() * (1 + blurred.len());
    }
    *budget -= used;
    Some(Layer {
        image: Arc::new(RenderImage::new(frames)),
        size: used / if blurred.is_empty() { 1 } else { 2 },
        blurred: (!blurred.is_empty()).then(|| Arc::new(RenderImage::new(blurred))),
        spec,
        natural,
        start: Instant::now(),
        source,
        frozen,
    })
}

impl Package {
    pub(super) fn decode_artwork(&mut self, previous: &[Layer]) {
        let mut budget = MAX_DECODED;
        let mut art = Artwork::default();
        let mut failed = false;
        let mut frozen = false;
        for index in 0..=1 {
            let variant = self.variant(index == 1);
            let source = |id: u32, limit: u32| {
                decode(self.bytes.get(&id)?, self.mime.get(&id)?, limit, false)
            };
            if let Some(id) = variant.app {
                art.apps[index] = source(id, ICON).map(|image| Arc::new(square(&image, ICON)));
                failed |= art.apps[index].is_none();
            }
            if let Some(id) = variant.tray {
                art.trays[index] = source(id, ICON).map(|image| Arc::new(square(&image, 32)));
                failed |= art.trays[index].is_none();
            }
            if let Some(id) = variant.cover {
                if let Some(cover) = source(id, BACKDROP)
                    && cover.as_raw().len() <= budget
                {
                    budget -= cover.as_raw().len();
                    art.covers[index] = Some(Arc::new(RenderImage::new([Frame::new(bgra(cover))])));
                } else {
                    failed = true;
                }
            }
            for id in variant
                .ui
                .values()
                .chain(variant.files.values())
                .chain(variant.folders.values())
            {
                if art.icons.contains_key(id) {
                    continue;
                }
                if let Some(icon) = source(*id, 64)
                    && icon.as_raw().len() <= budget
                {
                    budget -= icon.as_raw().len();
                    art.icons
                        .insert(*id, Arc::new(RenderImage::new([Frame::new(bgra(icon))])));
                } else {
                    failed = true
                }
            }
            for (region, spec) in &variant.backgrounds {
                if let Some(bytes) = self.bytes.get(&spec.id)
                    && let Some(mime) = self.mime.get(&spec.id)
                    && let Some(layer) = art.backdrop(previous, bytes, mime, spec, &mut budget)
                {
                    frozen |= layer.frozen;
                    art.layers[index].insert(region.clone(), layer);
                } else {
                    failed = true
                }
            }
        }
        art.bytes = MAX_DECODED - budget;
        self.art = art;
        if failed {
            self.manifest.unsupported.push("image".into())
        }
        if frozen {
            self.manifest.unsupported.push("animation".into())
        }
    }
}
