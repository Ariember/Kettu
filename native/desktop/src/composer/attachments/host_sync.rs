//! Real host attachment sync (`attachments.read`, `attachments.update`, `attachments.held`)
//! and bounded off-UI-thread image downscaling / thumbnail generation matching upstream rules.
use super::preview::{ImagePreview, parse_image_dimensions};
use super::selection::{COPY_BYTES, Selection};
use crate::base64::{decode_base64, encode_base64};
use crate::composer::{ATTACHMENT_LIMIT, Attachment, AttachmentKind, format_bytes};
use crate::files_live::{ExtendedAction, PendingExtended};
use crate::{Theme, Workbench};
use gpui::{Context, SharedString};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;

pub(crate) const IMAGE_SIDE: u32 = 2000;
pub(crate) const THUMB_PIXEL_SIDE: u32 = 448;
pub(crate) const THUMB_CHARS: usize = 256 * 1024;
pub(crate) const MAX_HELD_IDS: usize = 200;
pub(crate) const MAX_READ_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const MAX_DECODE_DIM: u32 = 8192;
const MAX_DECODE_ALLOC: u64 = 64 * 1024 * 1024;
const MAX_THUMB_RAW_BYTES: usize = 180 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScaledImagePayload {
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
    pub extension: &'static str,
    pub original_dimensions: (u32, u32),
    pub scaled_dimensions: Option<(u32, u32)>,
    pub thumb_data_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum HostAttachmentType {
    Image,
    File,
    Folder,
    Text,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostAttachment {
    pub id: String,
    pub kind: HostAttachmentType,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
    pub thumb: Option<String>,
    pub animated: bool,
    pub gone: bool,
    pub updating: bool,
    pub held_verified: bool,
    pub synced_image_update: bool,
    pub(in crate::composer) selection: Option<Selection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireHostAttachment {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: HostAttachmentType,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub animated: bool,
}

#[derive(Clone, Debug)]
enum PendingAttachmentOp {
    Read { id: String },
    Update { id: String },
    Held { ids: Vec<String> },
    Remove,
}

#[derive(Default)]
pub(crate) struct AttachmentSyncState {
    pending: HashMap<u32, PendingAttachmentOp>,
    inspector: Option<(usize, AttachmentInspector)>,
}

pub(crate) fn is_valid_attachment_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub(crate) fn is_valid_thumb_data_url(url: &str) -> bool {
    if url.len() > THUMB_CHARS {
        return false;
    }
    let Some((prefix, body)) = url.split_once(";base64,") else {
        return false;
    };
    matches!(
        prefix,
        "data:image/png" | "data:image/jpeg" | "data:image/webp" | "data:image/gif"
    ) && !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

pub(crate) fn decode_thumb_data_url_preview(url: &str) -> Option<ImagePreview> {
    if !is_valid_thumb_data_url(url) {
        return None;
    }
    let (_, body) = url.split_once(";base64,")?;
    let bytes = decode_base64(body, THUMB_CHARS)?;
    ImagePreview::from_bytes(bytes.into())
}

pub(crate) fn is_animated_gif(bytes: &[u8]) -> bool {
    if bytes.len() < 14 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return false;
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if packed & 0x80 != 0 {
        pos += 3 * (1usize << ((packed & 0x07) + 1));
        if pos > bytes.len() {
            return false;
        }
    }
    let mut frames = 0u32;
    let mut guard = 0usize;
    while pos < bytes.len() && guard < 1024 {
        guard += 1;
        let intro = bytes[pos];
        pos += 1;
        match intro {
            0x3B => break,
            0x21 => {
                if pos >= bytes.len() {
                    break;
                }
                pos += 1;
                while pos < bytes.len() {
                    let len = usize::from(bytes[pos]);
                    pos += 1;
                    if len == 0 {
                        break;
                    }
                    pos = pos.saturating_add(len);
                }
            }
            0x2C => {
                frames += 1;
                if frames > 1 {
                    return true;
                }
                if pos + 9 > bytes.len() {
                    break;
                }
                let local_packed = bytes[pos + 8];
                pos += 9;
                if local_packed & 0x80 != 0 {
                    pos += 3 * (1usize << ((local_packed & 0x07) + 1));
                }
                if pos >= bytes.len() {
                    break;
                }
                pos += 1;
                while pos < bytes.len() {
                    let len = usize::from(bytes[pos]);
                    pos += 1;
                    if len == 0 {
                        break;
                    }
                    pos = pos.saturating_add(len);
                }
            }
            _ => break,
        }
    }
    false
}

fn decode_bounded_image(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    reader.decode().ok()
}

fn encode_png_bounded(img: &image::DynamicImage, max_bytes: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut cursor = Cursor::new(&mut out);
    img.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
    (out.len() <= max_bytes).then_some(out)
}

fn encode_jpeg_bounded(img: &image::DynamicImage, max_bytes: usize) -> Option<Vec<u8>> {
    let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
    let mut out = Vec::new();
    let mut cursor = Cursor::new(&mut out);
    rgb.write_to(&mut cursor, image::ImageFormat::Jpeg).ok()?;
    (out.len() <= max_bytes).then_some(out)
}

fn build_thumb_data_url_from_dynamic(img: &image::DynamicImage) -> Option<String> {
    for side in [THUMB_PIXEL_SIDE, THUMB_PIXEL_SIDE / 2] {
        let thumb = if img.width() > side || img.height() > side {
            img.resize(side, side, image::imageops::FilterType::Triangle)
        } else {
            img.clone()
        };
        if let Some(jpeg) = encode_jpeg_bounded(&thumb, MAX_THUMB_RAW_BYTES) {
            let url = format!("data:image/jpeg;base64,{}", encode_base64(&jpeg));
            if is_valid_thumb_data_url(&url) {
                return Some(url);
            }
        }
    }
    None
}

/// Produces a bounded thumbnail data URL off the UI thread for an image that does not need
/// downscaling, so `attachments.add` / `attachments.update` keep thumbnails across synced devices.
pub(crate) fn build_image_thumb_data_url(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let decoded = decode_bounded_image(bytes)?;
    build_thumb_data_url_from_dynamic(&decoded)
}

/// Downscales a decoded static image so it fits within `IMAGE_SIDE` (2000px) and `max_bytes`,
/// and produces a bounded thumbnail data URL for `attachments.add` / `attachments.update`.
pub(crate) fn scale_dynamic_image_for_attachment(
    decoded: image::DynamicImage,
    max_bytes: usize,
) -> Option<ScaledImagePayload> {
    if max_bytes == 0 {
        return None;
    }
    let original_dimensions = (decoded.width(), decoded.height());
    let (resized, was_resized) = if decoded.width() > IMAGE_SIDE || decoded.height() > IMAGE_SIDE {
        (
            decoded.resize(
                IMAGE_SIDE,
                IMAGE_SIDE,
                image::imageops::FilterType::Triangle,
            ),
            true,
        )
    } else {
        (decoded, false)
    };
    let scaled_dimensions = was_resized.then_some((resized.width(), resized.height()));
    let thumb_data_url = build_thumb_data_url_from_dynamic(&resized);
    if !resized.color().has_alpha()
        && let Some(jpeg) = encode_jpeg_bounded(&resized, max_bytes)
    {
        return Some(ScaledImagePayload {
            bytes: jpeg,
            mime_type: "image/jpeg",
            extension: "jpg",
            original_dimensions,
            scaled_dimensions,
            thumb_data_url,
        });
    }
    if let Some(png) = encode_png_bounded(&resized, max_bytes) {
        return Some(ScaledImagePayload {
            bytes: png,
            mime_type: "image/png",
            extension: "png",
            original_dimensions,
            scaled_dimensions,
            thumb_data_url,
        });
    }
    if let Some(jpeg) = encode_jpeg_bounded(&resized, max_bytes) {
        return Some(ScaledImagePayload {
            bytes: jpeg,
            mime_type: "image/jpeg",
            extension: "jpg",
            original_dimensions,
            scaled_dimensions,
            thumb_data_url,
        });
    }
    // Step down further if still over max_bytes.
    let smaller = resized.resize(
        (resized.width() / 2).max(256),
        (resized.height() / 2).max(256),
        image::imageops::FilterType::Triangle,
    );
    let smaller_dims = (smaller.width(), smaller.height());
    let jpeg = encode_jpeg_bounded(&smaller, max_bytes)?;
    Some(ScaledImagePayload {
        bytes: jpeg,
        mime_type: "image/jpeg",
        extension: "jpg",
        original_dimensions,
        scaled_dimensions: Some(smaller_dims),
        thumb_data_url,
    })
}

/// Downscales an oversized static image off the UI thread so it fits within `IMAGE_SIDE` (2000px)
/// and `max_bytes`, and produces a bounded thumbnail data URL for `attachments.update`.
/// Never flattens animated GIFs.
pub(crate) fn scale_image_for_attachment(
    bytes: &[u8],
    max_bytes: usize,
) -> Option<ScaledImagePayload> {
    if bytes.is_empty() || is_animated_gif(bytes) {
        return None;
    }
    let decoded = decode_bounded_image(bytes)?;
    scale_dynamic_image_for_attachment(decoded, max_bytes)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum WireAttachmentRead {
    #[serde(rename_all = "camelCase")]
    Image {
        id: String,
        mime_type: String,
        size: u64,
        data: String,
        #[serde(default)]
        animated: bool,
    },
    #[serde(rename_all = "camelCase")]
    Text {
        id: String,
        mime_type: String,
        size: u64,
        text: String,
        #[serde(default)]
        redacted: bool,
    },
    #[serde(rename_all = "camelCase")]
    Binary {
        id: String,
        mime_type: String,
        size: u64,
    },
}

#[derive(Clone)]
pub(crate) enum AttachmentInspectorKind {
    Image {
        preview: ImagePreview,
        animated: bool,
    },
    Text {
        text: SharedString,
        redacted: bool,
    },
    Binary,
}

#[derive(Clone)]
pub(crate) struct AttachmentInspector {
    pub id: SharedString,
    pub mime_type: SharedString,
    pub size: u64,
    pub kind: AttachmentInspectorKind,
}

pub(crate) fn decode_attachment_read(value: serde_json::Value) -> Option<AttachmentInspector> {
    let wire: WireAttachmentRead = serde_json::from_value(value).ok()?;
    match wire {
        WireAttachmentRead::Image {
            id,
            mime_type,
            size,
            data,
            animated,
        } => {
            let bytes = decode_base64(&data, MAX_READ_IMAGE_BYTES)?;
            let is_anim = animated || (mime_type == "image/gif" && is_animated_gif(&bytes));
            let preview = ImagePreview::from_bytes(bytes.into())?;
            Some(AttachmentInspector {
                id: id.into(),
                mime_type: mime_type.into(),
                size,
                kind: AttachmentInspectorKind::Image {
                    preview,
                    animated: is_anim,
                },
            })
        }
        WireAttachmentRead::Text {
            id,
            mime_type,
            size,
            text,
            redacted,
        } => Some(AttachmentInspector {
            id: id.into(),
            mime_type: mime_type.into(),
            size,
            kind: AttachmentInspectorKind::Text {
                text: text.into(),
                redacted,
            },
        }),
        WireAttachmentRead::Binary {
            id,
            mime_type,
            size,
        } => Some(AttachmentInspector {
            id: id.into(),
            mime_type: mime_type.into(),
            size,
            kind: AttachmentInspectorKind::Binary,
        }),
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttachmentUpdateReply {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub thumb: Option<String>,
    #[serde(default)]
    pub animated: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct AttachmentHeldReply {
    pub ids: Vec<String>,
}

pub(crate) fn host_attachment_detail(att: &HostAttachment, t: Theme) -> String {
    if att.gone {
        return t.tr("No longer available", "已不可用").to_owned();
    }
    if att.updating {
        return t.tr("Preparing…", "正在处理…").to_owned();
    }
    match att.kind {
        HostAttachmentType::Folder => t.tr("Folder", "文件夹").to_owned(),
        HostAttachmentType::Image | HostAttachmentType::File | HostAttachmentType::Text => att
            .size
            .map(format_bytes)
            .unwrap_or_else(|| t.tr("Host attachment", "主机附件").to_owned()),
    }
}

pub(crate) fn needs_host_image_update(
    bytes: &[u8],
    size: u64,
    animated: bool,
    has_thumb: bool,
) -> bool {
    if animated || is_animated_gif(bytes) {
        return !has_thumb;
    }
    if !has_thumb || size > COPY_BYTES || bytes.len() as u64 > COPY_BYTES {
        return true;
    }
    parse_image_dimensions(bytes).is_some_and(|(w, h)| w > IMAGE_SIDE || h > IMAGE_SIDE)
}

fn reconcile_held_list(
    attachments: &mut [Attachment],
    queried_ids: &HashSet<&str>,
    held_ids: &HashSet<&str>,
    t: Theme,
) -> bool {
    let mut changed = false;
    for att in attachments {
        if let AttachmentKind::HostHeld(host) = &mut att.kind {
            if !queried_ids.is_empty() && !queried_ids.contains(host.id.as_str()) {
                continue;
            }
            let still_held = held_ids.contains(host.id.as_str());
            if host.gone != !still_held || !host.held_verified {
                host.gone = !still_held;
                host.held_verified = true;
                att.detail = host_attachment_detail(host, t);
                changed = true;
            }
        }
    }
    changed
}

fn apply_update_reply_to_list(
    attachments: &mut [Attachment],
    reply: &AttachmentUpdateReply,
    t: Theme,
) -> bool {
    let mut changed = false;
    for att in attachments {
        if let AttachmentKind::HostHeld(host) = &mut att.kind
            && host.id == reply.id
        {
            host.updating = false;
            host.gone = false;
            host.held_verified = true;
            if reply.mime_type.is_some() {
                host.mime_type = reply.mime_type.clone();
            }
            if reply.size.is_some() {
                host.size = reply.size;
            }
            if reply.thumb.is_some() {
                host.thumb = reply.thumb.clone();
                if att.preview.is_none()
                    && let Some(ref thumb) = reply.thumb
                {
                    att.preview = decode_thumb_data_url_preview(thumb);
                }
            }
            host.animated = reply.animated;
            if !reply.name.is_empty() {
                att.name = reply.name.clone();
            }
            att.detail = host_attachment_detail(host, t);
            changed = true;
        }
    }
    changed
}

impl Workbench {
    fn send_files_or_attachments_request(
        &mut self,
        id: usize,
        files_action: ExtendedAction,
        mut files_payload: serde_json::Value,
        att_op: PendingAttachmentOp,
        att_payload: serde_json::Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || !self.services_ready() || id >= self.sessions.len() {
            return false;
        }
        if let Some(project) = self
            .sessions
            .get(id)
            .and_then(|session| session.workspace_folder())
            .map(str::to_owned)
        {
            let index = self.panes.ensure_project(&project);
            files_payload["project"] = json!(project);
            let Some(token) = self.send_service("files", id, files_payload, cx) else {
                return false;
            };
            let ws = self.live_files.projects.entry(index).or_default();
            ws.ext_pending.insert(
                token,
                PendingExtended {
                    id,
                    project,
                    action: files_action,
                },
            );
            cx.notify();
            return true;
        }
        self.send_attachments_request(id, att_op, att_payload, cx)
    }

    fn send_attachments_request(
        &mut self,
        id: usize,
        op: PendingAttachmentOp,
        payload: serde_json::Value,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || !self.services_ready() || id >= self.sessions.len() {
            return false;
        }
        let Some(token) = self.send_service("attachments", id, payload, cx) else {
            return false;
        };
        self.composer.attachment_sync.pending.insert(token, op);
        cx.notify();
        true
    }

    pub(crate) fn disconnect_attachments_service(&mut self) {
        self.composer.attachment_sync.pending.clear();
        self.composer.attachment_sync.inspector = None;
    }

    pub(crate) fn receive_attachments_service(
        &mut self,
        id: usize,
        token: u32,
        result: Result<serde_json::Value, String>,
        cx: &mut Context<Self>,
    ) {
        if token == 0 {
            return;
        }
        let Some(op) = self.composer.attachment_sync.pending.remove(&token) else {
            return;
        };
        match (op, result) {
            (PendingAttachmentOp::Read { id: att_id }, Ok(data)) => {
                let task = cx
                    .background_executor()
                    .spawn(async move { decode_attachment_read(data) });
                cx.spawn(async move |this, cx| {
                    let decoded = task.await;
                    _ = this.update(cx, |this, cx| {
                        let Some(inspector) = decoded else {
                            this.notice(
                                this.theme
                                    .tr("Could not preview this attachment.", "无法预览此附件。"),
                                cx,
                            );
                            cx.notify();
                            return;
                        };
                        if let Some(proj_idx) = this.file_project_index()
                            && let Some(ws) = this.live_files.projects.get_mut(&proj_idx)
                        {
                            ws.attachment_inspector = None;
                        }
                        this.composer.attachment_sync.inspector = Some((id, inspector.clone()));
                        if let AttachmentInspectorKind::Image {
                            ref preview,
                            animated,
                        } = inspector.kind
                        {
                            let mut should_sync = false;
                            for idx in this.draft_indices_with_attachments() {
                                let state = this.composer.drafts.get_mut(this.active, idx);
                                for att in &mut state.attachments {
                                    if let AttachmentKind::HostHeld(host) = &mut att.kind
                                        && host.id == att_id
                                    {
                                        if att.preview.is_none() {
                                            att.preview = Some(preview.clone());
                                        }
                                        if !host.updating
                                            && !host.synced_image_update
                                            && needs_host_image_update(
                                                preview.bytes().as_ref(),
                                                inspector.size,
                                                animated,
                                                host.thumb.is_some(),
                                            )
                                        {
                                            should_sync = true;
                                        }
                                    }
                                }
                            }
                            if should_sync {
                                let already_in_flight = this
                                    .composer
                                    .attachment_sync
                                    .pending
                                    .values()
                                    .any(|p| matches!(p, PendingAttachmentOp::Update { id } if id == &att_id));
                                if !already_in_flight {
                                    this.prepare_and_update_host_image(
                                        att_id,
                                        preview.bytes().to_vec(),
                                        inspector.mime_type.to_string(),
                                        inspector.size,
                                        animated,
                                        cx,
                                    );
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            (PendingAttachmentOp::Update { .. }, Ok(data)) => {
                if let Ok(reply) = serde_json::from_value::<AttachmentUpdateReply>(data) {
                    let name = reply.name.clone();
                    self.apply_live_attachment_update(reply, cx);
                    let msg = if self.theme.zh {
                        format!("已更新附件 {name}")
                    } else {
                        format!("Updated attachment {name}")
                    };
                    self.notice(msg, cx);
                }
            }
            (PendingAttachmentOp::Held { ids: queried }, Ok(data)) => {
                if let Ok(reply) = serde_json::from_value::<AttachmentHeldReply>(data) {
                    self.on_live_attachments_held_result(queried, reply.ids, cx);
                }
            }
            (PendingAttachmentOp::Remove, _) => {}
            (PendingAttachmentOp::Held { .. }, Err(_)) => {
                // Keep tiles intact on transient held-check failure (matching upstream `checkHeld`).
            }
            (PendingAttachmentOp::Read { .. } | PendingAttachmentOp::Update { .. }, Err(code)) => {
                self.notice(crate::host::live::label(&code, self.theme), cx);
            }
        }
    }

    fn draft_indices_with_attachments(&self) -> Vec<usize> {
        (0..self.sessions.len())
            .filter(|&idx| {
                self.composer
                    .drafts
                    .get(self.active, idx)
                    .is_some_and(|st| !st.attachments.is_empty())
            })
            .collect()
    }

    /// Reads a host-held attachment's bytes (`attachments.read`) to preview it in the inspector
    /// or prepare thumbnails / scaled bytes for cross-device sync. Works in both project and
    /// project-less scratch sessions.
    pub(crate) fn request_live_attachment_read(
        &mut self,
        attachment_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_valid_attachment_id(&attachment_id) {
            return false;
        }
        self.send_files_or_attachments_request(
            self.active,
            ExtendedAction::AttachmentRead(attachment_id.clone()),
            json!({ "action": "attachmentRead", "id": attachment_id }),
            PendingAttachmentOp::Read {
                id: attachment_id.clone(),
            },
            json!({ "action": "read", "id": attachment_id }),
            cx,
        )
    }

    /// Updates a host-held image attachment's thumbnail and optional scaled bytes (`attachments.update`).
    /// Works in both project and project-less scratch sessions.
    pub(crate) fn request_live_attachment_update(
        &mut self,
        attachment_id: String,
        thumb: Option<String>,
        scaled: Option<(String, Vec<u8>)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_valid_attachment_id(&attachment_id) {
            return false;
        }
        if let Some(ref url) = thumb
            && !is_valid_thumb_data_url(url)
        {
            return false;
        }
        let scaled_val = match scaled {
            Some((mime, bytes)) => json!({
                "mimeType": mime,
                "dataBase64": encode_base64(&bytes),
            }),
            None => serde_json::Value::Null,
        };
        self.send_files_or_attachments_request(
            self.active,
            ExtendedAction::AttachmentUpdate(attachment_id.clone()),
            json!({
                "action": "attachmentUpdate",
                "id": attachment_id,
                "thumb": thumb,
                "scaled": scaled_val,
            }),
            PendingAttachmentOp::Update {
                id: attachment_id.clone(),
            },
            json!({
                "action": "update",
                "id": attachment_id,
                "thumb": thumb,
                "scaled": scaled_val,
            }),
            cx,
        )
    }

    /// Queries which draft attachment IDs the host still holds (`attachments.held`) and renews
    /// their TTL so drafts kept across devices/restarts retain their host records.
    /// Works in both project and project-less scratch sessions.
    pub(crate) fn request_live_attachments_held(
        &mut self,
        ids: Vec<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let valid: Vec<String> = ids
            .into_iter()
            .filter(|id| is_valid_attachment_id(id))
            .take(MAX_HELD_IDS)
            .collect();
        if valid.is_empty() {
            return false;
        }
        self.send_files_or_attachments_request(
            self.active,
            ExtendedAction::AttachmentHeld(valid.clone()),
            json!({ "action": "attachmentHeld", "ids": valid }),
            PendingAttachmentOp::Held { ids: valid.clone() },
            json!({ "action": "held", "ids": valid }),
            cx,
        )
    }

    /// Releases a host-held attachment record (`attachments.remove`) when removed from a draft.
    pub(crate) fn request_live_attachment_remove(
        &mut self,
        attachment_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_valid_attachment_id(&attachment_id) {
            return false;
        }
        self.send_attachments_request(
            self.active,
            PendingAttachmentOp::Remove,
            json!({ "action": "remove", "id": attachment_id }),
            cx,
        )
    }

    /// Snapshots ready host-held attachments in session `id` for persisted draft storage.
    pub(crate) fn host_held_attachments_for_draft(&self, id: usize) -> Vec<WireHostAttachment> {
        self.composer
            .drafts
            .get(self.active, id)
            .into_iter()
            .flat_map(|st| st.attachments.iter())
            .filter_map(|att| match &att.kind {
                AttachmentKind::HostHeld(host)
                    if !host.gone && is_valid_attachment_id(&host.id) =>
                {
                    Some(WireHostAttachment {
                        id: host.id.clone(),
                        kind: host.kind,
                        name: att.name.clone(),
                        mime_type: host.mime_type.clone(),
                        size: host.size,
                        thumb: host.thumb.clone(),
                        animated: host.animated,
                    })
                }
                _ => None,
            })
            .take(ATTACHMENT_LIMIT)
            .collect()
    }

    /// Runs off-UI-thread thumbnail generation and optional downscaling for a host-held image,
    /// then persists the result back to the host via `attachments.update` (matching upstream
    /// `addFromHost`). Animated GIFs keep their original bytes and only update thumbnails.
    pub(crate) fn prepare_and_update_host_image(
        &mut self,
        attachment_id: String,
        raw_bytes: Vec<u8>,
        current_mime: String,
        current_size: u64,
        animated: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_valid_attachment_id(&attachment_id) || raw_bytes.is_empty() {
            return false;
        }
        let t = self.theme;
        for idx in self.draft_indices_with_attachments() {
            let state = self.composer.drafts.get_mut(self.active, idx);
            for att in &mut state.attachments {
                if let AttachmentKind::HostHeld(host) = &mut att.kind
                    && host.id == attachment_id
                {
                    host.updating = true;
                    att.detail = host_attachment_detail(host, t);
                }
            }
        }
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let prepared = background
                .spawn(async move {
                    let is_anim = animated || is_animated_gif(&raw_bytes);
                    if is_anim {
                        let thumb = build_image_thumb_data_url(&raw_bytes);
                        return (thumb, None::<(String, Vec<u8>)>, None::<ImagePreview>);
                    }
                    let needs_scale = raw_bytes.len() as u64 > COPY_BYTES
                        || parse_image_dimensions(&raw_bytes)
                            .is_some_and(|(w, h)| w > IMAGE_SIDE || h > IMAGE_SIDE);
                    if needs_scale
                        && let Some(scaled) =
                            scale_image_for_attachment(&raw_bytes, COPY_BYTES as usize)
                    {
                        let changed = scaled.bytes.len() as u64 != current_size
                            || scaled.mime_type != current_mime;
                        let preview = ImagePreview::from_bytes(scaled.bytes.clone().into());
                        let payload = changed.then(|| (scaled.mime_type.to_owned(), scaled.bytes));
                        return (scaled.thumb_data_url, payload, preview);
                    }
                    let thumb = build_image_thumb_data_url(&raw_bytes);
                    let preview = ImagePreview::from_bytes(raw_bytes.into());
                    (thumb, None, preview)
                })
                .await;
            _ = this.update(cx, |this, cx| {
                let (thumb, scaled, preview) = prepared;
                let t = this.theme;
                if let Some(preview) = preview {
                    if let Some((_, insp)) = this.composer.attachment_sync.inspector.as_mut()
                        && insp.id.as_ref() == attachment_id
                    {
                        insp.size = preview.bytes().len() as u64;
                        if let Some((ref mime, _)) = scaled {
                            insp.mime_type = mime.clone().into();
                        }
                        insp.kind = AttachmentInspectorKind::Image {
                            preview: preview.clone(),
                            animated,
                        };
                    }
                    if let Some(proj_idx) = this.file_project_index()
                        && let Some(insp) = this
                            .live_files
                            .projects
                            .get_mut(&proj_idx)
                            .and_then(|ws| ws.attachment_inspector.as_mut())
                        && insp.id.as_ref() == attachment_id
                    {
                        insp.size = preview.bytes().len() as u64;
                        if let Some((ref mime, _)) = scaled {
                            insp.mime_type = mime.clone().into();
                        }
                        insp.kind = AttachmentInspectorKind::Image {
                            preview: preview.clone(),
                            animated,
                        };
                    }
                    for idx in this.draft_indices_with_attachments() {
                        let state = this.composer.drafts.get_mut(this.active, idx);
                        for att in &mut state.attachments {
                            if let AttachmentKind::HostHeld(host) = &mut att.kind
                                && host.id == attachment_id
                            {
                                att.preview = Some(preview.clone());
                                if thumb.is_some() {
                                    host.thumb = thumb.clone();
                                }
                                host.synced_image_update = true;
                                host.updating = false;
                                att.detail = host_attachment_detail(host, t);
                            }
                        }
                    }
                } else {
                    for idx in this.draft_indices_with_attachments() {
                        let state = this.composer.drafts.get_mut(this.active, idx);
                        for att in &mut state.attachments {
                            if let AttachmentKind::HostHeld(host) = &mut att.kind
                                && host.id == attachment_id
                            {
                                if thumb.is_some() {
                                    host.thumb = thumb.clone();
                                }
                                host.synced_image_update = true;
                                host.updating = false;
                                att.detail = host_attachment_detail(host, t);
                            }
                        }
                    }
                }
                if thumb.is_some() || scaled.is_some() {
                    let _ = this.request_live_attachment_update(
                        attachment_id.clone(),
                        thumb,
                        scaled,
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    /// Reconciles `attachments.held` replies and hydrates any unread host-held image inspector
    /// for the active composer session (both project and project-less scratch sessions).
    pub(crate) fn sync_live_attachments(&mut self, index: usize, cx: &mut Context<Self>) {
        if index != self.active || self.live.is_none() || !self.services_ready() {
            return;
        }
        let proj_idx = self.file_project_index();

        // 1. Consume any `attachments.held` reply stored by `files_live`.
        if let Some(proj_idx) = proj_idx {
            let held_reply = self
                .live_files
                .projects
                .get_mut(&proj_idx)
                .and_then(|ws| ws.last_held_attachments.take());
            if let Some(held_ids) = held_reply {
                self.on_live_attachments_held_result(Vec::new(), held_ids, cx);
            }
        }

        // 2. If a `files_live` inspector holds an image matching a `HostHeld` tile that still
        //    lacks a preview or needs thumbnail/scaling sync, hydrate and update it once.
        let pending_update = proj_idx.and_then(|p_idx| {
            self.live_files
                .projects
                .get(&p_idx)
                .and_then(|ws| ws.attachment_inspector.as_ref())
                .and_then(|insp| match &insp.kind {
                    AttachmentInspectorKind::Image { preview, animated } => Some((
                        insp.id.to_string(),
                        insp.mime_type.to_string(),
                        insp.size,
                        preview.clone(),
                        *animated,
                    )),
                    _ => None,
                })
        });
        if let Some((insp_id, mime, size, preview, animated)) = pending_update {
            let mut should_sync = false;
            let state = self.composer.drafts.get_mut(self.active, index);
            for att in &mut state.attachments {
                if let AttachmentKind::HostHeld(host) = &mut att.kind
                    && host.id == insp_id
                {
                    if att.preview.is_none() {
                        att.preview = Some(preview.clone());
                    }
                    if !host.updating
                        && !host.synced_image_update
                        && needs_host_image_update(
                            preview.bytes().as_ref(),
                            size,
                            animated,
                            host.thumb.is_some(),
                        )
                    {
                        should_sync = true;
                    }
                }
            }
            if should_sync {
                let already_in_flight = self
                    .composer
                    .attachment_sync
                    .pending
                    .values()
                    .any(|p| matches!(p, PendingAttachmentOp::Update { id } if id == &insp_id))
                    || proj_idx.is_some_and(|p_idx| {
                        self.live_files.projects.get(&p_idx).is_some_and(|ws| {
                            ws.ext_pending.values().any(|p| {
                                matches!(&p.action, ExtendedAction::AttachmentUpdate(id) if id == &insp_id)
                            })
                        })
                    });
                if !already_in_flight {
                    self.prepare_and_update_host_image(
                        insp_id,
                        preview.bytes().to_vec(),
                        mime,
                        size,
                        animated,
                        cx,
                    );
                }
            }
        }

        // 3. Verify any unverified `HostHeld` attachment IDs on this session via `attachments.held`.
        let has_unverified = self
            .composer
            .drafts
            .get(self.active, index)
            .is_some_and(|st| {
                st.attachments.iter().any(|att| {
                    matches!(
                        &att.kind,
                        AttachmentKind::HostHeld(host) if !host.held_verified && !host.gone
                    )
                })
            });
        if has_unverified {
            let all_live_ids: Vec<String> = self
                .composer
                .drafts
                .get(self.active, index)
                .into_iter()
                .flat_map(|st| st.attachments.iter())
                .filter_map(|att| match &att.kind {
                    AttachmentKind::HostHeld(host) if !host.gone => Some(host.id.clone()),
                    _ => None,
                })
                .collect();
            let already_in_flight = self
                .composer
                .attachment_sync
                .pending
                .values()
                .any(|p| matches!(p, PendingAttachmentOp::Held { .. }))
                || proj_idx.is_some_and(|p_idx| {
                    self.live_files.projects.get(&p_idx).is_some_and(|ws| {
                        ws.ext_pending
                            .values()
                            .any(|p| matches!(p.action, ExtendedAction::AttachmentHeld(_)))
                    })
                });
            if !all_live_ids.is_empty() && !already_in_flight {
                self.request_live_attachments_held(all_live_ids, cx);
            }
        }
    }

    /// Reconciles `attachments.held` results across all session drafts.
    pub(crate) fn on_live_attachments_held_result(
        &mut self,
        queried_ids: Vec<String>,
        held_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let queried: HashSet<&str> = queried_ids.iter().map(String::as_str).collect();
        let held: HashSet<&str> = held_ids.iter().map(String::as_str).collect();
        let t = self.theme;
        let mut changed = false;
        for idx in self.draft_indices_with_attachments() {
            let state = self.composer.drafts.get_mut(self.active, idx);
            if reconcile_held_list(&mut state.attachments, &queried, &held, t) {
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Applies an `attachments.update` reply from the host to matching draft tiles.
    pub(crate) fn apply_live_attachment_update(
        &mut self,
        reply: AttachmentUpdateReply,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let mut changed = false;
        for idx in self.draft_indices_with_attachments() {
            let state = self.composer.drafts.get_mut(self.active, idx);
            if apply_update_reply_to_list(&mut state.attachments, &reply, t) {
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Restores host-held attachments (for example from cross-device draft sync, returned drafts,
    /// or session restore) into session `id`, verifies held status via `attachments.held`, and
    /// reads any non-animated image lacking a thumbnail via `attachments.read`.
    pub(crate) fn restore_host_attachments(
        &mut self,
        id: usize,
        items: Vec<WireHostAttachment>,
        cx: &mut Context<Self>,
    ) -> usize {
        if self.live.is_none() || self.sessions.get(id).is_none_or(|s| s.archived) {
            return 0;
        }
        let t = self.theme;
        let mut added_ids = Vec::new();
        let mut images_needing_read = Vec::new();
        for wire in items {
            if !is_valid_attachment_id(&wire.id) || wire.name.trim().is_empty() {
                continue;
            }
            let current = &self.composer.drafts.get_mut(self.active, id).attachments;
            if current.len() >= ATTACHMENT_LIMIT {
                break;
            }
            if current.iter().any(
                |existing| matches!(&existing.kind, AttachmentKind::HostHeld(h) if h.id == wire.id),
            ) {
                continue;
            }
            let valid_thumb = wire.thumb.filter(|url| is_valid_thumb_data_url(url));
            let preview = valid_thumb
                .as_deref()
                .and_then(decode_thumb_data_url_preview);
            let needs_read =
                wire.kind == HostAttachmentType::Image && valid_thumb.is_none() && !wire.animated;
            let host = HostAttachment {
                id: wire.id.clone(),
                kind: wire.kind,
                mime_type: wire.mime_type,
                size: wire.size,
                thumb: valid_thumb,
                animated: wire.animated,
                gone: false,
                updating: false,
                held_verified: false,
                synced_image_update: false,
                selection: None,
            };
            let detail = host_attachment_detail(&host, t);
            let tile_id = self.composer.alloc_attachment_id();
            self.composer
                .drafts
                .get_mut(self.active, id)
                .attachments
                .push(Attachment {
                    id: tile_id,
                    name: wire.name,
                    detail,
                    kind: AttachmentKind::HostHeld(host),
                    preview,
                });
            if needs_read {
                images_needing_read.push(wire.id.clone());
            }
            added_ids.push(wire.id);
        }
        if !added_ids.is_empty() {
            if id == self.active {
                self.request_live_attachments_held(added_ids.clone(), cx);
                for img_id in images_needing_read {
                    self.request_live_attachment_read(img_id, cx);
                }
            }
            cx.notify();
        }
        added_ids.len()
    }

    pub(crate) fn active_attachment_inspector(
        &self,
    ) -> Option<(Option<usize>, &AttachmentInspector)> {
        if let Some((session_id, inspector)) = self.composer.attachment_sync.inspector.as_ref()
            && *session_id == self.active
        {
            return Some((None, inspector));
        }
        let index = self.file_project_index()?;
        let inspector = self
            .live_files
            .projects
            .get(&index)?
            .attachment_inspector
            .as_ref()?;
        Some((Some(index), inspector))
    }

    pub(crate) fn dismiss_attachment_inspector(
        &mut self,
        proj_idx: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        if self
            .composer
            .attachment_sync
            .inspector
            .as_ref()
            .is_some_and(|(sid, _)| *sid == self.active)
        {
            self.composer.attachment_sync.inspector = None;
            changed = true;
        }
        if let Some(index) = proj_idx
            && let Some(ws) = self.live_files.projects.get_mut(&index)
            && ws.attachment_inspector.take().is_some()
        {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }
}

pub(crate) fn inspector_label(kind: &AttachmentInspectorKind, t: Theme) -> &'static str {
    match kind {
        AttachmentInspectorKind::Image { .. } => t.tr("Image attachment", "图片附件"),
        AttachmentInspectorKind::Text { redacted: true, .. } => {
            t.tr("Text attachment (redacted)", "文本附件（已脱敏）")
        }
        AttachmentInspectorKind::Text { .. } => t.tr("Text attachment", "文本附件"),
        AttachmentInspectorKind::Binary => t.tr("Binary attachment", "二进制附件"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_theme() -> Theme {
        Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn validates_attachment_ids_and_thumb_data_urls() {
        assert!(is_valid_attachment_id("att_01J9Z3K4V5"));
        assert!(!is_valid_attachment_id(""));
        assert!(!is_valid_attachment_id("../escape"));
        assert!(is_valid_thumb_data_url(
            "data:image/png;base64,iVBORw0KGgo="
        ));
        assert!(!is_valid_thumb_data_url("javascript:alert(1)"));
        assert!(!is_valid_thumb_data_url(
            "data:image/svg+xml;base64,PHN2Zz4="
        ));
    }

    #[test]
    fn scales_oversized_static_image_and_produces_valid_thumb() {
        let img = image::DynamicImage::new_rgb8(2400, 1200);
        let mut raw = Vec::new();
        img.write_to(&mut Cursor::new(&mut raw), image::ImageFormat::Png)
            .unwrap();
        let scaled = scale_image_for_attachment(&raw, 1024 * 1024).expect("scaled");
        assert!(scaled.bytes.len() <= 1024 * 1024);
        assert!(matches!(scaled.mime_type, "image/jpeg" | "image/png"));
        assert_eq!(scaled.original_dimensions, (2400, 1200));
        assert_eq!(scaled.scaled_dimensions, Some((2000, 1000)));
        let thumb = scaled.thumb_data_url.expect("thumb");
        assert!(is_valid_thumb_data_url(&thumb));
        assert!(decode_thumb_data_url_preview(&thumb).is_some());
    }

    #[test]
    fn decodes_attachment_read_image_text_and_binary_wire_payloads() {
        let img = image::DynamicImage::new_rgb8(8, 6);
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let parsed_img = decode_attachment_read(json!({
            "kind": "image",
            "id": "att-img",
            "mimeType": "image/png",
            "size": png.len(),
            "data": encode_base64(&png),
            "animated": false
        }))
        .expect("image");
        assert_eq!(parsed_img.id.as_ref(), "att-img");
        match parsed_img.kind {
            AttachmentInspectorKind::Image { preview, animated } => {
                assert!(!animated);
                assert_eq!(preview.dimensions(), Some((8, 6)));
            }
            _ => panic!("expected image inspector"),
        }

        let txt = decode_attachment_read(json!({
            "kind": "text",
            "id": "att-1",
            "mimeType": "text/plain",
            "size": 12,
            "text": "hello world",
            "redacted": false
        }))
        .expect("text");
        assert_eq!(txt.id.as_ref(), "att-1");
        assert!(matches!(
            txt.kind,
            AttachmentInspectorKind::Text {
                redacted: false,
                ..
            }
        ));

        let bin = decode_attachment_read(json!({
            "kind": "binary",
            "id": "att-2",
            "mimeType": "application/octet-stream",
            "size": 512
        }))
        .expect("binary");
        assert!(matches!(bin.kind, AttachmentInspectorKind::Binary));
    }

    #[test]
    fn reconcile_held_and_update_reply_update_host_held_tiles() {
        let t = test_theme();
        let make_host_tile = |id: &str| Attachment {
            id: 1,
            name: "photo.png".into(),
            detail: "2 KB".into(),
            kind: AttachmentKind::HostHeld(HostAttachment {
                id: id.into(),
                kind: HostAttachmentType::Image,
                mime_type: Some("image/png".into()),
                size: Some(2048),
                thumb: None,
                animated: false,
                gone: false,
                updating: true,
                held_verified: false,
                synced_image_update: false,
                selection: None,
            }),
            preview: None,
        };
        let mut tiles = vec![make_host_tile("att-live"), make_host_tile("att-gone")];
        let queried: HashSet<&str> = ["att-live", "att-gone"].into_iter().collect();
        let held: HashSet<&str> = ["att-live"].into_iter().collect();
        assert!(reconcile_held_list(&mut tiles, &queried, &held, t));
        match &tiles[0].kind {
            AttachmentKind::HostHeld(h) => {
                assert!(!h.gone);
                assert!(h.held_verified);
            }
            _ => panic!("expected host held"),
        }
        match &tiles[1].kind {
            AttachmentKind::HostHeld(h) => {
                assert!(h.gone);
                assert!(h.held_verified);
            }
            _ => panic!("expected host held"),
        }
        assert_eq!(tiles[1].detail, "No longer available");

        let img = image::DynamicImage::new_rgb8(4, 4);
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let thumb = format!("data:image/png;base64,{}", encode_base64(&png));
        let reply = AttachmentUpdateReply {
            id: "att-live".into(),
            name: "photo.jpg".into(),
            mime_type: Some("image/jpeg".into()),
            size: Some(512),
            thumb: Some(thumb.clone()),
            animated: false,
        };
        assert!(apply_update_reply_to_list(&mut tiles, &reply, t));
        assert_eq!(tiles[0].name, "photo.jpg");
        assert!(tiles[0].preview.is_some());
        match &tiles[0].kind {
            AttachmentKind::HostHeld(h) => {
                assert!(!h.updating);
                assert_eq!(h.size, Some(512));
                assert_eq!(h.thumb.as_deref(), Some(thumb.as_str()));
            }
            _ => panic!("expected host held"),
        }
    }
}
