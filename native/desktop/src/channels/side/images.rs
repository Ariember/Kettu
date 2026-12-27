//! Side chat sends images as image blocks and local files as links in the question.
use std::{
    collections::HashMap,
    io::Cursor,
    path::{Path, PathBuf},
};

use gpui::{
    ClipboardEntry, ClipboardItem, Context, Div, FontWeight, Image as GpuiImage,
    ImageFormat as GpuiImageFormat, MouseButton, ObjectFit, PathPromptOptions, Role, SharedString,
    Window, div, img, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use crate::{
    Workbench,
    base64::encode_base64,
    composer::{
        attachments::{
            ImagePreview, attachment_file_icon,
            host_sync::{
                IMAGE_SIDE, build_image_thumb_data_url, decode_thumb_data_url_preview,
                is_animated_gif, scale_dynamic_image_for_attachment, scale_image_for_attachment,
            },
            local_file_link,
        },
        format_bytes,
    },
    sidechat::{
        MAX_SIDE_ASK_WIRE_BYTES, MAX_SIDE_IMAGE_BYTES, SIDE_IMAGE_LIMIT, SideImage, SideImageInput,
    },
    ui::{Theme, col, icon, row, test_target},
};

const MAX_READ_FILE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_THUMB_CACHE_ENTRIES: usize = 64;
const TARGET_INLINE_BYTES: usize = 1_500_000;

#[derive(Clone)]
enum DraftContent {
    Adding,
    Image(SideImageInput),
    FileLink(String),
    Failed(&'static str),
}

#[derive(Clone)]
pub(in crate::channels) struct SideDraftAttachment {
    key: u64,
    name: String,
    content: DraftContent,
    size: Option<u64>,
    preview: Option<ImagePreview>,
}

enum PreparedAttachment {
    Image(PreparedSideImage),
    FileLink { uri: String, size: u64 },
}

#[derive(Default)]
pub(in crate::channels) struct SideAttachmentStore {
    pub drafts: Vec<SideDraftAttachment>,
    next_key: u64,
    pub submitted_keys: Vec<u64>,
    thumb_cache: HashMap<String, Option<ImagePreview>>,
}

impl SideAttachmentStore {
    fn alloc_key(&mut self) -> u64 {
        self.next_key = self.next_key.wrapping_add(1).max(1);
        self.next_key
    }

    pub(in crate::channels) fn has_attachments(&self) -> bool {
        !self.drafts.is_empty()
    }

    pub(in crate::channels) fn is_adding(&self) -> bool {
        self.drafts
            .iter()
            .any(|item| matches!(item.content, DraftContent::Adding))
    }

    pub(in crate::channels) fn has_failed(&self) -> bool {
        self.drafts
            .iter()
            .any(|item| matches!(item.content, DraftContent::Failed(_)))
    }

    pub(in crate::channels) fn at_limit(&self) -> bool {
        self.drafts.len() >= SIDE_IMAGE_LIMIT
    }

    pub(in crate::channels) fn remaining_slots(&self) -> usize {
        SIDE_IMAGE_LIMIT.saturating_sub(self.drafts.len())
    }

    fn wire_bytes(&self) -> usize {
        self.drafts
            .iter()
            .map(|item| match &item.content {
                DraftContent::Image(image) => image.wire_bytes(),
                DraftContent::FileLink(uri) => uri.len() + 1,
                _ => 0,
            })
            .sum()
    }

    pub(in crate::channels) fn exceeds_wire_limit(
        &self,
        question_bytes: usize,
        quote: Option<&str>,
    ) -> bool {
        question_bytes + quote.map_or(0, str::len) + self.wire_bytes() > MAX_SIDE_ASK_WIRE_BYTES
    }

    pub(super) fn question_with_links(&self, mut question: String) -> String {
        for item in &self.drafts {
            if let DraftContent::FileLink(uri) = &item.content {
                if !question.is_empty() {
                    question.push('\n');
                }
                question.push_str(uri);
            }
        }
        question
    }

    pub(super) fn capture_inputs(&self, local: bool) -> Option<(Vec<SideImageInput>, Vec<u64>)> {
        let mut inputs = Vec::new();
        let mut keys = Vec::new();
        for item in &self.drafts {
            match &item.content {
                DraftContent::Image(image) => inputs.push(image.clone()),
                DraftContent::FileLink(_) if local => {}
                _ => return None,
            }
            keys.push(item.key);
        }
        Some((inputs, keys))
    }

    /// Keep attachments added while the request was in flight.
    pub(in crate::channels) fn clear_submitted(&mut self) -> bool {
        let keys = std::mem::take(&mut self.submitted_keys);
        if keys.is_empty() {
            return false;
        }
        let before = self.drafts.len();
        self.drafts.retain(|img| !keys.contains(&img.key));
        self.drafts.len() != before
    }

    pub(in crate::channels) fn remove(&mut self, key: u64) -> bool {
        let before = self.drafts.len();
        self.drafts.retain(|img| img.key != key);
        self.submitted_keys.retain(|&k| k != key);
        self.drafts.len() != before
    }

    pub(in crate::channels) fn clear_drafts(&mut self) {
        self.drafts.clear();
        self.submitted_keys.clear();
    }

    /// Stages a placeholder card immediately on the UI thread; returns its key.
    fn push_adding(&mut self, name: String) -> u64 {
        let key = self.alloc_key();
        self.drafts.push(SideDraftAttachment {
            key,
            name,
            content: DraftContent::Adding,
            size: None,
            preview: None,
        });
        key
    }

    fn finish_adding(
        &mut self,
        key: u64,
        result: Result<PreparedAttachment, &'static str>,
    ) -> bool {
        let Some(slot) = self.drafts.iter_mut().find(|img| img.key == key) else {
            return false;
        };
        match result {
            Ok(PreparedAttachment::Image(prepared)) => {
                slot.name = prepared.name;
                slot.content = DraftContent::Image(SideImageInput {
                    mime_type: prepared.mime_type.to_owned(),
                    name: Some(slot.name.clone()),
                    thumb: prepared.thumb,
                    data: Some(prepared.data),
                    blob: None,
                });
                slot.size = Some(prepared.size);
                slot.preview = prepared.preview;
            }
            Ok(PreparedAttachment::FileLink { uri, size }) => {
                slot.content = DraftContent::FileLink(uri);
                slot.size = Some(size);
            }
            Err(code) => slot.content = DraftContent::Failed(code),
        }
        true
    }

    /// Restores stored blob images from an edited queued side question into the draft tray,
    /// respecting `SIDE_IMAGE_LIMIT`. Returns `(restored_count, dropped_count)`.
    pub(in crate::channels) fn restore_from_queued(
        &mut self,
        images: &[SideImage],
    ) -> (usize, usize) {
        let mut restored = 0;
        let mut dropped = 0;
        for img in images {
            if self.at_limit() {
                dropped += 1;
                continue;
            }
            let preview = self.cached_preview(img);
            let key = self.alloc_key();
            self.drafts.push(SideDraftAttachment {
                key,
                name: img.name.clone(),
                content: DraftContent::Image(SideImageInput::from_stored(img)),
                size: Some(img.size),
                preview,
            });
            restored += 1;
        }
        (restored, dropped)
    }

    pub(in crate::channels) fn cached_preview(&mut self, img: &SideImage) -> Option<ImagePreview> {
        let thumb = img.thumb.as_deref()?;
        let cache_key = format!("{}:{}", img.blob, thumb.len());
        if let Some(hit) = self.thumb_cache.get(&cache_key) {
            return hit.clone();
        }
        if self.thumb_cache.len() >= MAX_THUMB_CACHE_ENTRIES {
            self.thumb_cache.clear();
        }
        let decoded = decode_thumb_data_url_preview(thumb);
        self.thumb_cache.insert(cache_key, decoded.clone());
        decoded
    }
}

struct PreparedSideImage {
    name: String,
    mime_type: &'static str,
    size: u64,
    thumb: Option<String>,
    data: String,
    preview: Option<ImagePreview>,
}

fn is_supported_image_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
    )
}

fn mime_for_image_format(format: image::ImageFormat) -> Option<&'static str> {
    match format {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::Gif => Some("image/gif"),
        image::ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

fn prepare_raw_image_bytes(
    name: String,
    bytes: Vec<u8>,
) -> Result<PreparedSideImage, &'static str> {
    if bytes.is_empty() {
        return Err("cannot_read");
    }
    let guessed = image::guess_format(&bytes).map_err(|_| "not_image")?;
    let direct_mime = mime_for_image_format(guessed);

    // Keep animated GIFs intact when already within size limits.
    if guessed == image::ImageFormat::Gif && is_animated_gif(&bytes) {
        if bytes.len() > MAX_SIDE_IMAGE_BYTES {
            return Err("too_large");
        }
        let thumb = build_image_thumb_data_url(&bytes);
        let size = bytes.len() as u64;
        let data = encode_base64(&bytes);
        let preview = ImagePreview::from_bytes(bytes.into());
        return Ok(PreparedSideImage {
            name,
            mime_type: "image/gif",
            size,
            thumb,
            data,
            preview,
        });
    }

    let dims = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok());
    let oversized_dims = dims.is_some_and(|(w, h)| w > IMAGE_SIDE || h > IMAGE_SIDE);
    let needs_reencode =
        direct_mime.is_none() || oversized_dims || bytes.len() > TARGET_INLINE_BYTES;

    if !needs_reencode && let Some(mime_type) = direct_mime {
        let thumb = build_image_thumb_data_url(&bytes);
        let size = bytes.len() as u64;
        let data = encode_base64(&bytes);
        let preview = ImagePreview::from_bytes(bytes.into());
        return Ok(PreparedSideImage {
            name,
            mime_type,
            size,
            thumb,
            data,
            preview,
        });
    }

    let scaled = scale_image_for_attachment(&bytes, TARGET_INLINE_BYTES.min(MAX_SIDE_IMAGE_BYTES))
        .or_else(|| scale_image_for_attachment(&bytes, MAX_SIDE_IMAGE_BYTES))
        .ok_or("too_large")?;
    let size = scaled.bytes.len() as u64;
    let data = encode_base64(&scaled.bytes);
    let preview = ImagePreview::from_bytes(scaled.bytes.into());
    Ok(PreparedSideImage {
        name,
        mime_type: scaled.mime_type,
        size,
        thumb: scaled.thumb_data_url,
        data,
        preview,
    })
}

fn prepare_file(path: &Path) -> Result<PreparedAttachment, &'static str> {
    if !is_supported_image_extension(path) {
        let (uri, size) = local_file_link(path).ok_or("invalid_path")?;
        return Ok(PreparedAttachment::FileLink { uri, size });
    }
    let meta = std::fs::metadata(path).map_err(|_| "cannot_read")?;
    if !meta.is_file() {
        return Err("not_image");
    }
    if meta.len() > MAX_READ_FILE_BYTES {
        return Err("too_large");
    }
    let bytes = std::fs::read(path).map_err(|_| "cannot_read")?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Image")
        .to_owned();
    prepare_raw_image_bytes(name, bytes).map(PreparedAttachment::Image)
}

fn prepare_clipboard_image(
    image: GpuiImage,
    index: usize,
) -> Result<PreparedSideImage, &'static str> {
    let ext = match image.format {
        GpuiImageFormat::Png => "png",
        GpuiImageFormat::Jpeg => "jpg",
        GpuiImageFormat::Gif => "gif",
        GpuiImageFormat::Webp => "webp",
        _ => "png",
    };
    let name = format!("Image {index}.{ext}");
    match image.format {
        GpuiImageFormat::Png
        | GpuiImageFormat::Jpeg
        | GpuiImageFormat::Gif
        | GpuiImageFormat::Webp => prepare_raw_image_bytes(name, image.bytes),
        #[cfg(windows)]
        GpuiImageFormat::Bmp => {
            let mut reader =
                image::ImageReader::with_format(Cursor::new(image.bytes), image::ImageFormat::Bmp);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            let decoded = reader.decode().map_err(|_| "not_image")?;
            let scaled = scale_dynamic_image_for_attachment(
                decoded,
                TARGET_INLINE_BYTES.min(MAX_SIDE_IMAGE_BYTES),
            )
            .ok_or("too_large")?;
            let size = scaled.bytes.len() as u64;
            let data = encode_base64(&scaled.bytes);
            let preview = ImagePreview::from_bytes(scaled.bytes.into());
            Ok(PreparedSideImage {
                name: format!("Image {index}.{}", scaled.extension),
                mime_type: scaled.mime_type,
                size,
                thumb: scaled.thumb_data_url,
                data,
                preview,
            })
        }
        _ => Err("not_image"),
    }
}

pub(in crate::channels) fn attachment_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "not_image" => t.tr("Invalid image file.", "图片文件无效。"),
        "invalid_path" => t.tr(
            "Choose a readable local file. Links and sensitive paths are blocked.",
            "请选择可读取的本机文件，不能添加链接或敏感路径。",
        ),
        "too_large" => t.tr(
            "Image is too large to send in side chat.",
            "图片过大，无法在侧聊中发送。",
        ),
        _ => t.tr("Couldn’t read image.", "无法读取该图片。"),
    }
}

pub(super) fn local_files_only(t: Theme) -> &'static str {
    t.tr(
        "Local file links are only available in a live session on this computer.",
        "仅连接本机服务的会话可以添加本地文件链接。",
    )
}

fn attachment_limit(t: Theme) -> String {
    if t.zh {
        format!("侧聊每次最多添加 {SIDE_IMAGE_LIMIT} 个附件。")
    } else {
        format!("Side chat accepts up to {SIDE_IMAGE_LIMIT} attachments.")
    }
}

pub(in crate::channels) fn image_count_label(count: usize, t: Theme) -> String {
    if t.zh {
        format!("{count} 张图片")
    } else if count == 1 {
        "1 image".to_owned()
    } else {
        format!("{count} images")
    }
}

pub(in crate::channels) fn stored_image_inputs(images: &[SideImage]) -> Vec<SideImageInput> {
    images.iter().map(SideImageInput::from_stored).collect()
}

impl Workbench {
    pub(super) fn can_link_side_files(&self) -> bool {
        self.live.is_some() && !self.is_remote_workspace()
    }

    fn pick_side_files(&mut self, id: usize, _window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        let remaining = self
            .channels
            .side_sessions
            .get(&id)
            .map_or(SIDE_IMAGE_LIMIT, |s| s.live.attachments.remaining_slots());
        if remaining == 0 {
            self.notice(attachment_limit(t), cx);
            return;
        }
        let prompt = if self.can_link_side_files() {
            t.tr("Choose files for side chat", "选择要添加到侧聊的文件")
        } else {
            t.tr("Choose images for side chat", "选择要添加到侧聊的图片")
        };
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(SharedString::from(prompt)),
        });
        cx.spawn(async move |this, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => this.attach_side_paths(id, paths, cx),
                Ok(Ok(None)) => {}
                Ok(Err(_)) | Err(_) => this.notice(
                    t.tr(
                        "Could not open the attachment picker.",
                        "无法打开附件选择器。",
                    ),
                    cx,
                ),
            });
        })
        .detach();
    }

    pub(in crate::channels) fn attach_side_paths(
        &mut self,
        id: usize,
        mut paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if !self.can_link_side_files() {
            let count = paths.len();
            paths.retain(|path| is_supported_image_extension(path));
            if paths.len() != count {
                self.notice(local_files_only(t), cx);
            }
        }
        if paths.is_empty() {
            return;
        }
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return;
        };
        let room = side.live.attachments.remaining_slots();
        let overflow = paths.len().saturating_sub(room);
        let to_stage: Vec<(u64, PathBuf)> = paths
            .into_iter()
            .take(room)
            .map(|path| {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(t.tr("File", "文件"))
                    .to_owned();
                let key = side.live.attachments.push_adding(name);
                (key, path)
            })
            .collect();
        side.live.edited();
        cx.notify();

        if overflow > 0 {
            self.notice(attachment_limit(t), cx);
        }

        if to_stage.is_empty() {
            return;
        }
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let prepared: Vec<_> = bg
                .spawn(async move {
                    to_stage
                        .into_iter()
                        .map(|(key, path)| (key, prepare_file(&path)))
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(side) = this.channels.side_sessions.get_mut(&id) {
                    for (key, res) in prepared {
                        side.live.attachments.finish_adding(key, res);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Leave plain text to the editor and prefer actual files over clipboard previews.
    pub(in crate::channels) fn paste_side_clipboard(
        &mut self,
        id: usize,
        item: &ClipboardItem,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut external_paths = Vec::new();
        let mut images = Vec::new();
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    external_paths.extend(paths.paths().iter().cloned());
                }
                ClipboardEntry::Image(image) => {
                    images.push(image.clone());
                }
                ClipboardEntry::String(_) => {}
            }
        }
        if !external_paths.is_empty() {
            self.attach_side_paths(id, external_paths, cx);
            return true;
        }
        // If clipboard carries plain text alongside a synthetic bitmap (e.g. from editors/Excel),
        // prefer normal text paste unless no text is present.
        if item.text().is_some_and(|s| !s.is_empty()) {
            return false;
        }
        if images.is_empty() {
            return false;
        }
        let t = self.theme;
        let Some(side) = self.channels.side_sessions.get_mut(&id) else {
            return false;
        };
        let room = side.live.attachments.remaining_slots();
        let overflow = images.len().saturating_sub(room);
        let base_index = side.live.attachments.drafts.len() + 1;
        let to_stage: Vec<(u64, usize, GpuiImage)> = images
            .into_iter()
            .take(room)
            .enumerate()
            .map(|(offset, image)| {
                let idx = base_index + offset;
                let key = side.live.attachments.push_adding(format!("Image {idx}"));
                (key, idx, image)
            })
            .collect();
        side.live.edited();
        cx.notify();

        if overflow > 0 {
            self.notice(attachment_limit(t), cx);
        }
        if to_stage.is_empty() {
            return true;
        }
        let bg = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let prepared: Vec<_> = bg
                .spawn(async move {
                    to_stage
                        .into_iter()
                        .map(|(key, idx, image)| {
                            (
                                key,
                                prepare_clipboard_image(image, idx).map(PreparedAttachment::Image),
                            )
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(side) = this.channels.side_sessions.get_mut(&id) {
                    for (key, res) in prepared {
                        side.live.attachments.finish_adding(key, res);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        true
    }

    pub(in crate::channels) fn remove_side_attachment(
        &mut self,
        id: usize,
        key: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(side) = self.channels.side_sessions.get_mut(&id)
            && side.live.attachments.remove(key)
        {
            side.live.edited();
            cx.notify();
        }
    }
}

pub(in crate::channels) fn render_attach_button(
    id: usize,
    at_limit: bool,
    disabled: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let tip = if at_limit {
        attachment_limit(t)
    } else {
        t.tr("Add files", "添加文件").to_owned()
    };
    let usable = !disabled && !at_limit;
    let tip_aria = tip.clone();
    row().child(
        test_target(row(), "side-attach-image")
            .id(("side-attach-image", id))
            .role(Role::Button)
            .aria_label(tip_aria)
            .size(px(26.))
            .flex_none()
            .justify_center()
            .rounded(px(8.))
            .focusable()
            .tab_stop(usable)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(usable, |b| {
                b.cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .active(|s| s.bg(t.c("bg-selected")))
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_side_files(id, window, cx);
                    }))
            })
            .when(!usable, |b| b.opacity(0.42))
            .child(icon("Attachment01Icon", 15., t.c("text-tertiary"))),
    )
}

pub(in crate::channels) fn render_attachment_tray(
    id: usize,
    items: &[SideDraftAttachment],
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if items.is_empty() {
        return None;
    }
    let mut strip = row().w_full().flex_wrap().gap(px(6.)).px(px(5.)).py(px(5.));
    for item in items {
        let key = item.key;
        let name = item.name.clone();
        let failed_code = match item.content {
            DraftContent::Failed(code) => Some(code),
            _ => None,
        };
        let is_adding = matches!(item.content, DraftContent::Adding);
        let is_link = matches!(item.content, DraftContent::FileLink(_));
        let preview = item.preview.clone();
        let mut tip_parts = vec![item.name.clone()];
        if let DraftContent::FileLink(uri) = &item.content {
            tip_parts.push(
                t.tr("Send as a local file link", "以本地文件链接发送")
                    .to_owned(),
            );
            tip_parts.push(uri.clone());
        }
        if let Some(size) = item.size {
            tip_parts.push(format_bytes(size));
        }
        if let Some(dims) = item.preview.as_ref().and_then(ImagePreview::dimensions) {
            tip_parts.push(format!("{} × {}", dims.0, dims.1));
        }
        let tip = if let Some(code) = failed_code {
            format!("{} · {}", item.name, attachment_error_label(code, t))
        } else if is_adding {
            format!("{} · {}", item.name, t.tr("Preparing…", "正在处理…"))
        } else {
            tip_parts.join(" · ")
        };
        let rm_label = if t.zh {
            format!("移除 {}", item.name)
        } else {
            format!("Remove {}", item.name)
        };

        let tile = row()
            .id(("side-draft-img", key as usize))
            .when(preview.is_some(), |el| el.role(Role::Button))
            .aria_label(tip.clone())
            .size_full()
            .rounded(px(8.))
            .overflow_hidden()
            .justify_center()
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(if failed_code.is_some() {
                t.c("danger")
            } else {
                t.c("border-default")
            })
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when_some(preview.clone(), |el, p| {
                let light_name = name.clone();
                let light_preview = p.clone();
                el.cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_image_lightbox(
                            light_name.clone(),
                            light_preview.clone(),
                            window,
                            cx,
                        );
                    }))
                    .child(img(p.image()).size_full().object_fit(ObjectFit::Cover))
            })
            .when(preview.is_none() && failed_code.is_some(), |el| {
                el.child(icon("Alert02Icon", 16., t.c("danger")))
            })
            .when(preview.is_none() && is_adding, |el| {
                el.child(icon("Loading03Icon", 15., t.c("text-tertiary")))
            })
            .when(is_link, |el| {
                el.px(px(8.))
                    .gap(px(6.))
                    .child(attachment_file_icon(&name, t))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(t.c("text-primary"))
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(t.c("text-secondary"))
                                    .child(t.tr("Local file link", "本地文件链接")),
                            ),
                    )
            })
            .when(
                preview.is_none() && matches!(item.content, DraftContent::Image(_)),
                |el| el.child(icon("Image01Icon", 16., t.c("text-tertiary"))),
            );

        let remove_btn = row()
            .id(("side-draft-img-rm", key as usize))
            .role(Role::Button)
            .aria_label(rm_label.clone())
            .focusable()
            .tab_stop(true)
            .absolute()
            .top(px(-4.))
            .right(px(-4.))
            .size(px(16.))
            .rounded_full()
            .justify_center()
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("bg-hover")))
            .active(|s| s.bg(t.c("bg-selected")))
            .focus_visible(|s| s.border_color(t.c("focus")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.remove_side_attachment(id, key, cx);
            }))
            .tooltip(move |window, cx| Tooltip::new(rm_label.clone()).build(window, cx))
            .child(icon("Cancel01Icon", 9., t.c("text-secondary")));

        strip = strip.child(
            div()
                .relative()
                .h(px(48.))
                .w(px(if is_link { 152. } else { 48. }))
                .max_w_full()
                .child(tile)
                .child(remove_btn),
        );
    }
    Some(
        div().w_full().child(
            div()
                .id(("side-attachments", id))
                .max_h(px(112.))
                .overflow_y_scroll()
                .child(strip),
        ),
    )
}

pub(in crate::channels) fn render_sent_images(
    images: &[SideImage],
    store: &mut SideAttachmentStore,
    id_prefix: &'static str,
    entry_idx: usize,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if images.is_empty() {
        return None;
    }
    let mut strip = row().flex_wrap().gap(px(6.)).pt(px(2.));
    for (img_idx, item) in images.iter().enumerate() {
        let preview = store.cached_preview(item);
        let tip = format!("{} · {}", item.name, format_bytes(item.size));
        let name = item.name.clone();
        let tile_id = SharedString::from(format!("{id_prefix}-{entry_idx}-{img_idx}"));
        let tile = row()
            .id(tile_id)
            .role(Role::Button)
            .aria_label(item.name.clone())
            .size(px(56.))
            .rounded(px(8.))
            .overflow_hidden()
            .justify_center()
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when_some(preview.clone(), |el, p| {
                let light_name = name.clone();
                let light_preview = p.clone();
                el.cursor_pointer()
                    .hover(|s| s.border_color(t.c("border-strong")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_image_lightbox(
                            light_name.clone(),
                            light_preview.clone(),
                            window,
                            cx,
                        );
                    }))
                    .child(img(p.image()).size_full().object_fit(ObjectFit::Cover))
            })
            .when(preview.is_none(), |el| {
                el.child(icon("Image01Icon", 18., t.c("text-tertiary")))
            });
        strip = strip.child(tile);
    }
    Some(strip)
}

pub(in crate::channels) fn render_queued_mini_thumbs(
    images: &[SideImage],
    store: &mut SideAttachmentStore,
    t: Theme,
) -> Option<Div> {
    if images.is_empty() {
        return None;
    }
    let mut strip = row().flex_none().gap(px(3.)).items_center();
    for item in images.iter().take(3) {
        let preview = store.cached_preview(item);
        let thumb = row()
            .size(px(18.))
            .rounded(px(4.))
            .overflow_hidden()
            .justify_center()
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .when_some(preview, |el, p| {
                el.child(img(p.image()).size_full().object_fit(ObjectFit::Cover))
            })
            .when(item.thumb.is_none(), |el| {
                el.child(icon("Image01Icon", 10., t.c("text-tertiary")))
            });
        strip = strip.child(thumb);
    }
    if images.len() > 3 {
        strip = strip.child(
            div()
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.c("text-tertiary"))
                .child(format!("+{}", images.len() - 3)),
        );
    }
    Some(strip)
}

pub(in crate::channels) fn render_attachment_notice(
    store: &SideAttachmentStore,
    question_bytes: usize,
    quote: Option<&str>,
    t: Theme,
) -> Option<Div> {
    let msg = if store.has_failed() {
        Some(t.tr(
            "Remove failed attachments before sending.",
            "发送前请先移除加载失败的附件。",
        ))
    } else if store.exceeds_wire_limit(question_bytes, quote) {
        Some(t.tr(
            "This side question is too large. Remove some attachments before sending.",
            "侧聊问题超出大小限制，请移除部分附件后再发送。",
        ))
    } else {
        None
    }?;
    Some(
        row()
            .w_full()
            .px(px(6.))
            .gap(px(6.))
            .child(icon("Alert02Icon", 12., t.c("danger")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(t.c("danger"))
                    .child(msg),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::normalize_canonical_path;

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 100, 40, 255]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn prepares_png_with_thumbnail_and_rejects_non_image_bytes() {
        let prepared = prepare_raw_image_bytes("shot.png".into(), tiny_png()).unwrap();
        assert_eq!(prepared.mime_type, "image/png");
        assert!(prepared.size > 0);
        assert!(!prepared.data.is_empty());
        assert!(
            prepared
                .thumb
                .as_deref()
                .is_some_and(|t| t.starts_with("data:image/jpeg;base64,"))
        );
        assert!(prepared.preview.is_some());

        assert_eq!(
            prepare_raw_image_bytes("note.txt".into(), b"hello world".to_vec()).err(),
            Some("not_image")
        );
    }

    #[test]
    fn side_files_use_escaped_local_links_and_keep_image_blocks_separate() {
        let dir = tempfile::tempdir().unwrap();
        // Windows TEMP can contain an 8.3 alias, which the file picker would have expanded.
        let root = normalize_canonical_path(dir.path().canonicalize().unwrap());
        let video = root.join("clip #1.mp4");
        std::fs::File::create(&video)
            .unwrap()
            .set_len(MAX_READ_FILE_BYTES + 1)
            .unwrap();
        let mut store = SideAttachmentStore::default();
        let key = store.push_adding("clip #1.mp4".into());
        assert!(store.finish_adding(key, prepare_file(&video)));
        assert_eq!(store.drafts[0].size, Some(MAX_READ_FILE_BYTES + 1));
        assert!(store.capture_inputs(false).is_none());
        let (images, keys) = store.capture_inputs(true).unwrap();
        assert!(images.is_empty());
        assert_eq!(keys, vec![key]);
        let link = store.question_with_links(String::new());
        assert!(link.starts_with("file:///"));
        assert!(link.ends_with("clip%20%231.mp4"));

        let image = root.join("preview.png");
        std::fs::write(&image, tiny_png()).unwrap();
        let preview = store.push_adding("preview.png".into());
        assert!(store.finish_adding(preview, prepare_file(&image)));
        let (images, keys) = store.capture_inputs(true).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].name.as_deref(), Some("preview.png"));
        assert_eq!(keys, vec![key, preview]);
        assert_eq!(
            store.question_with_links("Review".into()),
            format!("Review\n{link}")
        );
        assert_eq!(store.wire_bytes(), images[0].wire_bytes() + link.len() + 1);

        store.submitted_keys = keys;
        let later = store.push_adding("later.zip".into());
        assert!(store.clear_submitted());
        assert_eq!(store.drafts.len(), 1);
        assert_eq!(store.drafts[0].key, later);
        assert_eq!(store.question_with_links(String::new()), "");
    }

    #[test]
    fn failed_file_links_block_the_question_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = normalize_canonical_path(dir.path().canonicalize().unwrap());
        let blocked = root.join(".env");
        std::fs::write(&blocked, b"").unwrap();
        let mut store = SideAttachmentStore::default();
        for path in [&root, &blocked] {
            let key = store.push_adding("blocked".into());
            assert!(store.finish_adding(key, prepare_file(path)));
            assert!(store.has_failed());
            assert!(store.capture_inputs(true).is_none());
            assert_eq!(store.question_with_links("Keep".into()), "Keep");
            assert!(store.remove(key));
        }
        assert!(!store.has_attachments());
    }

    #[test]
    fn wire_limit_includes_image_question_and_quote_bytes() {
        let mut store = SideAttachmentStore::default();
        let key = store.push_adding("图.png".into());
        let png = prepare_raw_image_bytes("图.png".into(), tiny_png()).unwrap();
        assert!(store.finish_adding(key, Ok(PreparedAttachment::Image(png))));
        let quote = "引用";
        let remaining = MAX_SIDE_ASK_WIRE_BYTES - store.wire_bytes() - quote.len();
        assert!(!store.exceeds_wire_limit(remaining, Some(quote)));
        assert!(store.exceeds_wire_limit(remaining + 1, Some(quote)));
        assert!(!store.exceeds_wire_limit(remaining + 1, None));
    }

    #[test]
    fn selective_clear_keeps_images_added_while_ask_was_in_flight() {
        let mut store = SideAttachmentStore::default();
        let k1 = store.push_adding("a.png".into());
        assert!(store.finish_adding(
            k1,
            prepare_raw_image_bytes("a.png".into(), tiny_png()).map(PreparedAttachment::Image)
        ));
        let (inputs, keys) = store.capture_inputs(true).unwrap();
        assert_eq!(inputs.len(), 1);
        assert_eq!(keys, vec![k1]);
        store.submitted_keys = keys;

        // User attaches a second image before side_ack arrives.
        let k2 = store.push_adding("b.png".into());
        assert!(store.finish_adding(
            k2,
            prepare_raw_image_bytes("b.png".into(), tiny_png()).map(PreparedAttachment::Image)
        ));
        assert_eq!(store.drafts.len(), 2);

        assert!(store.clear_submitted());
        assert_eq!(store.drafts.len(), 1);
        assert_eq!(store.drafts[0].key, k2);
    }

    #[test]
    fn restore_from_queued_rehydrates_blobs_and_respects_limit() {
        let mut store = SideAttachmentStore::default();
        let blob = "b".repeat(64);
        let queued: Vec<SideImage> = (0..(SIDE_IMAGE_LIMIT + 2))
            .map(|i| SideImage {
                id: format!("img-{i}"),
                name: format!("pic-{i}.png"),
                mime_type: "image/png".into(),
                size: 128,
                thumb: None,
                blob: blob.clone(),
            })
            .collect();
        let (restored, dropped) = store.restore_from_queued(&queued);
        assert_eq!(restored, SIDE_IMAGE_LIMIT);
        assert_eq!(dropped, 2);
        assert!(store.at_limit());
        let (inputs, _) = store.capture_inputs(false).unwrap();
        assert_eq!(inputs.len(), SIDE_IMAGE_LIMIT);
        assert!(
            inputs
                .iter()
                .all(|i| i.blob.as_deref() == Some(&blob) && i.data.is_none())
        );
    }
}
