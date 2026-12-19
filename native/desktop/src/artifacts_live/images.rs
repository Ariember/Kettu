//! Bounded, off-UI-thread native image loading and caching for live artifacts.
//! Validates image paths, byte caps, pixel/dimension limits, and stale request tokens
//! before handing decoded images to GPUI or the fullscreen image lightbox.
use std::{collections::HashMap, sync::Arc};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench, artifacts_live::artifact_error_label, base64::decode_base64,
    composer::ImagePreview,
};

pub(crate) const MAX_ARTIFACT_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_ARTIFACT_IMAGE_DIMENSION: u32 = 8_192;
pub(crate) const MAX_ARTIFACT_IMAGE_PIXELS: u64 = 16_777_216;
pub(crate) const MAX_CACHED_IMAGES: usize = 16;

/// Matches artifact image files under `images/` with static raster formats.
pub(crate) fn is_artifact_image_path(path: &str) -> bool {
    if !path.starts_with("images/")
        || path.len() <= "images/".len()
        || path.len() > 260
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return false;
    }
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif"
    )
}

pub(crate) fn image_dims_within_limit(width: u32, height: u32) -> bool {
    width >= 1
        && height >= 1
        && width <= MAX_ARTIFACT_IMAGE_DIMENSION
        && height <= MAX_ARTIFACT_IMAGE_DIMENSION
        && u64::from(width) * u64::from(height) <= MAX_ARTIFACT_IMAGE_PIXELS
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImageEntry {
    Loading,
    Ready(ImagePreview),
    TooLarge {
        size: u64,
        max_bytes: u64,
        dimensions: Option<(u32, u32)>,
    },
    Animated {
        size: u64,
        dimensions: Option<(u32, u32)>,
    },
    Unsupported {
        size: u64,
    },
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingImage {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) path: String,
}

#[derive(Default)]
pub(crate) struct ImageCache {
    pub(crate) artifact_id: Option<String>,
    pub(crate) version: u64,
    pub(crate) generation: u64,
    entries: HashMap<String, ImageEntry>,
    order: Vec<String>,
    in_flight: HashMap<u32, PendingImage>,
}

impl ImageCache {
    pub(crate) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.artifact_id = None;
        self.version = 0;
        self.entries.clear();
        self.order.clear();
        self.in_flight.clear();
    }

    pub(crate) fn reset_for(&mut self, artifact_id: &str, version: u64) {
        if self.artifact_id.as_deref() == Some(artifact_id) && self.version == version {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.artifact_id = Some(artifact_id.to_owned());
        self.version = version;
        self.entries.clear();
        self.order.clear();
        self.in_flight.clear();
    }

    pub(crate) fn entry(&self, path: &str) -> Option<&ImageEntry> {
        self.entries.get(path)
    }

    pub(crate) fn matches_token(&self, token: u32) -> bool {
        token != 0 && self.in_flight.contains_key(&token)
    }

    pub(crate) fn insert(&mut self, path: String, entry: ImageEntry) {
        if !self.entries.contains_key(&path) {
            while self.order.len() >= MAX_CACHED_IMAGES {
                let oldest = self.order.remove(0);
                self.entries.remove(&oldest);
            }
            self.order.push(path.clone());
        }
        self.entries.insert(path, entry);
    }

    pub(crate) fn remove(&mut self, path: &str) {
        self.entries.remove(path);
        self.order.retain(|p| p != path);
    }

    pub(crate) fn take_pending(&mut self, token: u32) -> Option<PendingImage> {
        self.in_flight.remove(&token)
    }

    pub(crate) fn track_pending(&mut self, pending: PendingImage) {
        self.in_flight.insert(pending.token, pending);
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum WireImagePayload {
    Ready {
        id: String,
        version: u64,
        path: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
        size: usize,
        width: u32,
        height: u32,
        base64: String,
    },
    TooLarge {
        id: String,
        version: u64,
        path: String,
        size: u64,
        #[serde(rename = "maxBytes")]
        max_bytes: u64,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
    },
    Animated {
        id: String,
        version: u64,
        path: String,
        size: u64,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
    },
    Unsupported {
        id: String,
        version: u64,
        path: String,
        size: u64,
    },
}

pub(crate) enum ParsedImageOutcome {
    DecodeReady {
        mime_type: String,
        size: usize,
        dimensions: (u32, u32),
        base64: String,
    },
    Immediate(ImageEntry),
}

fn mime_matches_extension(mime_type: &str, ext: &str) -> bool {
    match mime_type {
        "image/png" => ext.eq_ignore_ascii_case("png"),
        "image/jpeg" => ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"),
        "image/gif" => ext.eq_ignore_ascii_case("gif"),
        _ => false,
    }
}

pub(crate) fn decode_ready_image(
    mime_type: &str,
    size: usize,
    expected_dims: (u32, u32),
    base64: &str,
) -> ImageEntry {
    if size == 0 || size > MAX_ARTIFACT_IMAGE_BYTES {
        return ImageEntry::TooLarge {
            size: size as u64,
            max_bytes: MAX_ARTIFACT_IMAGE_BYTES as u64,
            dimensions: Some(expected_dims),
        };
    }
    if !image_dims_within_limit(expected_dims.0, expected_dims.1) {
        return ImageEntry::TooLarge {
            size: size as u64,
            max_bytes: MAX_ARTIFACT_IMAGE_BYTES as u64,
            dimensions: Some(expected_dims),
        };
    }
    let Some(bytes) = decode_base64(base64, MAX_ARTIFACT_IMAGE_BYTES) else {
        return ImageEntry::Error("invalid_response".into());
    };
    if bytes.len() != size {
        return ImageEntry::Error("invalid_response".into());
    }
    let Some(preview) = ImagePreview::from_bytes(Arc::from(bytes)) else {
        return ImageEntry::Unsupported { size: size as u64 };
    };
    if !mime_matches_extension(mime_type, preview.extension()) {
        return ImageEntry::Unsupported { size: size as u64 };
    }
    let Some((w, h)) = preview.dimensions() else {
        return ImageEntry::Unsupported { size: size as u64 };
    };
    if !image_dims_within_limit(w, h) {
        return ImageEntry::TooLarge {
            size: size as u64,
            max_bytes: MAX_ARTIFACT_IMAGE_BYTES as u64,
            dimensions: Some((w, h)),
        };
    }
    ImageEntry::Ready(preview)
}

pub(crate) fn parse_image_response(
    pending: &PendingImage,
    result: Result<Value, String>,
) -> ParsedImageOutcome {
    let value = match result {
        Ok(v) => v,
        Err(code) => return ParsedImageOutcome::Immediate(ImageEntry::Error(code)),
    };
    let Ok(payload) = serde_json::from_value::<WireImagePayload>(value) else {
        return ParsedImageOutcome::Immediate(ImageEntry::Error("invalid_response".into()));
    };
    match payload {
        WireImagePayload::Ready {
            id,
            version,
            path,
            mime_type,
            size,
            width,
            height,
            base64,
        } => {
            if id != pending.artifact_id || version != pending.version || path != pending.path {
                return ParsedImageOutcome::Immediate(ImageEntry::Error("invalid_response".into()));
            }
            if size == 0
                || size > MAX_ARTIFACT_IMAGE_BYTES
                || !image_dims_within_limit(width, height)
            {
                return ParsedImageOutcome::Immediate(ImageEntry::TooLarge {
                    size: size as u64,
                    max_bytes: MAX_ARTIFACT_IMAGE_BYTES as u64,
                    dimensions: Some((width, height)),
                });
            }
            ParsedImageOutcome::DecodeReady {
                mime_type,
                size,
                dimensions: (width, height),
                base64,
            }
        }
        WireImagePayload::TooLarge {
            id,
            version,
            path,
            size,
            max_bytes,
            width,
            height,
        } => {
            if id != pending.artifact_id || version != pending.version || path != pending.path {
                return ParsedImageOutcome::Immediate(ImageEntry::Error("invalid_response".into()));
            }
            ParsedImageOutcome::Immediate(ImageEntry::TooLarge {
                size,
                max_bytes,
                dimensions: width.zip(height).filter(|&(w, h)| w > 0 && h > 0),
            })
        }
        WireImagePayload::Animated {
            id,
            version,
            path,
            size,
            width,
            height,
        } => {
            if id != pending.artifact_id || version != pending.version || path != pending.path {
                return ParsedImageOutcome::Immediate(ImageEntry::Error("invalid_response".into()));
            }
            ParsedImageOutcome::Immediate(ImageEntry::Animated {
                size,
                dimensions: width.zip(height).filter(|&(w, h)| w > 0 && h > 0),
            })
        }
        WireImagePayload::Unsupported {
            id,
            version,
            path,
            size,
        } => {
            if id != pending.artifact_id || version != pending.version || path != pending.path {
                return ParsedImageOutcome::Immediate(ImageEntry::Error("invalid_response".into()));
            }
            ParsedImageOutcome::Immediate(ImageEntry::Unsupported { size })
        }
    }
}

impl Workbench {
    pub(crate) fn request_live_artifact_image(&mut self, path: String, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() || !is_artifact_image_path(&path) {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if !detail.files.iter().any(|f| f.path == path) {
            return;
        }
        let artifact_id = detail.summary.id.clone();
        let version = detail.version;
        self.live_artifacts.images.reset_for(&artifact_id, version);
        if matches!(
            self.live_artifacts.images.entry(&path),
            Some(ImageEntry::Loading | ImageEntry::Ready(_))
        ) {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "image",
                "id": artifact_id,
                "version": version,
                "path": path,
            }),
            cx,
        ) {
            self.live_artifacts
                .images
                .insert(path.clone(), ImageEntry::Loading);
            self.live_artifacts.images.track_pending(PendingImage {
                token,
                row_id,
                artifact_id,
                version,
                path,
            });
            cx.notify();
        }
    }

    pub(crate) fn retry_live_artifact_image(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(detail) = self.live_artifacts.detail.as_ref() {
            self.live_artifacts
                .images
                .reset_for(&detail.summary.id, detail.version);
            self.live_artifacts.images.remove(&path);
        }
        self.request_live_artifact_image(path, cx);
    }

    pub(crate) fn open_live_artifact_image_lightbox(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ImageEntry::Ready(preview)) = self.live_artifacts.images.entry(path).cloned()
        else {
            return;
        };
        let name = path
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(path)
            .to_owned();
        self.open_image_lightbox(name, preview, window, cx);
    }

    pub(crate) fn handle_live_image_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.live_artifacts.images.take_pending(token) else {
            return;
        };
        let target_current = id == pending.row_id
            && self.active == pending.row_id
            && self.page == Page::Artifacts
            && self.live_artifacts.images.artifact_id.as_deref()
                == Some(pending.artifact_id.as_str())
            && self.live_artifacts.images.version == pending.version
            && self.live_artifacts.detail.as_ref().is_some_and(|d| {
                d.summary.id == pending.artifact_id && d.version == pending.version
            });
        if !target_current {
            return;
        }
        let outcome = parse_image_response(&pending, result);
        match outcome {
            ParsedImageOutcome::Immediate(entry) => {
                self.live_artifacts.images.insert(pending.path, entry);
                cx.notify();
            }
            ParsedImageOutcome::DecodeReady {
                mime_type,
                size,
                dimensions,
                base64,
            } => {
                let expected_gen = self.live_artifacts.images.generation;
                let expected_row = pending.row_id;
                let expected_id = pending.artifact_id;
                let expected_ver = pending.version;
                let path = pending.path;
                cx.spawn(async move |this, cx| {
                    let decoded =
                        cx.background_executor()
                            .spawn(async move {
                                decode_ready_image(&mime_type, size, dimensions, &base64)
                            })
                            .await;
                    let _ = this.update(cx, |app, cx| {
                        let still_current = app.active == expected_row
                            && app.page == Page::Artifacts
                            && app.live_artifacts.images.generation == expected_gen
                            && app.live_artifacts.images.artifact_id.as_deref()
                                == Some(expected_id.as_str())
                            && app.live_artifacts.images.version == expected_ver;
                        if !still_current {
                            return;
                        }
                        app.live_artifacts.images.insert(path, decoded);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub(crate) fn image_entry_error_label(&self, code: &str) -> &'static str {
        artifact_error_label(code, self.theme)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png_base64(width: u32, height: u32) -> (usize, String) {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13_u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        png.extend_from_slice(&0_u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&0_u32.to_be_bytes());
        let len = png.len();
        (len, encode_base64_for_test(&png))
    }

    fn encode_base64_for_test(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0];
            let b1 = *chunk.get(1).unwrap_or(&0);
            let b2 = *chunk.get(2).unwrap_or(&0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn image_path_validator_allows_only_static_images_folder() {
        assert!(is_artifact_image_path("images/chart.png"));
        assert!(is_artifact_image_path("images/nested/photo.JPEG"));
        assert!(is_artifact_image_path("images/anim.gif"));
        assert!(!is_artifact_image_path("images/vector.svg"));
        assert!(!is_artifact_image_path("document.md"));
        assert!(!is_artifact_image_path("images/../escape.png"));
        assert!(!is_artifact_image_path("images\\win.png"));
    }

    #[test]
    fn decode_ready_image_accepts_valid_small_png_and_rejects_oversized_pixels() {
        let (size, b64) = sample_png_base64(32, 24);
        let ready = decode_ready_image("image/png", size, (32, 24), &b64);
        assert!(matches!(ready, ImageEntry::Ready(ref p) if p.dimensions() == Some((32, 24))));

        // Spoofed header claiming 5000x5000 (25M pixels > 16.77M limit) must be rejected.
        let (huge_size, huge_b64) = sample_png_base64(5000, 5000);
        let rejected = decode_ready_image("image/png", huge_size, (32, 24), &huge_b64);
        assert!(matches!(
            rejected,
            ImageEntry::TooLarge {
                dimensions: Some((5000, 5000)),
                ..
            }
        ));

        // Mismatched MIME vs actual PNG bytes must be rejected as Unsupported.
        let mismatch = decode_ready_image("image/jpeg", size, (32, 24), &b64);
        assert!(matches!(mismatch, ImageEntry::Unsupported { .. }));
    }

    #[test]
    fn parse_image_response_handles_animated_and_rejects_mismatched_target() {
        let pending = PendingImage {
            token: 7,
            row_id: 0,
            artifact_id: "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3".into(),
            version: 2,
            path: "images/chart.png".into(),
        };
        let animated = parse_image_response(
            &pending,
            Ok(json!({
                "status": "animated",
                "id": pending.artifact_id,
                "version": 2,
                "path": "images/chart.png",
                "size": 1200,
                "width": 64,
                "height": 64
            })),
        );
        assert!(matches!(
            animated,
            ParsedImageOutcome::Immediate(ImageEntry::Animated {
                dimensions: Some((64, 64)),
                ..
            })
        ));

        let wrong_path = parse_image_response(
            &pending,
            Ok(json!({
                "status": "too_large",
                "id": pending.artifact_id,
                "version": 2,
                "path": "images/other.png",
                "size": 9999999,
                "maxBytes": 4194304
            })),
        );
        assert!(matches!(
            wrong_path,
            ParsedImageOutcome::Immediate(ImageEntry::Error(code)) if code == "invalid_response"
        ));
    }

    #[test]
    fn image_cache_evicts_oldest_and_resets_generation_on_version_change() {
        let mut cache = ImageCache::default();
        cache.reset_for("art_1", 1);
        let gen1 = cache.generation;
        for i in 0..=MAX_CACHED_IMAGES {
            cache.insert(format!("images/p{i}.png"), ImageEntry::Loading);
        }
        assert!(cache.entry("images/p0.png").is_none());
        assert!(
            cache
                .entry(&format!("images/p{MAX_CACHED_IMAGES}.png"))
                .is_some()
        );

        cache.reset_for("art_1", 2);
        assert_ne!(cache.generation, gen1);
        assert!(
            cache
                .entry(&format!("images/p{MAX_CACHED_IMAGES}.png"))
                .is_none()
        );
    }
}
