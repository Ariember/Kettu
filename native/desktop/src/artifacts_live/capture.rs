//! Single-page PNG export (`artifact:png`) and page screenshot capture (`artifact:page-image`)
//! backed by isolated Windows offscreen WebView2 rendering (`frame_window::capture_png`).
use std::{
    io,
    path::{Component, Path, PathBuf},
};

use gpui::{ClipboardItem, Context};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    artifacts_live::{
        artifact_error_label,
        export::{ExportSaveError, export_save_error_label},
        frame_window::{self, CapturedPng},
    },
    base64::encode_base64,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CapturePurpose {
    SavePng,
    PageImage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingCapture {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) generation: u64,
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) purpose: CapturePurpose,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct CapturedPageImage {
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) path: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) png_bytes: Vec<u8>,
    pub(crate) data_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreparedCapturePayload {
    id: String,
    version: u64,
    path: String,
    title: String,
    width: u32,
    height: u32,
    document: String,
}

const WINDOWS_RESERVED_STEMS: &[&str] = &[
    "CON", "AUX", "NUL", "PRN", "CLOCK$", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn is_windows_reserved(stem: &str) -> bool {
    let head = stem.split('.').next().unwrap_or_default();
    WINDOWS_RESERVED_STEMS
        .iter()
        .any(|reserved| head.eq_ignore_ascii_case(reserved))
}

pub(crate) fn safe_png_filename(raw_title: &str) -> String {
    let stripped = raw_title
        .strip_suffix(".png")
        .or_else(|| raw_title.strip_suffix(".PNG"))
        .unwrap_or(raw_title);
    let clean: String = stripped
        .chars()
        .take(76)
        .filter(|c| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c))
        .collect();
    let stem = clean.trim_matches(['.', ' ']);
    if stem.is_empty() || is_windows_reserved(stem) {
        "Artifact.png".to_owned()
    } else {
        format!("{stem}.png")
    }
}

pub(crate) fn validate_png_destination(path: &Path) -> Result<PathBuf, ExportSaveError> {
    if !path.is_absolute() {
        return Err(ExportSaveError::InvalidDestination);
    }
    let Some(full_str) = path.to_str() else {
        return Err(ExportSaveError::InvalidDestination);
    };
    if full_str.is_empty() || full_str.chars().any(char::is_control) {
        return Err(ExportSaveError::InvalidDestination);
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ExportSaveError::InvalidDestination);
    }
    let Some(parent) = path.parent() else {
        return Err(ExportSaveError::InvalidDestination);
    };
    if !parent.is_dir() {
        return Err(ExportSaveError::InvalidDestination);
    }
    let Some(raw_name) = path.file_name().and_then(|n| n.to_str()) else {
        return Err(ExportSaveError::InvalidDestination);
    };
    if raw_name.is_empty()
        || raw_name.contains(':')
        || raw_name.contains('/')
        || raw_name.contains('\\')
        || raw_name.ends_with('.')
        || raw_name.ends_with(' ')
    {
        return Err(ExportSaveError::InvalidDestination);
    }
    let final_path = match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            if !ext.eq_ignore_ascii_case("png") {
                return Err(ExportSaveError::RejectedExtension);
            }
            path.to_path_buf()
        }
        None => {
            if is_windows_reserved(raw_name) {
                return Err(ExportSaveError::InvalidDestination);
            }
            parent.join(format!("{raw_name}.png"))
        }
    };
    let Some(stem) = final_path.file_stem().and_then(|s| s.to_str()) else {
        return Err(ExportSaveError::InvalidDestination);
    };
    if stem.trim_matches(['.', ' ']).is_empty() || is_windows_reserved(stem) {
        return Err(ExportSaveError::InvalidDestination);
    }
    Ok(final_path)
}

pub(crate) fn save_captured_png(
    path: &Path,
    captured: &CapturedPng,
) -> Result<PathBuf, ExportSaveError> {
    if frame_window::protocol::parse_png_dimensions(&captured.png_bytes).is_none() {
        return Err(ExportSaveError::DecodeFailed);
    }
    let dest = validate_png_destination(path)?;
    crate::export::save_bytes(&dest, &captured.png_bytes).map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            ExportSaveError::AlreadyExists
        } else {
            ExportSaveError::Io
        }
    })?;
    Ok(dest)
}

impl Workbench {
    /// Exports one page of the currently selected artifact to a PNG file (`artifact:png`).
    pub(crate) fn request_live_artifact_png_export(
        &mut self,
        path_override: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.begin_live_artifact_capture(CapturePurpose::SavePng, path_override, cx);
    }

    /// Captures one page of the currently selected artifact as a PNG image (`artifact:page-image`),
    /// copying the PNG data URL and storing `last_captured_image` for composer/agent reuse.
    pub(crate) fn capture_live_artifact_page_image(
        &mut self,
        path_override: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.begin_live_artifact_capture(CapturePurpose::PageImage, path_override, cx);
    }

    /// Consumes the most recent captured artifact page PNG for composer/agent attachment.
    /// Public handoff entry point for composer attachment wiring (remove `allow` once wired).
    #[allow(dead_code)]
    pub(crate) fn take_last_captured_page_image(&mut self) -> Option<CapturedPageImage> {
        self.live_artifacts.last_captured_image.take()
    }

    fn begin_live_artifact_capture(
        &mut self,
        purpose: CapturePurpose,
        path_override: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.capture_in_flight.is_some()
        {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() {
            return;
        }
        if !frame_window::supports_native_frame_window() {
            self.live_artifacts.export_notice = None;
            self.live_artifacts.export_error = Some(
                self.theme
                    .tr(
                        "Offscreen PNG capture requires the Windows WebView2 runtime and is not yet available on macOS/Linux.",
                        "离线 PNG 截图导出依赖 Windows WebView2，当前 macOS/Linux 平台暂不支持。",
                    )
                    .to_owned(),
            );
            cx.notify();
            return;
        }

        let artifact_id = detail.summary.id.clone();
        let version = detail.version;
        let row_id = self.active;
        let generation = self.live_artifacts.capture_generation.wrapping_add(1);
        self.live_artifacts.capture_generation = generation;

        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("prepareCapture"));
        payload.insert("id".into(), json!(artifact_id));
        payload.insert("version".into(), json!(version));
        payload.insert(
            "theme".into(),
            json!(if self.theme.dark { "dark" } else { "light" }),
        );
        payload.insert(
            "locale".into(),
            json!(if self.theme.zh { "zh" } else { "en" }),
        );
        if let Some(p) = path_override.filter(|s| !s.trim().is_empty()) {
            payload.insert("path".into(), json!(p));
        }

        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(payload), cx) {
            self.live_artifacts.capture_in_flight = Some(PendingCapture {
                token,
                row_id,
                generation,
                artifact_id,
                version,
                purpose,
            });
            self.live_artifacts.export_error = None;
            self.live_artifacts.export_notice = None;
            cx.notify();
        }
    }

    pub(crate) fn handle_live_artifact_capture_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self
            .live_artifacts
            .capture_in_flight
            .take_if(|p| p.row_id == id && p.token == token)
        else {
            return false;
        };

        let t = self.theme;
        if pending.generation != self.live_artifacts.capture_generation
            || self.active != pending.row_id
            || self.page != Page::Artifacts
        {
            return true;
        }

        let prepared = match result.and_then(|v| {
            serde_json::from_value::<PreparedCapturePayload>(v)
                .map_err(|_| "invalid_response".to_owned())
        }) {
            Ok(p) if p.id == pending.artifact_id && p.version == pending.version => p,
            Ok(_) => {
                self.live_artifacts.export_error =
                    Some(artifact_error_label("invalid_response", t).to_owned());
                cx.notify();
                return true;
            }
            Err(code) => {
                self.live_artifacts.export_error = Some(artifact_error_label(&code, t).to_owned());
                cx.notify();
                return true;
            }
        };

        let zh = t.zh;
        let expected_gen = pending.generation;
        let expected_row = pending.row_id;
        let expected_id = pending.artifact_id.clone();
        let expected_ver = pending.version;
        let purpose = pending.purpose;
        let doc = prepared.document;
        let width = prepared.width;
        let height = prepared.height;
        let title = prepared.title;
        let path = prepared.path;

        cx.spawn(async move |this, cx| {
            let rendered = cx
                .background_executor()
                .spawn(async move { frame_window::capture_png(doc, width, height, zh) })
                .await;

            match rendered {
                Err(code) => {
                    let _ = this.update(cx, |app, cx| {
                        if app.live_artifacts.capture_generation == expected_gen
                            && app.active == expected_row
                        {
                            app.live_artifacts.export_notice = None;
                            app.live_artifacts.export_error =
                                Some(artifact_error_label(code, app.theme).to_owned());
                            cx.notify();
                        }
                    });
                }
                Ok(captured) => match purpose {
                    CapturePurpose::PageImage => {
                        let data_url = format!(
                            "data:image/png;base64,{}",
                            encode_base64(&captured.png_bytes)
                        );
                        let w = captured.width;
                        let h = captured.height;
                        let image = CapturedPageImage {
                            artifact_id: expected_id,
                            version: expected_ver,
                            path,
                            width: w,
                            height: h,
                            png_bytes: captured.png_bytes,
                            data_url: data_url.clone(),
                        };
                        let _ = this.update(cx, |app, cx| {
                            if app.live_artifacts.capture_generation != expected_gen
                                || app.active != expected_row
                            {
                                return;
                            }
                            cx.write_to_clipboard(ClipboardItem::new_string(data_url));
                            app.live_artifacts.last_captured_image = Some(image);
                            app.live_artifacts.export_error = None;
                            app.live_artifacts.export_notice = Some(if app.theme.zh {
                                format!("已截取页面 PNG（{w}×{h}）并复制为图片数据链接。")
                            } else {
                                format!("Captured page PNG ({w}×{h}) and copied image data URL.")
                            });
                            cx.notify();
                        });
                    }
                    CapturePurpose::SavePng => {
                        let suggested = safe_png_filename(&title);
                        let dir = std::env::home_dir()
                            .or_else(|| std::env::current_dir().ok())
                            .unwrap_or_else(|| PathBuf::from("."));
                        let dialog = this
                            .update(cx, |app, cx| {
                                if app.live_artifacts.capture_generation != expected_gen
                                    || app.active != expected_row
                                {
                                    return None;
                                }
                                Some(cx.prompt_for_new_path(&dir, Some(&suggested)))
                            })
                            .ok()
                            .flatten();
                        let Some(dialog) = dialog else {
                            return;
                        };
                        let chosen = match dialog.await {
                            Ok(Ok(Some(p))) => p,
                            Ok(Ok(None)) => return,
                            _ => {
                                let _ = this.update(cx, |app, cx| {
                                    if app.live_artifacts.capture_generation == expected_gen
                                        && app.active == expected_row
                                    {
                                        app.live_artifacts.export_error = Some(
                                            app.theme
                                                .tr(
                                                    "Could not open the Save dialog.",
                                                    "无法打开系统保存对话框。",
                                                )
                                                .to_owned(),
                                        );
                                        cx.notify();
                                    }
                                });
                                return;
                            }
                        };
                        let saved = cx
                            .background_executor()
                            .spawn(async move { save_captured_png(&chosen, &captured) })
                            .await;
                        let _ = this.update(cx, |app, cx| {
                            if app.live_artifacts.capture_generation != expected_gen
                                || app.active != expected_row
                            {
                                return;
                            }
                            match saved {
                                Ok(dest) => {
                                    let name = dest
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(&suggested);
                                    app.live_artifacts.export_error = None;
                                    app.live_artifacts.export_notice = Some(if app.theme.zh {
                                        format!("已导出 PNG 图片：{name}")
                                    } else {
                                        format!("Exported PNG image: {name}")
                                    });
                                }
                                Err(err) => {
                                    app.live_artifacts.export_notice = None;
                                    app.live_artifacts.export_error =
                                        Some(export_save_error_label(
                                            err,
                                            super::export::ExportFormat::Png,
                                            app.theme,
                                        ));
                                }
                            }
                            cx.notify();
                        });
                    }
                },
            }
        })
        .detach();

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base64::decode_base64;

    #[test]
    fn validates_png_destination_and_writes_atomically() {
        let dir =
            std::env::temp_dir().join(format!("kettu-art-png-capture-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dest = dir.join("slide.png");
        let _ = std::fs::remove_file(&dest);

        assert_eq!(
            validate_png_destination(&dir.join("bad.exe")),
            Err(ExportSaveError::RejectedExtension)
        );
        assert_eq!(
            validate_png_destination(&dir.join("CON.png")),
            Err(ExportSaveError::InvalidDestination)
        );
        assert_eq!(
            validate_png_destination(&dir.join("shot")).unwrap(),
            dir.join("shot.png")
        );
        assert_eq!(safe_png_filename("Q4: Chart/1"), "Q4 Chart1.png");
        assert_eq!(safe_png_filename("CON"), "Artifact.png");

        let tiny_png = decode_base64(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
            1024,
        )
        .unwrap();
        let captured = CapturedPng {
            png_bytes: tiny_png.clone(),
            width: 1,
            height: 1,
        };
        assert_eq!(save_captured_png(&dest, &captured).unwrap(), dest);
        assert_eq!(std::fs::read(&dest).unwrap(), tiny_png);
        assert_eq!(
            save_captured_png(&dest, &captured),
            Err(ExportSaveError::AlreadyExists)
        );
        assert_eq!(
            save_captured_png(
                &dir.join("corrupt.png"),
                &CapturedPng {
                    png_bytes: b"not-a-png".to_vec(),
                    width: 1,
                    height: 1,
                }
            ),
            Err(ExportSaveError::DecodeFailed)
        );

        let _ = std::fs::remove_file(&dest);
        let _ = std::fs::remove_dir(&dir);
    }
}
