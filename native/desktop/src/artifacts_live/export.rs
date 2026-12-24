//! Single-file and multi-file artifact export over `artifacts.export` and `artifacts.file`,
//! background base64 decoding, strict destination validation, and atomic no-overwrite disk writes.
use std::{
    collections::HashSet,
    io,
    path::{Component, Path, PathBuf},
};

use gpui::{ClipboardItem, Context, PathPromptOptions, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Page, Workbench,
    artifacts_live::{
        ArtifactContent, LiveKind, artifact_error_label, format_bytes_short, frame_window,
    },
    base64::decode_base64,
    market_live::slots::Entry as SlotEntry,
    ui::Theme,
};

pub(crate) const MAX_ARTIFACT_EXPORT_BYTES: usize = 6 * 1024 * 1024;
pub(crate) const MAX_ARTIFACT_BUNDLE_BYTES: usize = 24 * 1024 * 1024;
pub(crate) const MAX_ARTIFACT_BUNDLE_FILES: usize = 128;

const EXECUTABLE_EXTENSIONS: &[&str] = &[
    "app", "bash", "bat", "cjs", "cmd", "com", "command", "cpl", "dll", "dmg", "exe", "hta", "htm",
    "html", "inf", "jar", "js", "jse", "lnk", "mjs", "msi", "msp", "php", "pif", "pkg", "pl",
    "ps1", "py", "rb", "reg", "scr", "sh", "svg", "url", "vbe", "vbs", "wsf", "wsh", "zsh",
];

const WINDOWS_RESERVED_STEMS: &[&str] = &[
    "CON", "AUX", "NUL", "PRN", "CLOCK$", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ExportFormat {
    Docx,
    Md,
    Pptx,
    Xlsx,
    Csv,
    Svg,
    Mmd,
    Html,
    Png,
    PageImage,
}

impl ExportFormat {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Md => "md",
            Self::Pptx => "pptx",
            Self::Xlsx => "xlsx",
            Self::Csv => "csv",
            Self::Svg => "svg",
            Self::Mmd => "mmd",
            Self::Html => "html",
            Self::Png | Self::PageImage => "png",
        }
    }

    pub(crate) fn button_label(self, t: Theme) -> &'static str {
        match self {
            Self::Docx => t.tr("Word (.docx)", "导出 Word (.docx)"),
            Self::Md => t.tr("Markdown (.md)", "导出 Markdown (.md)"),
            Self::Pptx => t.tr("PowerPoint (.pptx)", "导出 PPT (.pptx)"),
            Self::Xlsx => t.tr("Excel (.xlsx)", "导出 Excel (.xlsx)"),
            Self::Csv => t.tr("CSV (.csv)", "导出 CSV (.csv)"),
            Self::Svg => t.tr("Export SVG", "导出 SVG"),
            Self::Mmd => t.tr("Mermaid (.mmd)", "导出 Mermaid (.mmd)"),
            Self::Html => t.tr("Export HTML", "导出 HTML"),
            Self::Png => t.tr("Export PNG (.png)", "导出图片 (.png)"),
            Self::PageImage => t.tr("Copy screenshot", "复制页面截图"),
        }
    }

    pub(crate) fn for_kind(kind: LiveKind) -> &'static [Self] {
        let can_capture = frame_window::supports_native_frame_window();
        match kind {
            LiveKind::Document => &[Self::Docx, Self::Md],
            LiveKind::Slides => {
                if can_capture {
                    &[Self::Pptx, Self::Png]
                } else {
                    &[Self::Pptx]
                }
            }
            LiveKind::Diagram => &[Self::Svg, Self::Mmd],
            LiveKind::Sheet => &[Self::Xlsx, Self::Csv],
            LiveKind::Canvas | LiveKind::Web => {
                if can_capture {
                    &[Self::Html, Self::Png, Self::PageImage]
                } else {
                    &[Self::Html]
                }
            }
        }
    }

    pub(crate) fn requires_non_empty(self) -> bool {
        matches!(self, Self::Docx | Self::Pptx | Self::Xlsx | Self::Png)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingExport {
    pub(crate) token: u32,
    pub(crate) row_id: usize,
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) format: ExportFormat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadyExport {
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) format: ExportFormat,
    pub(crate) suggested_name: String,
    pub(crate) size: usize,
    pub(crate) base64: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ExportBundleFile {
    pub(crate) path: String,
    pub(crate) size: usize,
    pub(crate) base64: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadyBundleExport {
    pub(crate) artifact_id: String,
    pub(crate) version: u64,
    pub(crate) format: ExportFormat,
    pub(crate) suggested_folder: String,
    pub(crate) total_size: usize,
    pub(crate) files: Vec<ExportBundleFile>,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum ExportPayload {
    Ready {
        id: String,
        version: u64,
        format: ExportFormat,
        #[serde(rename = "suggestedName")]
        suggested_name: String,
        extension: ExportFormat,
        size: usize,
        base64: String,
    },
    ReadyBundle {
        id: String,
        version: u64,
        format: ExportFormat,
        #[serde(rename = "suggestedFolder")]
        suggested_folder: String,
        #[serde(rename = "totalSize")]
        total_size: usize,
        files: Vec<ExportBundleFile>,
    },
    TooLarge {
        id: String,
        version: u64,
        format: ExportFormat,
        size: u64,
        #[serde(rename = "maxBytes")]
        max_bytes: u64,
    },
    MultiFile {
        id: String,
        version: u64,
        format: ExportFormat,
        #[serde(rename = "fileCount")]
        file_count: usize,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ExportOutcome {
    Ready(ReadyExport),
    ReadyBundle(ReadyBundleExport),
    TooLarge {
        size: u64,
        max_bytes: u64,
    },
    MultiFile {
        format: ExportFormat,
        file_count: usize,
    },
    Error(String),
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportSaveError {
    AlreadyExists,
    InvalidDestination,
    RejectedExtension,
    DecodeFailed,
    Io,
}

pub(crate) fn parse_export_response(
    pending: &PendingExport,
    result: Result<Value, String>,
) -> ExportOutcome {
    let value = match result {
        Ok(v) => v,
        Err(code) => return ExportOutcome::Error(code),
    };
    let Ok(payload) = serde_json::from_value::<ExportPayload>(value) else {
        return ExportOutcome::Error("invalid_response".into());
    };
    match payload {
        ExportPayload::Ready {
            id,
            version,
            format,
            suggested_name,
            extension,
            size,
            base64,
        } => {
            if id != pending.artifact_id
                || version != pending.version
                || format != pending.format
                || extension != pending.format
                || size > MAX_ARTIFACT_EXPORT_BYTES
                || (format.requires_non_empty() && size == 0)
            {
                return ExportOutcome::Error("invalid_response".into());
            }
            ExportOutcome::Ready(ReadyExport {
                artifact_id: id,
                version,
                format,
                suggested_name,
                size,
                base64,
            })
        }
        ExportPayload::ReadyBundle {
            id,
            version,
            format,
            suggested_folder,
            total_size,
            files,
        } => {
            if id != pending.artifact_id
                || version != pending.version
                || format != pending.format
                || files.is_empty()
                || files.len() > MAX_ARTIFACT_BUNDLE_FILES
                || total_size > MAX_ARTIFACT_BUNDLE_BYTES
            {
                return ExportOutcome::Error("invalid_response".into());
            }
            ExportOutcome::ReadyBundle(ReadyBundleExport {
                artifact_id: id,
                version,
                format,
                suggested_folder,
                total_size,
                files,
            })
        }
        ExportPayload::TooLarge {
            id,
            version,
            format,
            size,
            max_bytes,
        } => {
            if id != pending.artifact_id || version != pending.version || format != pending.format {
                return ExportOutcome::Error("invalid_response".into());
            }
            ExportOutcome::TooLarge { size, max_bytes }
        }
        ExportPayload::MultiFile {
            id,
            version,
            format,
            file_count,
        } => {
            if id != pending.artifact_id || version != pending.version || format != pending.format {
                return ExportOutcome::Error("invalid_response".into());
            }
            ExportOutcome::MultiFile { format, file_count }
        }
    }
}

fn is_windows_reserved(stem: &str) -> bool {
    let head = stem.split('.').next().unwrap_or_default();
    WINDOWS_RESERVED_STEMS
        .iter()
        .any(|reserved| head.eq_ignore_ascii_case(reserved))
}

pub(crate) fn safe_suggested_name(raw: &str, format: ExportFormat) -> String {
    let ext = format.as_str();
    let stripped = raw
        .strip_suffix(&format!(".{ext}"))
        .or_else(|| raw.strip_suffix(&format!(".{}", ext.to_ascii_uppercase())))
        .unwrap_or(raw);
    let clean: String = stripped
        .chars()
        .take(76)
        .filter(|c| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c))
        .collect();
    let stem = clean.trim_matches(['.', ' ']);
    if stem.is_empty() || is_windows_reserved(stem) {
        format!("Artifact.{ext}")
    } else {
        format!("{stem}.{ext}")
    }
}

pub(crate) fn decode_export_base64(
    input: &str,
    format: ExportFormat,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    if input.is_empty() {
        return (!format.requires_non_empty()).then(Vec::new);
    }
    decode_base64(input, max_bytes)
}

pub(crate) fn validate_export_destination(
    path: &Path,
    format: ExportFormat,
) -> Result<PathBuf, ExportSaveError> {
    if !path.is_absolute() {
        return Err(ExportSaveError::InvalidDestination);
    }
    let Some(full_str) = path.to_str() else {
        return Err(ExportSaveError::InvalidDestination);
    };
    if full_str.is_empty() || full_str.chars().any(|c| c.is_control()) {
        return Err(ExportSaveError::InvalidDestination);
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(ExportSaveError::InvalidDestination);
        }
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

    let expected = format.as_str();
    let final_path = match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let lower = ext.to_ascii_lowercase();
            if lower != expected
                || (format != ExportFormat::Html && EXECUTABLE_EXTENSIONS.contains(&lower.as_str()))
            {
                return Err(ExportSaveError::RejectedExtension);
            }
            path.to_path_buf()
        }
        None => {
            if is_windows_reserved(raw_name) {
                return Err(ExportSaveError::InvalidDestination);
            }
            parent.join(format!("{raw_name}.{expected}"))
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

pub(crate) fn decode_and_save_export(
    path: &Path,
    ready: &ReadyExport,
) -> Result<PathBuf, ExportSaveError> {
    let dest = validate_export_destination(path, ready.format)?;
    let bytes = decode_export_base64(&ready.base64, ready.format, MAX_ARTIFACT_EXPORT_BYTES)
        .ok_or(ExportSaveError::DecodeFailed)?;
    if bytes.len() != ready.size || (ready.format.requires_non_empty() && bytes.is_empty()) {
        return Err(ExportSaveError::DecodeFailed);
    }
    crate::export::save_bytes(&dest, &bytes).map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            ExportSaveError::AlreadyExists
        } else {
            ExportSaveError::Io
        }
    })?;
    Ok(dest)
}

pub(crate) fn safe_suggested_folder(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .take(76)
        .filter(|c| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c))
        .collect();
    let stem = clean.trim_matches(['.', ' ']);
    if stem.is_empty() || is_windows_reserved(stem) {
        "Artifact".to_owned()
    } else {
        stem.to_owned()
    }
}

pub(crate) fn validate_bundle_relative_path(
    rel: &str,
    format: ExportFormat,
) -> Result<PathBuf, ExportSaveError> {
    if rel.is_empty()
        || rel.len() > 512
        || rel.chars().any(char::is_control)
        || rel.contains('\\')
        || rel.starts_with('/')
    {
        return Err(ExportSaveError::InvalidDestination);
    }
    let mut out = PathBuf::new();
    for seg in rel.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains(':')
            || seg.ends_with('.')
            || seg.ends_with(' ')
            || is_windows_reserved(seg)
        {
            return Err(ExportSaveError::InvalidDestination);
        }
        out.push(seg);
    }
    if let Some(ext) = out.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        let allowed_html_asset = format == ExportFormat::Html
            && matches!(
                lower.as_str(),
                "html" | "htm" | "js" | "mjs" | "cjs" | "svg"
            );
        let allowed_md_svg = format == ExportFormat::Md && lower == "svg";
        if !allowed_html_asset && !allowed_md_svg && EXECUTABLE_EXTENSIONS.contains(&lower.as_str())
        {
            return Err(ExportSaveError::RejectedExtension);
        }
    }
    Ok(out)
}

pub(crate) fn decode_and_save_bundle_export(
    parent_dir: &Path,
    ready: &ReadyBundleExport,
) -> Result<PathBuf, ExportSaveError> {
    if !parent_dir.is_absolute() || !parent_dir.is_dir() {
        return Err(ExportSaveError::InvalidDestination);
    }
    if ready.files.is_empty() || ready.files.len() > MAX_ARTIFACT_BUNDLE_FILES {
        return Err(ExportSaveError::DecodeFailed);
    }
    let folder_name = safe_suggested_folder(&ready.suggested_folder);
    let root = parent_dir.join(&folder_name);
    if root.exists() {
        return Err(ExportSaveError::AlreadyExists);
    }

    let mut seen_lower = HashSet::new();
    let mut decoded: Vec<(PathBuf, Vec<u8>)> = Vec::with_capacity(ready.files.len());
    let mut total_bytes = 0usize;
    for file in &ready.files {
        let rel = validate_bundle_relative_path(&file.path, ready.format)?;
        let key = file.path.to_ascii_lowercase();
        if !seen_lower.insert(key) {
            return Err(ExportSaveError::InvalidDestination);
        }
        let bytes = if file.base64.is_empty() {
            Vec::new()
        } else {
            decode_base64(&file.base64, MAX_ARTIFACT_EXPORT_BYTES)
                .ok_or(ExportSaveError::DecodeFailed)?
        };
        if bytes.len() != file.size {
            return Err(ExportSaveError::DecodeFailed);
        }
        total_bytes = total_bytes
            .checked_add(bytes.len())
            .ok_or(ExportSaveError::DecodeFailed)?;
        if total_bytes > MAX_ARTIFACT_BUNDLE_BYTES {
            return Err(ExportSaveError::DecodeFailed);
        }
        decoded.push((root.join(rel), bytes));
    }
    if total_bytes != ready.total_size {
        return Err(ExportSaveError::DecodeFailed);
    }

    std::fs::create_dir(&root).map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            ExportSaveError::AlreadyExists
        } else {
            ExportSaveError::Io
        }
    })?;

    for (dest, bytes) in decoded {
        if let Some(parent) = dest.parent()
            && parent != root
        {
            std::fs::create_dir_all(parent).map_err(|_| ExportSaveError::Io)?;
        }
        crate::export::save_bytes(&dest, &bytes).map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                ExportSaveError::AlreadyExists
            } else {
                ExportSaveError::Io
            }
        })?;
    }
    Ok(root)
}

pub(crate) fn export_save_error_label(
    err: ExportSaveError,
    format: ExportFormat,
    t: Theme,
) -> String {
    let ext = format.as_str();
    match err {
        ExportSaveError::AlreadyExists => t
            .tr(
                "Choose a new filename. The existing file was left unchanged.",
                "请另存为新文件名，已有文件未被覆盖。",
            )
            .to_owned(),
        ExportSaveError::RejectedExtension => {
            if t.zh {
                format!("保存路径扩展名不合法，必须为 .{ext}。")
            } else {
                format!("Destination must keep the .{ext} file extension.")
            }
        }
        ExportSaveError::InvalidDestination => t
            .tr(
                "The chosen destination path is invalid or unavailable.",
                "所选保存路径无效或不可写。",
            )
            .to_owned(),
        ExportSaveError::DecodeFailed => t
            .tr(
                "Exported file data failed verification and was not written.",
                "导出数据校验失败，未写入磁盘。",
            )
            .to_owned(),
        ExportSaveError::Io => t
            .tr(
                "Could not write the exported file. Try another location.",
                "写入导出文件失败，请更换位置重试。",
            )
            .to_owned(),
    }
}

impl Workbench {
    pub(crate) fn request_live_artifact_export(
        &mut self,
        format: ExportFormat,
        cx: &mut Context<Self>,
    ) {
        if format == ExportFormat::Png {
            self.request_live_artifact_png_export(None, cx);
            return;
        }
        if format == ExportFormat::PageImage {
            self.capture_live_artifact_page_image(None, cx);
            return;
        }
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.export_in_flight.is_some()
            || self.live_export.is_busy()
        {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some()
            || !ExportFormat::for_kind(detail.summary.kind).contains(&format)
        {
            return;
        }
        let artifact_id = detail.summary.id.clone();
        let version = detail.version;
        let row_id = self.active;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("export"));
        payload.insert("id".into(), json!(artifact_id));
        payload.insert("version".into(), json!(version));
        payload.insert("format".into(), json!(format.as_str()));
        if matches!(
            format,
            ExportFormat::Csv | ExportFormat::Svg | ExportFormat::Mmd
        ) {
            payload.insert("sheet".into(), json!(self.live_artifacts.selected_sheet));
        }

        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(payload), cx) {
            self.live_artifacts.export_generation =
                self.live_artifacts.export_generation.wrapping_add(1);
            self.live_artifacts.export_in_flight = Some(PendingExport {
                token,
                row_id,
                artifact_id,
                version,
                format,
            });
            self.live_artifacts.export_error = None;
            self.live_artifacts.export_notice = None;
            cx.notify();
        }
    }

    /// Exports the currently open artifact through a plugin's `export.format` slot.
    pub(crate) fn request_live_artifact_plugin_export(
        &mut self,
        entry: SlotEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.export_in_flight.is_some()
            || self.live_export.is_busy()
        {
            return;
        }
        if self.plugin_needs_setup(&entry.plugin_id) {
            self.navigate(Page::Marketplace, window, cx);
            self.open_market_views(entry.plugin_id, window, cx);
            return;
        }
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        if detail.summary.deleted_at.is_some() {
            return;
        }
        let artifact_id = detail.summary.id.clone();
        let version = detail.version;
        let title = if detail.title.trim().is_empty() {
            detail.summary.title.clone()
        } else {
            detail.title.clone()
        };
        match (&detail.summary.kind, &detail.content) {
            (
                LiveKind::Document,
                ArtifactContent::Document {
                    markdown,
                    truncated: false,
                    ..
                },
            ) => {
                let text = markdown.clone();
                self.dispatch_artifact_plugin_export_text(
                    entry,
                    artifact_id,
                    version,
                    title,
                    "document",
                    text,
                    cx,
                );
            }
            (LiveKind::Document, ArtifactContent::Document { .. }) => {
                self.request_artifact_source_for_plugin_export(
                    entry,
                    artifact_id,
                    version,
                    title,
                    "document",
                    crate::export::ArtifactSourceFetch::ExportMd,
                    cx,
                );
            }
            (LiveKind::Sheet, ArtifactContent::Sheet { .. }) => {
                let sheet = self.live_artifacts.selected_sheet;
                self.request_artifact_source_for_plugin_export(
                    entry,
                    artifact_id,
                    version,
                    title,
                    "sheet",
                    crate::export::ArtifactSourceFetch::ExportCsv { sheet },
                    cx,
                );
            }
            (LiveKind::Web, ArtifactContent::Web(web)) => {
                let path = if web.entry_path.trim().is_empty() {
                    "index.html".to_owned()
                } else {
                    web.entry_path.clone()
                };
                self.request_artifact_source_for_plugin_export(
                    entry,
                    artifact_id,
                    version,
                    title,
                    "page",
                    crate::export::ArtifactSourceFetch::ReadFile { path },
                    cx,
                );
            }
            _ => {}
        }
    }

    pub(crate) fn copy_live_document_markdown(&mut self, cx: &mut Context<Self>) {
        let t = self.theme;
        let Some(detail) = self.live_artifacts.detail.as_ref() else {
            return;
        };
        let ArtifactContent::Document {
            markdown,
            truncated,
            ..
        } = &detail.content
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(markdown.clone()));
        self.live_artifacts.export_error = None;
        self.live_artifacts.export_notice = Some(if *truncated {
            t.tr(
                "Copied visible Markdown (document was truncated at 64 KB; export .md for full text).",
                "已复制当前展示的 Markdown（超长文档已截断，完整内容请使用导出）。",
            )
            .to_owned()
        } else {
            t.tr(
                "Copied Markdown to clipboard.",
                "已复制 Markdown 到剪贴板。",
            )
            .to_owned()
        });
        cx.notify();
    }

    pub(crate) fn handle_live_export_outcome(
        &mut self,
        outcome: ExportOutcome,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        match outcome {
            ExportOutcome::Stale => {}
            ExportOutcome::Error(code) => {
                self.live_artifacts.export_error = Some(artifact_error_label(&code, t).to_owned());
            }
            ExportOutcome::TooLarge { size, max_bytes } => {
                self.live_artifacts.export_error = Some(if t.zh {
                    format!(
                        "导出文件大小为 {}，超过单文件导出上限（{}），已跳过传输。",
                        format_bytes_short(size),
                        format_bytes_short(max_bytes)
                    )
                } else {
                    format!(
                        "Exported file is {}, above the single-file export limit ({}).",
                        format_bytes_short(size),
                        format_bytes_short(max_bytes)
                    )
                });
            }
            ExportOutcome::MultiFile { format, file_count } => {
                self.live_artifacts.export_error = Some(if t.zh {
                    format!(
                        "该 .{} 导出包含 {} 个文件（如嵌入图片）。单文件导出不会丢弃附件，请改用 Word (.docx) 导出或保存到项目。",
                        format.as_str(),
                        file_count
                    )
                } else {
                    format!(
                        "This .{} export has {} files (including images). Single-file export skips bundles so files are not dropped; try Word (.docx) or Save to project.",
                        format.as_str(),
                        file_count
                    )
                });
            }
            ExportOutcome::Ready(ready) => {
                self.begin_live_artifact_save_dialog(ready, cx);
            }
            ExportOutcome::ReadyBundle(bundle) => {
                self.begin_live_artifact_bundle_save_dialog(bundle, cx);
            }
        }
    }

    fn export_target_still_current(
        &self,
        expected_row: usize,
        expected_gen: u64,
        expected_id: &str,
        expected_ver: u64,
    ) -> bool {
        self.live.is_some()
            && self.page == Page::Artifacts
            && self.active == expected_row
            && self.live_artifacts.export_generation == expected_gen
            && self.live_artifacts.selected_id.as_deref() == Some(expected_id)
            && self.live_artifacts.detail.as_ref().is_some_and(|d| {
                d.summary.id == expected_id
                    && d.version == expected_ver
                    && d.summary.deleted_at.is_none()
            })
    }

    fn begin_live_artifact_save_dialog(&mut self, ready: ReadyExport, cx: &mut Context<Self>) {
        let t = self.theme;
        let suggested = safe_suggested_name(&ready.suggested_name, ready.format);
        let dir = std::env::home_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let expected_gen = self.live_artifacts.export_generation;
        let expected_row = self.active;
        let expected_id = ready.artifact_id.clone();
        let expected_ver = ready.version;
        let format = ready.format;
        let dialog = cx.prompt_for_new_path(&dir, Some(&suggested));

        cx.spawn(async move |this, cx| {
            let chosen = match dialog.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) => return,
                _ => {
                    let _ = this.update(cx, |app, cx| {
                        if app.export_target_still_current(
                            expected_row,
                            expected_gen,
                            &expected_id,
                            expected_ver,
                        ) {
                            app.live_artifacts.export_error = Some(
                                t.tr(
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

            let still_current = this
                .update(cx, |app, _| {
                    app.export_target_still_current(
                        expected_row,
                        expected_gen,
                        &expected_id,
                        expected_ver,
                    )
                })
                .unwrap_or(false);
            if !still_current {
                return;
            }

            let saved = cx
                .background_executor()
                .spawn(async move { decode_and_save_export(&chosen, &ready) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if !app.export_target_still_current(
                    expected_row,
                    expected_gen,
                    &expected_id,
                    expected_ver,
                ) {
                    return;
                }
                match saved {
                    Ok(dest) => {
                        let name = dest
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&suggested);
                        app.live_artifacts.export_error = None;
                        app.live_artifacts.export_notice = Some(if t.zh {
                            format!("已导出文件：{name}")
                        } else {
                            format!("Exported file: {name}")
                        });
                    }
                    Err(err) => {
                        app.live_artifacts.export_notice = None;
                        app.live_artifacts.export_error =
                            Some(export_save_error_label(err, format, t));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_live_artifact_bundle_save_dialog(
        &mut self,
        ready: ReadyBundleExport,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let expected_gen = self.live_artifacts.export_generation;
        let expected_row = self.active;
        let expected_id = ready.artifact_id.clone();
        let expected_ver = ready.version;
        let format = ready.format;
        let file_count = ready.files.len();
        let folder_label = safe_suggested_folder(&ready.suggested_folder);
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                t.tr(
                    "Choose parent folder for exported files",
                    "选择用于保存导出文件夹的目标目录",
                )
                .into(),
            ),
        });

        cx.spawn(async move |this, cx| {
            let parent = match picker.await {
                Ok(Ok(Some(mut dirs))) if !dirs.is_empty() => dirs.remove(0),
                Ok(Ok(None)) | Ok(Ok(Some(_))) => return,
                _ => {
                    let _ = this.update(cx, |app, cx| {
                        if app.export_target_still_current(
                            expected_row,
                            expected_gen,
                            &expected_id,
                            expected_ver,
                        ) {
                            app.live_artifacts.export_error = Some(
                                t.tr(
                                    "Could not open the folder picker.",
                                    "无法打开系统目录选择对话框。",
                                )
                                .to_owned(),
                            );
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            let still_current = this
                .update(cx, |app, _| {
                    app.export_target_still_current(
                        expected_row,
                        expected_gen,
                        &expected_id,
                        expected_ver,
                    )
                })
                .unwrap_or(false);
            if !still_current {
                return;
            }

            let saved = cx
                .background_executor()
                .spawn(async move { decode_and_save_bundle_export(&parent, &ready) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if !app.export_target_still_current(
                    expected_row,
                    expected_gen,
                    &expected_id,
                    expected_ver,
                ) {
                    return;
                }
                match saved {
                    Ok(dest_dir) => {
                        let name = dest_dir
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&folder_label);
                        app.live_artifacts.export_error = None;
                        app.live_artifacts.export_notice = Some(if t.zh {
                            format!("已导出文件夹：{name}（共 {file_count} 个文件）")
                        } else {
                            format!("Exported folder: {name} ({file_count} files)")
                        });
                    }
                    Err(err) => {
                        app.live_artifacts.export_notice = None;
                        app.live_artifacts.export_error =
                            Some(export_save_error_label(err, format, t));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decoder_enforces_cap_and_format_empty_policy() {
        assert_eq!(
            decode_export_base64("", ExportFormat::Md, 16),
            Some(Vec::new())
        );
        assert_eq!(decode_export_base64("", ExportFormat::Docx, 16), None);
        assert_eq!(
            decode_export_base64("SGVsbG8=", ExportFormat::Docx, 16),
            Some(b"Hello".to_vec())
        );
        assert!(decode_export_base64("abc", ExportFormat::Md, 16).is_none());
        assert!(decode_export_base64("AB==", ExportFormat::Md, 16).is_none());
        assert!(decode_export_base64("SGVsbG8=", ExportFormat::Md, 4).is_none());
    }

    #[test]
    fn destination_validator_rejects_executables_traversal_and_reserved_names() {
        let dir = std::env::temp_dir();
        assert_eq!(
            validate_export_destination(Path::new("relative.docx"), ExportFormat::Docx),
            Err(ExportSaveError::InvalidDestination)
        );
        assert_eq!(
            validate_export_destination(&dir.join("evil.exe"), ExportFormat::Docx),
            Err(ExportSaveError::RejectedExtension)
        );
        assert_eq!(
            validate_export_destination(&dir.join("script.ps1"), ExportFormat::Md),
            Err(ExportSaveError::RejectedExtension)
        );
        assert_eq!(
            validate_export_destination(&dir.join("wrong.txt"), ExportFormat::Csv),
            Err(ExportSaveError::RejectedExtension)
        );
        assert_eq!(
            validate_export_destination(&dir.join("..").join("escape.md"), ExportFormat::Md),
            Err(ExportSaveError::InvalidDestination)
        );
        assert_eq!(
            validate_export_destination(&dir.join("CON.docx"), ExportFormat::Docx),
            Err(ExportSaveError::InvalidDestination)
        );
        assert_eq!(
            validate_export_destination(&dir.join("report:ads.docx"), ExportFormat::Docx),
            Err(ExportSaveError::InvalidDestination)
        );
        let ok = validate_export_destination(&dir.join("report"), ExportFormat::Docx).unwrap();
        assert_eq!(ok, dir.join("report.docx"));
    }

    #[test]
    fn decode_and_save_uses_create_new_and_never_overwrites() {
        let dir =
            std::env::temp_dir().join(format!("kettu-art-export-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let target = dir.join("sample.md");
        let _ = std::fs::remove_file(&target);

        let ready = ReadyExport {
            artifact_id: "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3".into(),
            version: 1,
            format: ExportFormat::Md,
            suggested_name: "sample.md".into(),
            size: 5,
            base64: "SGVsbG8=".into(),
        };
        let written = decode_and_save_export(&target, &ready).unwrap();
        assert_eq!(written, target);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "Hello");

        assert_eq!(
            decode_and_save_export(&target, &ready),
            Err(ExportSaveError::AlreadyExists)
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "Hello");

        let _ = std::fs::remove_file(&target);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn suggested_name_strips_illegal_chars_and_reserved_stems() {
        assert_eq!(
            safe_suggested_name("Q4: Review/Plan?", ExportFormat::Pptx),
            "Q4 ReviewPlan.pptx"
        );
        assert_eq!(
            safe_suggested_name("CON", ExportFormat::Docx),
            "Artifact.docx"
        );
        assert_eq!(
            safe_suggested_name("notes.md", ExportFormat::Md),
            "notes.md"
        );
    }

    #[test]
    fn bundle_export_writes_markdown_and_images_and_rejects_traversal() {
        let dir =
            std::env::temp_dir().join(format!("kettu-art-bundle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(
            validate_bundle_relative_path("../escape.md", ExportFormat::Md),
            Err(ExportSaveError::InvalidDestination)
        );
        assert_eq!(
            validate_bundle_relative_path("images/bad.exe", ExportFormat::Md),
            Err(ExportSaveError::RejectedExtension)
        );
        assert!(validate_bundle_relative_path("images/chart.png", ExportFormat::Md).is_ok());
        assert!(validate_bundle_relative_path("app.js", ExportFormat::Html).is_ok());

        let bundle = ReadyBundleExport {
            artifact_id: "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3".into(),
            version: 1,
            format: ExportFormat::Md,
            suggested_folder: "Q4 Report".into(),
            total_size: 12,
            files: vec![
                ExportBundleFile {
                    path: "index.md".into(),
                    size: 8,
                    base64: "IyBSZXBvcnQ=".into(),
                },
                ExportBundleFile {
                    path: "images/pic.png".into(),
                    size: 4,
                    base64: "iVBORw==".into(),
                },
            ],
        };
        let out_dir = decode_and_save_bundle_export(&dir, &bundle).unwrap();
        assert_eq!(out_dir, dir.join("Q4 Report"));
        assert_eq!(
            std::fs::read_to_string(out_dir.join("index.md")).unwrap(),
            "# Report"
        );
        assert_eq!(
            std::fs::read(out_dir.join("images").join("pic.png")).unwrap(),
            vec![0x89, 0x50, 0x4e, 0x47]
        );
        assert_eq!(
            decode_and_save_bundle_export(&dir, &bundle),
            Err(ExportSaveError::AlreadyExists)
        );

        let html_dest =
            validate_export_destination(&dir.join("demo.html"), ExportFormat::Html).unwrap();
        assert_eq!(html_dest, dir.join("demo.html"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
