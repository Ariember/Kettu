//! Session-scoped transcript media. Only the bound host resolves files and blobs.
mod drawn;
#[cfg(test)]
mod tests;
mod view;

use std::{cell::Cell, collections::HashMap, io::Cursor, sync::Arc};

use gpui::{Context, ImageFormat, RenderImage};
use serde::{Deserialize, Serialize};

use crate::{Workbench, base64::decode_base64, composer::ImagePreview, host::Request, ui::Theme};

// Keep two worst-case base64 replies inside the live pipe's 32 MiB budget.
const MAX_PENDING: usize = 2;
const MAX_BYTES: usize = 10 * 1024 * 1024;
const MAX_EDGE: u32 = 8192;
const MAX_PIXELS: u64 = 32_000_000;
const CACHE_LIMIT: usize = 96;
const MAX_ORIGINALS: usize = 3;

#[derive(Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum Source {
    File { path: String },
    Blob { hash: String },
    Entry { entry: String, index: usize },
    Thumb,
}

#[derive(Clone, PartialEq, Eq, Hash, Deserialize)]
pub(crate) struct Picture {
    source: Source,
    name: Option<String>,
    thumb: Option<gpui::SharedString>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture").finish_non_exhaustive()
    }
}

impl Picture {
    pub(crate) fn file(path: String) -> Self {
        Self {
            source: Source::File { path },
            name: None,
            thumb: None,
        }
    }

    pub(crate) fn name(&self, t: Theme) -> String {
        self.name
            .as_deref()
            .or_else(|| match &self.source {
                Source::File { path } => path.rsplit(['/', '\\']).next(),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .unwrap_or(t.tr("Image", "图片"))
            .to_owned()
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum MediaResult {
    Ready {
        #[serde(rename = "mimeType")]
        mime: String,
        size: usize,
        width: Option<u32>,
        height: Option<u32>,
        base64: String,
    },
    NotFound,
    Forbidden,
    NotMedia,
    TooLarge,
    Failed,
}

pub(crate) enum Preview {
    Loading,
    Failed(&'static str),
    Ready(ImagePreview),
}

pub(in crate::thread) enum ThumbState {
    Ready {
        thumb: Arc<RenderImage>,
        dimensions: (u32, u32),
    },
    Missing(&'static str),
    Failed(&'static str),
    Loading {
        can_enqueue: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    Missing,
    Forbidden,
    Invalid,
    TooLarge,
    Failed,
}

impl Problem {
    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Missing => t.tr("Image not found", "找不到图片"),
            Self::Forbidden => t.tr("Image access denied", "无权读取图片"),
            Self::Invalid => t.tr("Unsupported or damaged image", "图片格式不支持或已损坏"),
            Self::TooLarge => t.tr("Image too large", "图片过大"),
            Self::Failed => t.tr("Could not load image", "图片加载失败"),
        }
    }
}

struct Loaded {
    thumb: Arc<RenderImage>,
    dimensions: (u32, u32),
    original: Option<ImagePreview>,
}

fn decode(result: MediaResult) -> Result<Loaded, Problem> {
    let (mime, bytes, width, height) = match result {
        MediaResult::NotFound => return Err(Problem::Missing),
        MediaResult::Forbidden => return Err(Problem::Forbidden),
        MediaResult::NotMedia => return Err(Problem::Invalid),
        MediaResult::TooLarge => return Err(Problem::TooLarge),
        MediaResult::Failed => return Err(Problem::Failed),
        MediaResult::Ready {
            mime,
            size,
            width,
            height,
            base64,
        } => {
            if size > MAX_BYTES {
                return Err(Problem::TooLarge);
            }
            let bytes = decode_base64(&base64, size)
                .filter(|b| b.len() == size)
                .ok_or(Problem::Invalid)?;
            (mime, bytes, width, height)
        }
    };
    decode_raster(&mime, bytes, width, height)
}

fn decode_raster(
    mime: &str,
    bytes: Vec<u8>,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<Loaded, Problem> {
    use image::ImageFormat as Format;
    let (format, gpui_format) = match mime {
        "image/png" => (Format::Png, ImageFormat::Png),
        "image/jpeg" => (Format::Jpeg, ImageFormat::Jpeg),
        "image/webp" => (Format::WebP, ImageFormat::Webp),
        "image/gif" => (Format::Gif, ImageFormat::Gif),
        "image/bmp" => (Format::Bmp, ImageFormat::Bmp),
        "image/x-icon" => (Format::Ico, ImageFormat::Ico),
        _ => return Err(Problem::Invalid),
    };
    if image::guess_format(&bytes).ok() != Some(format) {
        return Err(Problem::Invalid);
    }
    let reader = || image::ImageReader::with_format(Cursor::new(&bytes), format);
    let (w, h) = reader().into_dimensions().map_err(|_| Problem::Invalid)?;
    if w > MAX_EDGE || h > MAX_EDGE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(Problem::TooLarge);
    }
    if w == 0 || h == 0 || width.is_some_and(|v| v != w) || height.is_some_and(|v| v != h) {
        return Err(Problem::Invalid);
    }
    let mut decoder = reader();
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(4 * MAX_PIXELS);
    decoder.limits(limits);
    let image = decoder.decode().map_err(|_| Problem::Invalid)?;
    let mut pixels = if w > 960 || h > 720 {
        image.thumbnail(960, 720)
    } else {
        image
    }
    .into_rgba8();
    // GPUI renders straight BGRA. Never decode full-size animations for a row.
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(Loaded {
        thumb: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        dimensions: (w, h),
        original: Some(ImagePreview::from_raster(
            bytes.into(),
            gpui_format,
            Some((w, h)),
        )),
    })
}

fn decode_thumb(picture: &Picture) -> Result<Loaded, Problem> {
    let (mime, data) = picture
        .thumb
        .as_deref()
        .filter(|s| s.len() <= 32768)
        .and_then(|s| s.strip_prefix("data:"))
        .and_then(|s| s.split_once(";base64,"))
        .ok_or(Problem::Invalid)?;
    let bytes = decode_base64(data, 24576).ok_or(Problem::Invalid)?;
    let mut loaded = decode_raster(mime, bytes, None, None)?;
    if picture.source != Source::Thumb {
        loaded.original = None;
    }
    Ok(loaded)
}

struct Cached {
    used: Cell<u64>,
    result: Result<Loaded, Problem>,
}

#[derive(Default)]
pub(super) struct ThreadImages {
    epoch: u32,
    pub(super) revision: u32,
    clock: Cell<u64>,
    entries: HashMap<Picture, Cached>,
    pending: HashMap<u32, Picture>,
    drawn: drawn::Galleries,
}

impl ThreadImages {
    pub(super) fn changed(&mut self, from: usize, prepended: usize) {
        self.drawn.changed(from, prepended);
    }

    fn tick(&self) -> u64 {
        let next = self.clock.get().wrapping_add(1);
        self.clock.set(next);
        next
    }

    fn get(&self, picture: &Picture) -> Option<Result<&Loaded, Problem>> {
        let item = self.entries.get(picture)?;
        item.used.set(self.tick());
        Some(item.result.as_ref().map_err(|e| *e))
    }

    pub(in crate::thread) fn thumb_state(&self, picture: &Picture, t: Theme) -> ThumbState {
        match self.get(picture) {
            Some(Ok(loaded)) => ThumbState::Ready {
                thumb: loaded.thumb.clone(),
                dimensions: loaded.dimensions,
            },
            Some(Err(Problem::Missing)) => ThumbState::Missing(Problem::Missing.label(t)),
            Some(Err(error)) => ThumbState::Failed(error.label(t)),
            None => ThumbState::Loading {
                can_enqueue: self.pending.len() < MAX_PENDING
                    && !self.pending.values().any(|pending| pending == picture),
            },
        }
    }

    fn insert(&mut self, picture: Picture, result: Result<Loaded, Problem>, cx: &mut gpui::App) {
        let used = Cell::new(self.tick());
        if let Some(old) = self.entries.insert(picture, Cached { used, result }) {
            old.release(cx);
        }
        if self.entries.len() > CACHE_LIMIT
            && let Some(key) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.used.get())
                .map(|(k, _)| k.clone())
            && let Some(old) = self.entries.remove(&key)
        {
            old.release(cx);
        }
        // A full-size copy is useful for the viewer. Scrolling only needs the
        // bounded thumbnails, so older originals can be fetched again on click.
        let mut originals: Vec<_> = self
            .entries
            .values_mut()
            .filter_map(|v| {
                let item = v.result.as_mut().ok()?;
                item.original.as_ref()?;
                Some((v.used.get(), item))
            })
            .collect();
        originals.sort_unstable_by_key(|(used, _)| std::cmp::Reverse(*used));
        for (_, item) in originals.into_iter().skip(MAX_ORIGINALS) {
            item.original = None;
        }
        self.revision = self.revision.wrapping_add(1);
    }
}

impl Cached {
    fn release(self, cx: &mut gpui::App) {
        if let Ok(item) = self.result {
            cx.drop_image(item.thumb, None);
        }
    }
}

impl Workbench {
    #[cfg(feature = "visual-tests")]
    pub(crate) fn seed_preview_image(
        &mut self,
        id: usize,
        path: &str,
        bytes: &'static [u8],
        cx: &mut Context<Self>,
    ) {
        assert!(self.host.is_none() && self.live.is_none());
        let mime = match image::guess_format(bytes).ok() {
            Some(image::ImageFormat::Jpeg) => "image/jpeg",
            Some(image::ImageFormat::WebP) => "image/webp",
            Some(image::ImageFormat::Gif) => "image/gif",
            Some(image::ImageFormat::Bmp) => "image/bmp",
            Some(image::ImageFormat::Ico) => "image/x-icon",
            _ => "image/png",
        };
        self.thread.image_token = self.thread.image_token.wrapping_add(1).max(1);
        let token = self.thread.image_token;
        self.thread
            .images
            .entry(id)
            .or_default()
            .pending
            .insert(token, Picture::file(path.to_owned()));
        self.decode_thread_image(
            id,
            token,
            move || decode_raster(mime, bytes.to_vec(), None, None),
            cx,
        );
    }

    pub(super) fn prepare_thread_images(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.live.is_none() {
            return;
        }
        self.thread.images.retain(|&row, cache| {
            let current =
                self.sessions.get(row).and_then(|s| s.live.media_epoch()) == Some(cache.epoch);
            if !current {
                for (_, old) in cache.entries.drain() {
                    old.release(cx);
                }
            }
            current
        });
        if let Some(epoch) = self.sessions.get(id).and_then(|s| s.live.media_epoch()) {
            self.thread.images.entry(id).or_default().epoch = epoch;
        }
    }

    pub(in crate::thread) fn request_thread_image(
        &mut self,
        id: usize,
        picture: Picture,
        full: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(cache) = self.thread.images.get(&id) else {
            return;
        };
        if self
            .thread
            .images
            .values()
            .map(|c| c.pending.len())
            .sum::<usize>()
            >= MAX_PENDING
            || cache.pending.values().any(|p| *p == picture)
            || cache
                .get(&picture)
                .is_some_and(|v| !full || v.is_err() || v.is_ok_and(|v| v.original.is_some()))
        {
            return;
        }
        let thumb = picture.source == Source::Thumb || (!full && picture.thumb.is_some());
        if !thumb
            && (self.live.is_none()
                || self.sessions.get(id).and_then(|s| s.live.media_epoch()) != Some(cache.epoch))
        {
            return;
        }
        self.thread.image_token = self.thread.image_token.wrapping_add(1).max(1);
        let token = self.thread.image_token;
        self.thread
            .images
            .get_mut(&id)
            .unwrap()
            .pending
            .insert(token, picture.clone());
        if thumb {
            self.decode_thread_image(id, token, move || decode_thumb(&picture), cx);
        } else if !self.send_host_for(
            id,
            Request::ThreadMedia {
                token,
                source: picture.source,
            },
            cx,
        ) {
            self.finish_thread_image(id, token, Err(Problem::Failed), cx);
        }
    }

    pub(crate) fn receive_thread_image(
        &mut self,
        id: usize,
        token: u32,
        result: MediaResult,
        cx: &mut Context<Self>,
    ) {
        if self
            .thread
            .images
            .get(&id)
            .is_some_and(|c| c.pending.contains_key(&token))
        {
            self.decode_thread_image(id, token, move || decode(result), cx);
        }
    }

    fn decode_thread_image(
        &mut self,
        id: usize,
        token: u32,
        decode: impl FnOnce() -> Result<Loaded, Problem> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { decode() })
                .await;
            let _ = this.update(cx, |app, cx| app.finish_thread_image(id, token, result, cx));
        })
        .detach();
    }

    fn finish_thread_image(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Loaded, Problem>,
        cx: &mut Context<Self>,
    ) {
        let Some(cache) = self.thread.images.get_mut(&id) else {
            return;
        };
        let Some(picture) = cache.pending.remove(&token) else {
            return;
        };
        if self.live.is_some()
            && self.sessions.get(id).and_then(|s| s.live.media_epoch()) != Some(cache.epoch)
        {
            return;
        }
        cache.insert(picture, result, cx);
        cx.notify();
    }

    pub(crate) fn thread_image_preview(
        &mut self,
        id: usize,
        picture: &Picture,
        cx: &mut Context<Self>,
    ) -> Preview {
        let Some(cache) = self.thread.images.get(&id) else {
            return Preview::Failed(Problem::Missing.label(self.theme));
        };
        cache.preview(id, picture, self.theme, cx)
    }
}

impl ThreadImages {
    pub(in crate::thread) fn preview(
        &self,
        id: usize,
        picture: &Picture,
        t: Theme,
        cx: &mut Context<Workbench>,
    ) -> Preview {
        match self.get(picture) {
            Some(Ok(loaded)) if let Some(preview) = &loaded.original => {
                Preview::Ready(preview.clone())
            }
            Some(Err(error)) => Preview::Failed(error.label(t)),
            _ => {
                let view = cx.weak_entity();
                let epoch = self.epoch;
                let picture = picture.clone();
                cx.defer(move |cx| {
                    let _ = view.update(cx, |app, cx| {
                        if app
                            .thread
                            .images
                            .get(&id)
                            .is_some_and(|images| images.epoch == epoch)
                        {
                            app.request_thread_image(id, picture, true, cx)
                        }
                    });
                });
                Preview::Loading
            }
        }
    }
}

impl Workbench {
    pub(crate) fn retry_thread_image(
        &mut self,
        id: usize,
        picture: &Picture,
        cx: &mut Context<Self>,
    ) {
        if let Some(cache) = self.thread.images.get_mut(&id)
            && let Some(old) = cache.entries.remove(picture)
        {
            old.release(cx);
        }
        cx.notify();
    }
}
