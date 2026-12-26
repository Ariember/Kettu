//! Live `export.format` plugin export engine for conversations and artifacts.
//!
//! Aligns with upstream `features/slots/export-slot.ts`, `src/main/plugin-export.ts`,
//! and `src/shared/plugin-slot-content.ts`:
//! - Filters `export.format` slots against `when` (`of`, `types`).
//! - Preserves the small-payload single-frame `views.slotExport` path for normal exports.
//! - Automatically segments large inputs (>512 KiB, up to `PLUGIN_EXPORT_LIMITS.part * parts` =
//!   80M UTF-16 code units) across `views.slotExportBegin` / `Chunk` / `Finish` so every JSON
//!   frame stays well under the 7 MiB local & remote packet cap while invoking `plugins.slotExport`
//!   once on the host.
//! - Automatically streams large outputs (>2 MiB, up to upstream's 256 MiB cap) chunk-by-chunk via
//!   `views.slotExportRead` directly into an exclusive temp file on `background_executor()`,
//!   finalizing with `sync_all()` + `persist_noclobber()`.

use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::NamedTempFile;

use crate::{
    Page, Workbench,
    artifacts_live::{ArtifactContent, ArtifactDetail, LiveKind, artifact_error_label},
    base64::decode_base64,
    market_live::slots::Entry as SlotEntry,
    ui::Theme,
};

use super::{save_bytes, suggested_name_stem};

const MAX_EXPORT_TITLE_CHARS: usize = 300;
const MAX_EXPORT_NAME_CHARS: usize = 120;
const MAX_EXPORT_PARTS: usize = 200;
const MAX_EXPORT_TEXT_UTF16: usize = 400_000 * 200;
const INPUT_INLINE_MAX_BYTES: usize = 512 * 1024;
const INPUT_CHUNK_MAX_BYTES: usize = 512 * 1024;
const MAX_PLUGIN_EXPORT_BYTES: usize = 256 * 1024 * 1024;
const MAX_STREAM_CHUNKS: usize = 512;
const MAX_SOURCE_TEXT_BYTES: usize = 64 * 1024 * 1024;

// Aligned with upstream `src/main/executable-path.ts` (`BLOCKED_EXTENSIONS` + Windows `.js`).
const EXECUTABLE_EXTENSIONS: &[&str] = &[
    "action",
    "app",
    "appimage",
    "applescript",
    "application",
    "appref-ms",
    "bash",
    "bat",
    "bin",
    "cmd",
    "com",
    "command",
    "cpl",
    "csh",
    "desktop",
    "exe",
    "fish",
    "gadget",
    "hta",
    "inf",
    "inetloc",
    "jar",
    "jnlp",
    "js",
    "jse",
    "ksh",
    "lnk",
    "mpkg",
    "msc",
    "msi",
    "msp",
    "msu",
    "osx",
    "pif",
    "pkg",
    "ps1",
    "psd1",
    "psm1",
    "reg",
    "run",
    "scf",
    "scpt",
    "scptd",
    "scr",
    "sh",
    "tcsh",
    "terminal",
    "tool",
    "url",
    "vbe",
    "vbs",
    "webloc",
    "workflow",
    "wsf",
    "wsh",
    "zsh",
];

const WINDOWS_RESERVED_STEMS: &[&str] = &[
    "CON", "AUX", "NUL", "PRN", "CLOCK$", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExportKind {
    Conversation,
    Artifact {
        artifact_id: String,
        version: u64,
        artifact_type: &'static str,
        generation: u64,
    },
}

impl ExportKind {
    fn matches_artifact(&self, artifact_id: &str, version: u64) -> bool {
        matches!(
            self,
            Self::Artifact {
                artifact_id: aid,
                version: ver,
                ..
            } if aid == artifact_id && *ver == version
        )
    }
}

#[derive(Clone, Debug)]
struct PreparingExport {
    entry_key: String,
    kind: ExportKind,
}

#[derive(Clone, Debug)]
struct PendingSourceFetch {
    row_id: usize,
    token: u32,
    entry: SlotEntry,
    title: String,
    artifact_id: String,
    version: u64,
    artifact_type: &'static str,
    generation: u64,
    source_action: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UploadStage {
    Begin,
    Chunk(usize),
    Finish,
}

#[derive(Clone, Debug)]
struct ActiveUpload {
    row_id: usize,
    token: u32,
    entry_key: String,
    entry_title: String,
    title: String,
    kind: ExportKind,
    chunks: Vec<String>,
    upload_id: Option<String>,
    stage: UploadStage,
}

#[derive(Clone, Debug)]
struct PendingSlotExport {
    row_id: usize,
    token: u32,
    entry_key: String,
    entry_title: String,
    title: String,
    kind: ExportKind,
}

#[derive(Clone, Debug)]
struct PendingStreamDialog {
    entry_key: String,
    kind: ExportKind,
}

struct ActiveDownload {
    row_id: usize,
    token: u32,
    export_id: String,
    total_chunks: usize,
    next_index: usize,
    bytes_written: usize,
    entry_key: String,
    entry_title: String,
    suggested: String,
    dest: PathBuf,
    kind: ExportKind,
    staging: Option<NamedTempFile>,
    writing_chunk: bool,
}

#[derive(Default)]
pub(crate) struct State {
    preparing: Option<PreparingExport>,
    source_fetch: Option<PendingSourceFetch>,
    upload: Option<ActiveUpload>,
    in_flight: Option<PendingSlotExport>,
    stream_dialog: Option<PendingStreamDialog>,
    download: Option<ActiveDownload>,
    abort_tokens: HashSet<(usize, u32)>,
    generation: u64,
}

impl State {
    pub(crate) fn is_busy(&self) -> bool {
        self.preparing.is_some()
            || self.source_fetch.is_some()
            || self.upload.is_some()
            || self.in_flight.is_some()
            || self.stream_dialog.is_some()
            || self.download.is_some()
    }

    pub(crate) fn busy_artifact_entry_key(&self, artifact_id: &str, version: u64) -> Option<&str> {
        if let Some(prep) = self.preparing.as_ref()
            && prep.kind.matches_artifact(artifact_id, version)
        {
            return Some(prep.entry_key.as_str());
        }
        if let Some(src) = self.source_fetch.as_ref()
            && src.artifact_id == artifact_id
            && src.version == version
        {
            return Some(src.entry.key.as_str());
        }
        if let Some(up) = self.upload.as_ref()
            && up.kind.matches_artifact(artifact_id, version)
        {
            return Some(up.entry_key.as_str());
        }
        if let Some(req) = self.in_flight.as_ref()
            && req.kind.matches_artifact(artifact_id, version)
        {
            return Some(req.entry_key.as_str());
        }
        if let Some(dlg) = self.stream_dialog.as_ref()
            && dlg.kind.matches_artifact(artifact_id, version)
        {
            return Some(dlg.entry_key.as_str());
        }
        if let Some(dl) = self.download.as_ref()
            && dl.kind.matches_artifact(artifact_id, version)
        {
            return Some(dl.entry_key.as_str());
        }
        None
    }

    pub(crate) fn clear(&mut self) {
        self.preparing = None;
        self.source_fetch = None;
        self.upload = None;
        self.in_flight = None;
        self.stream_dialog = None;
        // Dropping ActiveDownload automatically drops & deletes any staged NamedTempFile.
        self.download = None;
        self.abort_tokens.clear();
        self.generation = self.generation.wrapping_add(1);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreparedExportInput {
    Inline(String),
    Chunked(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub(crate) enum WireExportPiece {
    Text { text: String },
    Base64 { base64: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireExportError {
    #[serde(default)]
    code: String,
    #[serde(default)]
    detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireExportStreamMeta {
    export_id: String,
    total_chunks: usize,
    total_bytes: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSlotExportResponse {
    #[serde(default)]
    action: String,
    ok: bool,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    content: Vec<WireExportPiece>,
    #[serde(default)]
    stream: Option<WireExportStreamMeta>,
    #[serde(default)]
    error: Option<WireExportError>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSlotExportBeginResponse {
    #[serde(default)]
    action: String,
    ok: bool,
    #[serde(default)]
    upload_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSlotExportChunkResponse {
    #[serde(default)]
    action: String,
    ok: bool,
    #[serde(default)]
    index: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSlotExportReadResponse {
    #[serde(default)]
    action: String,
    ok: bool,
    #[serde(default)]
    base64: Option<String>,
    #[serde(default)]
    done: Option<bool>,
    #[serde(default)]
    error: Option<WireExportError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginExportSaveError {
    AlreadyExists,
    InvalidDestination,
    RejectedExtension,
    DecodeFailed,
    TooLarge,
    Io,
}

#[derive(Clone, Debug)]
pub(crate) enum ArtifactSourceFetch {
    ExportMd,
    ExportCsv { sheet: usize },
    ReadFile { path: String },
}

enum StreamChunkWriteOutcome {
    Continue(NamedTempFile, usize),
    Finished(PathBuf),
}

/// Returns the `export.format` artifact type for kinds with a text source export path.
/// Slides, Canvas, and Diagram use structured/graphical exports instead of text plugin exports.
pub(crate) fn artifact_slot_type(kind: LiveKind) -> Option<&'static str> {
    match kind {
        LiveKind::Document => Some("document"),
        LiveKind::Sheet => Some("sheet"),
        LiveKind::Web => Some("page"),
        LiveKind::Slides | LiveKind::Canvas | LiveKind::Diagram => None,
    }
}

/// Evaluates `export.format` `when` rules (`of`, `types`) matching `src/shared/plugin-slots.ts`.
pub(crate) fn matches_export_when(
    when: &BTreeMap<String, Vec<String>>,
    of: &str,
    artifact_type: Option<&str>,
) -> bool {
    when.iter().all(|(name, values)| {
        let Some(fact) = (match name.as_str() {
            "of" => Some(of),
            "types" => artifact_type,
            _ => None,
        }) else {
            return false;
        };
        values.iter().any(|value| {
            if name == "types"
                && let Some(prefix) = value.strip_suffix("/*")
            {
                fact.starts_with(&format!("{prefix}/"))
            } else {
                value == fact
            }
        })
    })
}

/// Prepares export input text, preserving the fast single-frame path for small inputs and
/// splitting large inputs on UTF-8 `char` boundaries so every wire chunk stays well under
/// the 7 MiB local & remote packet limit without splitting UTF-8 or UTF-16 codepoints.
pub(crate) fn prepare_export_input(text: String) -> Result<PreparedExportInput, &'static str> {
    prepare_export_input_with_limits(
        text,
        INPUT_INLINE_MAX_BYTES,
        INPUT_CHUNK_MAX_BYTES,
        MAX_EXPORT_TEXT_UTF16,
    )
}

fn prepare_export_input_with_limits(
    text: String,
    inline_max_bytes: usize,
    chunk_max_bytes: usize,
    max_utf16_units: usize,
) -> Result<PreparedExportInput, &'static str> {
    let utf16_len: usize = text.chars().map(char::len_utf16).sum();
    if utf16_len > max_utf16_units {
        return Err("text_too_long");
    }
    if text.len() <= inline_max_bytes {
        return Ok(PreparedExportInput::Inline(text));
    }
    let chunk_cap = chunk_max_bytes.max(4);
    let mut chunks = Vec::with_capacity(text.len() / chunk_cap + 1);
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + chunk_cap).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            // Single character wider than chunk_cap (unreachable for chunk_cap >= 4).
            let Some(ch) = text[start..].chars().next() else {
                break;
            };
            end = start + ch.len_utf8();
        }
        chunks.push(text[start..end].to_owned());
        start = end;
    }
    Ok(PreparedExportInput::Chunked(chunks))
}

fn is_windows_reserved(stem: &str) -> bool {
    let head = stem.split('.').next().unwrap_or_default();
    WINDOWS_RESERVED_STEMS
        .iter()
        .any(|reserved| head.eq_ignore_ascii_case(reserved))
}

fn is_executable_ext(ext: &str) -> bool {
    let lower = ext.to_ascii_lowercase();
    EXECUTABLE_EXTENSIONS.contains(&lower.as_str())
}

fn default_export_dir() -> PathBuf {
    if let Some(home) = std::env::home_dir() {
        let downloads = home.join("Downloads");
        if downloads.is_dir() {
            return downloads;
        }
        return home;
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub(crate) fn sanitize_plugin_export_name(raw: Option<&str>, fallback_title: &str) -> String {
    let fallback = format!("{}.txt", suggested_name_stem(fallback_title));
    let Some(raw) = raw else {
        return fallback;
    };
    let clean: String = raw
        .chars()
        .take(MAX_EXPORT_NAME_CHARS)
        .filter(|c| !c.is_control() && !r#"\/:*?"<>|"#.contains(*c))
        .collect();
    let trimmed = clean.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        return fallback;
    }
    let path = Path::new(trimmed);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .trim_matches(['.', ' ']);
    if stem.is_empty() || is_windows_reserved(stem) {
        return fallback;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && is_executable_ext(ext)
    {
        return format!("{stem}.txt");
    }
    trimmed.to_owned()
}

pub(crate) fn validate_plugin_export_destination(
    path: &Path,
) -> Result<PathBuf, PluginExportSaveError> {
    if !path.is_absolute() {
        return Err(PluginExportSaveError::InvalidDestination);
    }
    let Some(full_str) = path.to_str() else {
        return Err(PluginExportSaveError::InvalidDestination);
    };
    if full_str.is_empty() || full_str.chars().any(char::is_control) {
        return Err(PluginExportSaveError::InvalidDestination);
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(PluginExportSaveError::InvalidDestination);
        }
    }
    let Some(parent) = path.parent() else {
        return Err(PluginExportSaveError::InvalidDestination);
    };
    if !parent.is_dir() {
        return Err(PluginExportSaveError::InvalidDestination);
    }
    let Some(raw_name) = path.file_name().and_then(|n| n.to_str()) else {
        return Err(PluginExportSaveError::InvalidDestination);
    };
    if raw_name.is_empty()
        || raw_name.contains(':')
        || raw_name.contains('/')
        || raw_name.contains('\\')
        || raw_name.ends_with('.')
        || raw_name.ends_with(' ')
    {
        return Err(PluginExportSaveError::InvalidDestination);
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && is_executable_ext(ext)
    {
        return Err(PluginExportSaveError::RejectedExtension);
    }
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return Err(PluginExportSaveError::InvalidDestination);
    };
    if stem.trim_matches(['.', ' ']).is_empty() || is_windows_reserved(stem) {
        return Err(PluginExportSaveError::InvalidDestination);
    }
    Ok(path.to_path_buf())
}

fn create_staged_temp_file(dest: &Path) -> Result<NamedTempFile, PluginExportSaveError> {
    let parent = dest
        .parent()
        .ok_or(PluginExportSaveError::InvalidDestination)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".kettu-export-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    builder
        .tempfile_in(parent)
        .map_err(|_| PluginExportSaveError::Io)
}

fn append_and_maybe_finalize_stream_chunk(
    mut tmp: NamedTempFile,
    base64: &str,
    dest: PathBuf,
    done: bool,
    remaining_budget: usize,
) -> Result<StreamChunkWriteOutcome, PluginExportSaveError> {
    let bytes = if base64.is_empty() {
        Vec::new()
    } else {
        decode_base64(base64, remaining_budget).ok_or(PluginExportSaveError::DecodeFailed)?
    };
    let written = bytes.len();
    if written > remaining_budget {
        return Err(PluginExportSaveError::TooLarge);
    }
    if !bytes.is_empty() {
        tmp.as_file_mut()
            .write_all(&bytes)
            .map_err(|_| PluginExportSaveError::Io)?;
    }
    if done {
        tmp.as_file()
            .sync_all()
            .map_err(|_| PluginExportSaveError::Io)?;
        tmp.persist_noclobber(&dest).map_err(|err| {
            if err.error.kind() == io::ErrorKind::AlreadyExists {
                PluginExportSaveError::AlreadyExists
            } else {
                PluginExportSaveError::Io
            }
        })?;
        Ok(StreamChunkWriteOutcome::Finished(dest))
    } else {
        Ok(StreamChunkWriteOutcome::Continue(tmp, written))
    }
}

pub(crate) fn decode_plugin_export_content(
    pieces: &[WireExportPiece],
    max_bytes: usize,
) -> Result<Vec<u8>, PluginExportSaveError> {
    if pieces.len() > MAX_EXPORT_PARTS {
        return Err(PluginExportSaveError::TooLarge);
    }
    let mut out = Vec::new();
    for piece in pieces {
        match piece {
            WireExportPiece::Text { text } => {
                if out.len().saturating_add(text.len()) > max_bytes {
                    return Err(PluginExportSaveError::TooLarge);
                }
                out.extend_from_slice(text.as_bytes());
            }
            WireExportPiece::Base64 { base64 } => {
                let remaining = max_bytes.saturating_sub(out.len());
                if base64.is_empty() {
                    continue;
                }
                let decoded =
                    decode_base64(base64, remaining).ok_or(PluginExportSaveError::DecodeFailed)?;
                if out.len().saturating_add(decoded.len()) > max_bytes {
                    return Err(PluginExportSaveError::TooLarge);
                }
                out.extend_from_slice(&decoded);
            }
        }
    }
    Ok(out)
}

pub(crate) fn decode_and_save_plugin_export(
    path: &Path,
    pieces: &[WireExportPiece],
) -> Result<PathBuf, PluginExportSaveError> {
    let dest = validate_plugin_export_destination(path)?;
    let bytes = decode_plugin_export_content(pieces, MAX_PLUGIN_EXPORT_BYTES)?;
    save_bytes(&dest, &bytes).map_err(|err| {
        if err.kind() == io::ErrorKind::AlreadyExists {
            PluginExportSaveError::AlreadyExists
        } else {
            PluginExportSaveError::Io
        }
    })?;
    Ok(dest)
}

pub(crate) fn plugin_export_icon_glyph(name: Option<&str>) -> &'static str {
    crate::search::plugin_icon_glyph(name).unwrap_or("FileExportIcon")
}

fn export_error_message(label: &str, code: &str, detail: Option<&str>, t: Theme) -> String {
    let base = match code {
        "timeout" => {
            if t.zh {
                format!("「{label}」导出超时。")
            } else {
                format!("{label} timed out while exporting.")
            }
        }
        "text_too_long" => {
            if t.zh {
                format!("「{label}」导出内容超出插件协议上限。")
            } else {
                format!("Content exceeds the plugin export size limit for {label}.")
            }
        }
        "not_found" => {
            if t.zh {
                format!("「{label}」导出会话已过期，请重试。")
            } else {
                format!("The export session for {label} expired. Please try again.")
            }
        }
        "disabled" => {
            if t.zh {
                format!("「{label}」所属插件已停用。")
            } else {
                format!("The plugin for {label} is disabled.")
            }
        }
        "crashed" => {
            if t.zh {
                format!("「{label}」所属插件脚本异常退出。")
            } else {
                format!("The plugin script for {label} stopped unexpectedly.")
            }
        }
        "unavailable" => {
            if t.zh {
                format!("「{label}」暂不可用。")
            } else {
                format!("{label} is currently unavailable.")
            }
        }
        _ => {
            if t.zh {
                format!("「{label}」导出失败。")
            } else {
                format!("{label} failed to export.")
            }
        }
    };
    match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => format!("{base} ({d})"),
        None => base,
    }
}

fn save_error_label(err: PluginExportSaveError, t: Theme) -> &'static str {
    match err {
        PluginExportSaveError::AlreadyExists => t.tr(
            "Choose a new filename. The existing file was left unchanged.",
            "请另存为新文件名，已有文件未被覆盖。",
        ),
        PluginExportSaveError::RejectedExtension => t.tr(
            "Executable file extensions are not allowed for plugin exports.",
            "出于安全原因，插件导出不允许保存为可执行文件扩展名。",
        ),
        PluginExportSaveError::InvalidDestination => t.tr(
            "The chosen destination path is invalid or unavailable.",
            "所选保存路径无效或不可写。",
        ),
        PluginExportSaveError::DecodeFailed => t.tr(
            "Exported file data failed verification and was not written.",
            "导出数据校验失败，未写入磁盘。",
        ),
        PluginExportSaveError::TooLarge => t.tr(
            "Exported file exceeds the 256 MB safety limit.",
            "导出文件超过 256 MB 安全上限，未写入磁盘。",
        ),
        PluginExportSaveError::Io => t.tr(
            "Could not write the exported file. Try another location.",
            "写入导出文件失败，请更换位置重试。",
        ),
    }
}

fn truncate_title(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .take(MAX_EXPORT_TITLE_CHARS)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    clean.trim().to_owned()
}

impl Workbench {
    /// Visible enabled `export.format` entries applicable to conversations.
    pub(crate) fn conversation_export_formats(&self) -> Vec<SlotEntry> {
        if self.live.is_none() || !self.services_ready() {
            return Vec::new();
        }
        self.plugin_slots("export.format")
            .filter(|entry| matches_export_when(&entry.when, "conversation", None))
            .cloned()
            .collect()
    }

    /// Visible enabled `export.format` entries applicable to an artifact detail.
    pub(crate) fn artifact_export_formats(&self, detail: &ArtifactDetail) -> Vec<SlotEntry> {
        if self.live.is_none()
            || !self.services_ready()
            || detail.summary.deleted_at.is_some()
            || matches!(
                &detail.content,
                ArtifactContent::TooLarge { .. }
                    | ArtifactContent::Empty {}
                    | ArtifactContent::Unsupported {}
            )
        {
            return Vec::new();
        }
        let Some(art_type) = artifact_slot_type(detail.summary.kind) else {
            return Vec::new();
        };
        self.plugin_slots("export.format")
            .filter(|entry| matches_export_when(&entry.when, "artifact", Some(art_type)))
            .cloned()
            .collect()
    }

    #[allow(dead_code)]
    pub(crate) fn clear_plugin_export_on_disconnect(&mut self) {
        self.live_export.clear();
    }

    pub(crate) fn plugin_needs_setup(&self, plugin_id: &str) -> bool {
        self.live_market
            .views
            .surface_for(plugin_id)
            .is_some_and(|s| !s.missing_settings.is_empty())
    }

    /// Exports a conversation through a plugin's `export.format` slot (`views.slotExport*`).
    /// Builds Markdown and splits large inputs on the background executor so the UI never blocks.
    pub(crate) fn export_conversation_in_plugin_format(
        &mut self,
        session_id: usize,
        entry: SlotEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.live.is_none() {
            return;
        }
        if !self.services_ready() {
            self.notice(super::export_connection_required(t), cx);
            return;
        }
        if self.plugin_needs_setup(&entry.plugin_id) {
            self.navigate(Page::Marketplace, window, cx);
            self.open_market_views(entry.plugin_id, window, cx);
            return;
        }
        if self.live_export.is_busy() {
            self.notice(
                t.tr(
                    "Another export is already in progress.",
                    "已有导出任务正在进行中。",
                ),
                cx,
            );
            return;
        }
        let Some(transcript) = self.build_conversation_transcript(session_id, cx) else {
            return;
        };
        let title = transcript.title.clone();
        self.live_export.generation = self.live_export.generation.wrapping_add(1);
        let gen_id = self.live_export.generation;
        self.live_export.preparing = Some(PreparingExport {
            entry_key: entry.key.clone(),
            kind: ExportKind::Conversation,
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let markdown = transcript.markdown(t);
                    prepare_export_input(markdown)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live_export.generation != gen_id {
                    return;
                }
                app.live_export.preparing = None;
                if app.live.is_none() || !app.services_ready() {
                    cx.notify();
                    return;
                }
                match prepared {
                    Ok(input) => {
                        app.dispatch_prepared_slot_export(
                            entry,
                            title,
                            input,
                            ExportKind::Conversation,
                            cx,
                        );
                    }
                    Err(code) => {
                        let msg = export_error_message(&entry.title, code, None, app.theme);
                        app.report_plugin_export_error(&ExportKind::Conversation, msg, cx);
                    }
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_artifact_plugin_export_text(
        &mut self,
        entry: SlotEntry,
        artifact_id: String,
        version: u64,
        title: String,
        artifact_type: &'static str,
        text: String,
        cx: &mut Context<Self>,
    ) {
        self.live_artifacts.export_generation =
            self.live_artifacts.export_generation.wrapping_add(1);
        let generation = self.live_artifacts.export_generation;
        self.live_artifacts.export_error = None;
        self.live_artifacts.export_notice = None;
        let kind = ExportKind::Artifact {
            artifact_id,
            version,
            artifact_type,
            generation,
        };
        if text.len() <= INPUT_INLINE_MAX_BYTES {
            match prepare_export_input(text) {
                Ok(input) => self.dispatch_prepared_slot_export(entry, title, input, kind, cx),
                Err(code) => {
                    let msg = export_error_message(&entry.title, code, None, self.theme);
                    self.report_plugin_export_error(&kind, msg, cx);
                }
            }
            return;
        }
        self.live_export.generation = self.live_export.generation.wrapping_add(1);
        let gen_id = self.live_export.generation;
        self.live_export.preparing = Some(PreparingExport {
            entry_key: entry.key.clone(),
            kind: kind.clone(),
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move { prepare_export_input(text) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live_export.generation != gen_id {
                    return;
                }
                app.live_export.preparing = None;
                if !app.artifact_export_still_current(&kind) || !app.services_ready() {
                    cx.notify();
                    return;
                }
                match prepared {
                    Ok(input) => app.dispatch_prepared_slot_export(entry, title, input, kind, cx),
                    Err(code) => {
                        let msg = export_error_message(&entry.title, code, None, app.theme);
                        app.report_plugin_export_error(&kind, msg, cx);
                    }
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn request_artifact_source_for_plugin_export(
        &mut self,
        entry: SlotEntry,
        artifact_id: String,
        version: u64,
        title: String,
        artifact_type: &'static str,
        fetch: ArtifactSourceFetch,
        cx: &mut Context<Self>,
    ) {
        let row_id = self.active;
        let (source_action, payload) = match fetch {
            ArtifactSourceFetch::ExportMd => (
                "export",
                json!({
                    "action": "export",
                    "id": artifact_id,
                    "version": version,
                    "format": "md",
                }),
            ),
            ArtifactSourceFetch::ExportCsv { sheet } => (
                "export",
                json!({
                    "action": "export",
                    "id": artifact_id,
                    "version": version,
                    "format": "csv",
                    "sheet": sheet,
                }),
            ),
            ArtifactSourceFetch::ReadFile { path } => (
                "readFile",
                json!({
                    "action": "readFile",
                    "id": artifact_id,
                    "version": version,
                    "path": path,
                }),
            ),
        };
        if let Some(token) = self.send_service("artifacts", row_id, payload, cx) {
            self.live_artifacts.export_generation =
                self.live_artifacts.export_generation.wrapping_add(1);
            let generation = self.live_artifacts.export_generation;
            self.live_artifacts.export_error = None;
            self.live_artifacts.export_notice = None;
            self.live_export.source_fetch = Some(PendingSourceFetch {
                row_id,
                token,
                entry,
                title,
                artifact_id,
                version,
                artifact_type,
                generation,
                source_action,
            });
            cx.notify();
        } else {
            self.live_artifacts.export_error =
                Some(artifact_error_label("request_failed", self.theme).to_owned());
            cx.notify();
        }
    }

    fn dispatch_prepared_slot_export(
        &mut self,
        entry: SlotEntry,
        title: String,
        input: PreparedExportInput,
        kind: ExportKind,
        cx: &mut Context<Self>,
    ) {
        let row_id = self.active;
        let clean_title = truncate_title(&title);
        let (of, art_type) = match &kind {
            ExportKind::Conversation => ("conversation", None),
            ExportKind::Artifact { artifact_type, .. } => ("artifact", Some(*artifact_type)),
        };

        match input {
            PreparedExportInput::Inline(text) => {
                let mut payload = serde_json::Map::new();
                payload.insert("action".into(), json!("views.slotExport"));
                payload.insert("pluginId".into(), json!(entry.plugin_id));
                payload.insert("entryId".into(), json!(entry.id));
                payload.insert("of".into(), json!(of));
                payload.insert("title".into(), json!(clean_title));
                if let Some(ty) = art_type {
                    payload.insert("type".into(), json!(ty));
                }
                payload.insert("text".into(), json!(text));

                if let Some(token) = self.send_service("market", row_id, Value::Object(payload), cx)
                {
                    self.live_export.in_flight = Some(PendingSlotExport {
                        row_id,
                        token,
                        entry_key: entry.key,
                        entry_title: entry.title,
                        title: clean_title,
                        kind,
                    });
                    cx.notify();
                } else {
                    let msg =
                        export_error_message(&entry.title, "request_failed", None, self.theme);
                    self.report_plugin_export_error(&kind, msg, cx);
                }
            }
            PreparedExportInput::Chunked(chunks) => {
                let total_chunks = chunks.len();
                let mut payload = serde_json::Map::new();
                payload.insert("action".into(), json!("views.slotExportBegin"));
                payload.insert("pluginId".into(), json!(entry.plugin_id));
                payload.insert("entryId".into(), json!(entry.id));
                payload.insert("of".into(), json!(of));
                payload.insert("title".into(), json!(clean_title));
                if let Some(ty) = art_type {
                    payload.insert("type".into(), json!(ty));
                }
                payload.insert("totalChunks".into(), json!(total_chunks));

                if let Some(token) = self.send_service("market", row_id, Value::Object(payload), cx)
                {
                    self.live_export.upload = Some(ActiveUpload {
                        row_id,
                        token,
                        entry_key: entry.key,
                        entry_title: entry.title,
                        title: clean_title,
                        kind,
                        chunks,
                        upload_id: None,
                        stage: UploadStage::Begin,
                    });
                    cx.notify();
                } else {
                    let msg =
                        export_error_message(&entry.title, "request_failed", None, self.theme);
                    self.report_plugin_export_error(&kind, msg, cx);
                }
            }
        }
    }

    fn send_slot_export_abort(
        &mut self,
        row_id: usize,
        upload_id: Option<&str>,
        export_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if upload_id.is_none() && export_id.is_none() {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("views.slotExportAbort"));
        if let Some(uid) = upload_id {
            payload.insert("uploadId".into(), json!(uid));
        }
        if let Some(eid) = export_id {
            payload.insert("exportId".into(), json!(eid));
        }
        if let Some(token) = self.send_service("market", row_id, Value::Object(payload), cx) {
            self.live_export.abort_tokens.insert((row_id, token));
        }
    }

    /// Receives `artifacts` service responses (`export` / `readFile`) used to load full source
    /// text for an artifact plugin export. Wire into `artifacts_live.rs::receive_artifacts`.
    pub(crate) fn receive_artifact_plugin_export_source(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self
            .live_export
            .source_fetch
            .take_if(|p| token != 0 && p.token == token && p.row_id == id)
        else {
            return false;
        };
        let kind = ExportKind::Artifact {
            artifact_id: pending.artifact_id.clone(),
            version: pending.version,
            artifact_type: pending.artifact_type,
            generation: pending.generation,
        };
        if !self.artifact_export_still_current(&kind) {
            cx.notify();
            return true;
        }
        let val = match result {
            Ok(v) => v,
            Err(code) => {
                self.report_plugin_export_error(
                    &kind,
                    artifact_error_label(code, self.theme).to_owned(),
                    cx,
                );
                return true;
            }
        };
        let b64 = match pending.source_action {
            "readFile" => val.get("base64").and_then(Value::as_str).map(str::to_owned),
            _ => {
                if val.get("status").and_then(Value::as_str) == Some("ready") {
                    val.get("base64").and_then(Value::as_str).map(str::to_owned)
                } else {
                    None
                }
            }
        };
        let Some(base64) = b64 else {
            self.report_plugin_export_error(
                &kind,
                artifact_error_label("request_failed", self.theme).to_owned(),
                cx,
            );
            return true;
        };
        self.live_export.generation = self.live_export.generation.wrapping_add(1);
        let gen_id = self.live_export.generation;
        self.live_export.preparing = Some(PreparingExport {
            entry_key: pending.entry.key.clone(),
            kind: kind.clone(),
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let text = if base64.is_empty() {
                        String::new()
                    } else {
                        let bytes = decode_base64(&base64, MAX_SOURCE_TEXT_BYTES)
                            .ok_or("invalid_response")?;
                        String::from_utf8_lossy(&bytes).into_owned()
                    };
                    prepare_export_input(text)
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if app.live_export.generation != gen_id {
                    return;
                }
                app.live_export.preparing = None;
                if !app.artifact_export_still_current(&kind) || !app.services_ready() {
                    cx.notify();
                    return;
                }
                match prepared {
                    Ok(input) => {
                        app.dispatch_prepared_slot_export(
                            pending.entry,
                            pending.title,
                            input,
                            kind,
                            cx,
                        );
                    }
                    Err(code) => {
                        let msg = if code == "text_too_long" {
                            export_error_message(&pending.entry.title, code, None, app.theme)
                        } else {
                            artifact_error_label("invalid_response", app.theme).to_owned()
                        };
                        app.report_plugin_export_error(&kind, msg, cx);
                    }
                }
            });
        })
        .detach();
        true
    }

    /// Receives `market` service responses for `views.slotExport*` tokens.
    /// Wire into `market_live.rs::receive_market`.
    pub(crate) fn receive_plugin_export(
        &mut self,
        id: usize,
        token: u32,
        result: &Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if token == 0 {
            return false;
        }
        if self.live_export.abort_tokens.remove(&(id, token)) {
            return true;
        }
        if let Some(pending) = self
            .live_export
            .in_flight
            .take_if(|p| p.token == token && p.row_id == id)
        {
            self.handle_slot_export_result(
                pending.row_id,
                pending.entry_key,
                pending.entry_title,
                pending.title,
                pending.kind,
                "views.slotExport",
                result,
                cx,
            );
            return true;
        }
        if let Some(upload) = self
            .live_export
            .upload
            .take_if(|u| u.token == token && u.row_id == id)
        {
            self.handle_upload_response(upload, result, cx);
            return true;
        }
        if let Some(download) = self
            .live_export
            .download
            .take_if(|d| d.token == token && d.row_id == id && !d.writing_chunk)
        {
            self.handle_download_chunk_response(download, result, cx);
            return true;
        }
        false
    }

    fn handle_upload_response(
        &mut self,
        mut upload: ActiveUpload,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if let ExportKind::Artifact { .. } = &upload.kind
            && !self.artifact_export_still_current(&upload.kind)
        {
            let uid = upload.upload_id.as_deref();
            self.send_slot_export_abort(upload.row_id, uid, None, cx);
            cx.notify();
            return;
        }

        match upload.stage {
            UploadStage::Begin => {
                let val = match result {
                    Ok(v) => v,
                    Err(code) => {
                        let msg = export_error_message(&upload.entry_title, code, None, t);
                        self.report_plugin_export_error(&upload.kind, msg, cx);
                        return;
                    }
                };
                let Ok(resp) = serde_json::from_value::<WireSlotExportBeginResponse>(val.clone())
                else {
                    let msg =
                        export_error_message(&upload.entry_title, "invalid_response", None, t);
                    self.report_plugin_export_error(&upload.kind, msg, cx);
                    return;
                };
                let Some(upload_id) = resp.upload_id.filter(|s| {
                    !s.is_empty()
                        && resp.ok
                        && (resp.action.is_empty() || resp.action == "views.slotExportBegin")
                }) else {
                    let msg =
                        export_error_message(&upload.entry_title, "invalid_response", None, t);
                    self.report_plugin_export_error(&upload.kind, msg, cx);
                    return;
                };
                upload.upload_id = Some(upload_id);
                self.send_next_upload_step(upload, 0, cx);
            }
            UploadStage::Chunk(sent_idx) => {
                let val = match result {
                    Ok(v) => v,
                    Err(code) => {
                        let uid = upload.upload_id.as_deref();
                        self.send_slot_export_abort(upload.row_id, uid, None, cx);
                        let msg = export_error_message(&upload.entry_title, code, None, t);
                        self.report_plugin_export_error(&upload.kind, msg, cx);
                        return;
                    }
                };
                let Ok(resp) = serde_json::from_value::<WireSlotExportChunkResponse>(val.clone())
                else {
                    let uid = upload.upload_id.as_deref();
                    self.send_slot_export_abort(upload.row_id, uid, None, cx);
                    let msg =
                        export_error_message(&upload.entry_title, "invalid_response", None, t);
                    self.report_plugin_export_error(&upload.kind, msg, cx);
                    return;
                };
                if !resp.ok
                    || resp.index != Some(sent_idx)
                    || (!resp.action.is_empty() && resp.action != "views.slotExportChunk")
                {
                    let uid = upload.upload_id.as_deref();
                    self.send_slot_export_abort(upload.row_id, uid, None, cx);
                    let msg =
                        export_error_message(&upload.entry_title, "invalid_response", None, t);
                    self.report_plugin_export_error(&upload.kind, msg, cx);
                    return;
                }
                self.send_next_upload_step(upload, sent_idx + 1, cx);
            }
            UploadStage::Finish => {
                self.handle_slot_export_result(
                    upload.row_id,
                    upload.entry_key,
                    upload.entry_title,
                    upload.title,
                    upload.kind,
                    "views.slotExportFinish",
                    result,
                    cx,
                );
            }
        }
    }

    fn send_next_upload_step(
        &mut self,
        mut upload: ActiveUpload,
        next_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(upload_id) = upload.upload_id.clone() else {
            let msg = export_error_message(&upload.entry_title, "request_failed", None, self.theme);
            self.report_plugin_export_error(&upload.kind, msg, cx);
            return;
        };
        if next_idx < upload.chunks.len() {
            let chunk_text = std::mem::take(&mut upload.chunks[next_idx]);
            let payload = json!({
                "action": "views.slotExportChunk",
                "uploadId": upload_id,
                "index": next_idx,
                "text": chunk_text,
            });
            if let Some(token) = self.send_service("market", upload.row_id, payload, cx) {
                upload.token = token;
                upload.stage = UploadStage::Chunk(next_idx);
                self.live_export.upload = Some(upload);
                cx.notify();
            } else {
                self.send_slot_export_abort(upload.row_id, Some(&upload_id), None, cx);
                let msg =
                    export_error_message(&upload.entry_title, "request_failed", None, self.theme);
                self.report_plugin_export_error(&upload.kind, msg, cx);
            }
        } else {
            upload.chunks.clear();
            let payload = json!({
                "action": "views.slotExportFinish",
                "uploadId": upload_id,
            });
            if let Some(token) = self.send_service("market", upload.row_id, payload, cx) {
                upload.token = token;
                upload.stage = UploadStage::Finish;
                self.live_export.upload = Some(upload);
                cx.notify();
            } else {
                self.send_slot_export_abort(upload.row_id, Some(&upload_id), None, cx);
                let msg =
                    export_error_message(&upload.entry_title, "request_failed", None, self.theme);
                self.report_plugin_export_error(&upload.kind, msg, cx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_slot_export_result(
        &mut self,
        row_id: usize,
        entry_key: String,
        entry_title: String,
        title: String,
        kind: ExportKind,
        expected_action: &'static str,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let val = match result {
            Ok(v) => v,
            Err(code) => {
                if let ExportKind::Artifact { .. } = &kind
                    && !self.artifact_export_still_current(&kind)
                {
                    cx.notify();
                    return;
                }
                let msg = export_error_message(&entry_title, code, None, t);
                self.report_plugin_export_error(&kind, msg, cx);
                return;
            }
        };
        let Ok(resp) = serde_json::from_value::<WireSlotExportResponse>(val.clone()) else {
            let msg = export_error_message(&entry_title, "invalid_response", None, t);
            self.report_plugin_export_error(&kind, msg, cx);
            return;
        };
        if !resp.action.is_empty() && resp.action != expected_action {
            let msg = export_error_message(&entry_title, "invalid_response", None, t);
            self.report_plugin_export_error(&kind, msg, cx);
            return;
        }
        if let ExportKind::Artifact { .. } = &kind
            && !self.artifact_export_still_current(&kind)
        {
            if let Some(stream) = resp.stream.as_ref() {
                self.send_slot_export_abort(row_id, None, Some(&stream.export_id), cx);
            }
            cx.notify();
            return;
        }
        if !resp.ok {
            let err = resp.error.unwrap_or(WireExportError {
                code: "failed".to_owned(),
                detail: None,
            });
            let msg = export_error_message(&entry_title, &err.code, err.detail.as_deref(), t);
            self.report_plugin_export_error(&kind, msg, cx);
            return;
        }

        let suggested = sanitize_plugin_export_name(resp.name.as_deref(), &title);
        if let Some(stream) = resp.stream {
            if stream.export_id.is_empty()
                || stream.total_chunks == 0
                || stream.total_chunks > MAX_STREAM_CHUNKS
                || stream.total_bytes > MAX_PLUGIN_EXPORT_BYTES
            {
                if !stream.export_id.is_empty() {
                    self.send_slot_export_abort(row_id, None, Some(&stream.export_id), cx);
                }
                let err = if stream.total_bytes > MAX_PLUGIN_EXPORT_BYTES {
                    PluginExportSaveError::TooLarge
                } else {
                    PluginExportSaveError::DecodeFailed
                };
                self.report_plugin_export_error(&kind, save_error_label(err, t).to_owned(), cx);
                return;
            }
            self.begin_streamed_export_save_dialog(
                row_id,
                entry_key,
                entry_title,
                suggested,
                stream,
                kind,
                cx,
            );
            cx.notify();
            return;
        }

        if resp.content.len() > MAX_EXPORT_PARTS {
            self.report_plugin_export_error(
                &kind,
                save_error_label(PluginExportSaveError::TooLarge, t).to_owned(),
                cx,
            );
            return;
        }
        self.begin_inline_export_save_dialog(suggested, resp.content, kind, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_streamed_export_save_dialog(
        &mut self,
        row_id: usize,
        entry_key: String,
        entry_title: String,
        suggested: String,
        stream: WireExportStreamMeta,
        kind: ExportKind,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let dir = default_export_dir();
        let dialog = cx.prompt_for_new_path(&dir, Some(&suggested));
        self.live_export.generation = self.live_export.generation.wrapping_add(1);
        let gen_id = self.live_export.generation;
        self.live_export.stream_dialog = Some(PendingStreamDialog {
            entry_key: entry_key.clone(),
            kind: kind.clone(),
        });

        cx.spawn(async move |this, cx| {
            let chosen = match dialog.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) => {
                    let _ = this.update(cx, |app, cx| {
                        if app.live_export.generation == gen_id {
                            app.live_export.stream_dialog = None;
                        }
                        app.send_slot_export_abort(row_id, None, Some(&stream.export_id), cx);
                        cx.notify();
                    });
                    return;
                }
                _ => {
                    let _ = this.update(cx, |app, cx| {
                        if app.live_export.generation == gen_id {
                            app.live_export.stream_dialog = None;
                        }
                        app.send_slot_export_abort(row_id, None, Some(&stream.export_id), cx);
                        app.report_plugin_export_error(
                            &kind,
                            t.tr(
                                "Could not open the Save dialog.",
                                "无法打开系统保存对话框。",
                            )
                            .to_owned(),
                            cx,
                        );
                    });
                    return;
                }
            };

            let staged = cx
                .background_executor()
                .spawn(async move {
                    let dest = validate_plugin_export_destination(&chosen)?;
                    let tmp = create_staged_temp_file(&dest)?;
                    Ok::<(PathBuf, NamedTempFile), PluginExportSaveError>((dest, tmp))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.live_export.generation != gen_id {
                    app.send_slot_export_abort(row_id, None, Some(&stream.export_id), cx);
                    return;
                }
                app.live_export.stream_dialog = None;
                if !app.artifact_export_still_current(&kind) || !app.services_ready() {
                    app.send_slot_export_abort(row_id, None, Some(&stream.export_id), cx);
                    cx.notify();
                    return;
                }
                let (dest, tmp) = match staged {
                    Ok(pair) => pair,
                    Err(err) => {
                        app.send_slot_export_abort(row_id, None, Some(&stream.export_id), cx);
                        app.report_plugin_export_error(
                            &kind,
                            save_error_label(err, t).to_owned(),
                            cx,
                        );
                        return;
                    }
                };
                let download = ActiveDownload {
                    row_id,
                    token: 0,
                    export_id: stream.export_id,
                    total_chunks: stream.total_chunks,
                    next_index: 0,
                    bytes_written: 0,
                    entry_key,
                    entry_title,
                    suggested,
                    dest,
                    kind,
                    staging: Some(tmp),
                    writing_chunk: false,
                };
                app.request_next_download_chunk(download, cx);
            });
        })
        .detach();
    }

    fn request_next_download_chunk(
        &mut self,
        mut download: ActiveDownload,
        cx: &mut Context<Self>,
    ) {
        let payload = json!({
            "action": "views.slotExportRead",
            "exportId": download.export_id,
            "index": download.next_index,
        });
        if let Some(token) = self.send_service("market", download.row_id, payload, cx) {
            download.token = token;
            download.writing_chunk = false;
            self.live_export.download = Some(download);
            cx.notify();
        } else {
            let row_id = download.row_id;
            let export_id = download.export_id.clone();
            let kind = download.kind.clone();
            let entry_title = download.entry_title.clone();
            drop(download);
            self.send_slot_export_abort(row_id, None, Some(&export_id), cx);
            let msg = export_error_message(&entry_title, "request_failed", None, self.theme);
            self.report_plugin_export_error(&kind, msg, cx);
        }
    }

    fn handle_download_chunk_response(
        &mut self,
        mut download: ActiveDownload,
        result: &Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if let ExportKind::Artifact { .. } = &download.kind
            && !self.artifact_export_still_current(&download.kind)
        {
            let row_id = download.row_id;
            let export_id = download.export_id.clone();
            drop(download);
            self.send_slot_export_abort(row_id, None, Some(&export_id), cx);
            cx.notify();
            return;
        }
        let val = match result {
            Ok(v) => v,
            Err(code) => {
                let row_id = download.row_id;
                let export_id = download.export_id.clone();
                let kind = download.kind.clone();
                let entry_title = download.entry_title.clone();
                drop(download);
                self.send_slot_export_abort(row_id, None, Some(&export_id), cx);
                let msg = export_error_message(&entry_title, code, None, t);
                self.report_plugin_export_error(&kind, msg, cx);
                return;
            }
        };
        let Ok(resp) = serde_json::from_value::<WireSlotExportReadResponse>(val.clone()) else {
            let row_id = download.row_id;
            let export_id = download.export_id.clone();
            let kind = download.kind.clone();
            let entry_title = download.entry_title.clone();
            drop(download);
            self.send_slot_export_abort(row_id, None, Some(&export_id), cx);
            let msg = export_error_message(&entry_title, "invalid_response", None, t);
            self.report_plugin_export_error(&kind, msg, cx);
            return;
        };
        if !resp.ok || (!resp.action.is_empty() && resp.action != "views.slotExportRead") {
            let err = resp.error.unwrap_or(WireExportError {
                code: "failed".to_owned(),
                detail: None,
            });
            let row_id = download.row_id;
            let export_id = download.export_id.clone();
            let kind = download.kind.clone();
            let entry_title = download.entry_title.clone();
            drop(download);
            self.send_slot_export_abort(row_id, None, Some(&export_id), cx);
            let msg = export_error_message(&entry_title, &err.code, err.detail.as_deref(), t);
            self.report_plugin_export_error(&kind, msg, cx);
            return;
        }
        let Some(base64) = resp.base64 else {
            let row_id = download.row_id;
            let export_id = download.export_id.clone();
            let kind = download.kind.clone();
            let entry_title = download.entry_title.clone();
            drop(download);
            self.send_slot_export_abort(row_id, None, Some(&export_id), cx);
            let msg = export_error_message(&entry_title, "invalid_response", None, t);
            self.report_plugin_export_error(&kind, msg, cx);
            return;
        };
        let done = resp
            .done
            .unwrap_or(download.next_index + 1 >= download.total_chunks);
        let Some(tmp) = download.staging.take() else {
            let row_id = download.row_id;
            let export_id = download.export_id.clone();
            let kind = download.kind.clone();
            drop(download);
            self.send_slot_export_abort(row_id, None, Some(&export_id), cx);
            self.report_plugin_export_error(
                &kind,
                save_error_label(PluginExportSaveError::Io, t).to_owned(),
                cx,
            );
            return;
        };
        let dest = download.dest.clone();
        let remaining_budget = MAX_PLUGIN_EXPORT_BYTES.saturating_sub(download.bytes_written);
        let row_id = download.row_id;
        let export_id = download.export_id.clone();
        let kind = download.kind.clone();
        let suggested = download.suggested.clone();

        self.live_export.generation = self.live_export.generation.wrapping_add(1);
        let gen_id = self.live_export.generation;
        download.writing_chunk = true;
        self.live_export.download = Some(download);

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    append_and_maybe_finalize_stream_chunk(
                        tmp,
                        &base64,
                        dest,
                        done,
                        remaining_budget,
                    )
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.live_export.generation != gen_id {
                    if !done {
                        app.send_slot_export_abort(row_id, None, Some(&export_id), cx);
                    }
                    return;
                }
                let Some(mut dl) = app.live_export.download.take() else {
                    if !done {
                        app.send_slot_export_abort(row_id, None, Some(&export_id), cx);
                    }
                    return;
                };
                match outcome {
                    Ok(StreamChunkWriteOutcome::Continue(tmp, written)) => {
                        if !app.artifact_export_still_current(&kind) || !app.services_ready() {
                            drop(tmp);
                            app.send_slot_export_abort(row_id, None, Some(&export_id), cx);
                            cx.notify();
                            return;
                        }
                        dl.staging = Some(tmp);
                        dl.bytes_written = dl.bytes_written.saturating_add(written);
                        dl.next_index += 1;
                        if dl.next_index >= dl.total_chunks {
                            drop(dl);
                            app.send_slot_export_abort(row_id, None, Some(&export_id), cx);
                            app.report_plugin_export_error(
                                &kind,
                                save_error_label(PluginExportSaveError::DecodeFailed, t).to_owned(),
                                cx,
                            );
                            return;
                        }
                        app.request_next_download_chunk(dl, cx);
                    }
                    Ok(StreamChunkWriteOutcome::Finished(final_dest)) => {
                        let name = final_dest
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&suggested);
                        app.report_plugin_export_success(&kind, name, cx);
                    }
                    Err(err) => {
                        if !done {
                            app.send_slot_export_abort(row_id, None, Some(&export_id), cx);
                        }
                        app.report_plugin_export_error(
                            &kind,
                            save_error_label(err, t).to_owned(),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    fn artifact_export_still_current(&self, kind: &ExportKind) -> bool {
        let ExportKind::Artifact {
            artifact_id,
            version,
            generation,
            ..
        } = kind
        else {
            return true;
        };
        self.live.is_some()
            && self.page == Page::Artifacts
            && self.live_artifacts.export_generation == *generation
            && self.live_artifacts.selected_id.as_deref() == Some(artifact_id.as_str())
            && self.live_artifacts.detail.as_ref().is_some_and(|d| {
                d.summary.id == *artifact_id
                    && d.version == *version
                    && d.summary.deleted_at.is_none()
            })
    }

    fn report_plugin_export_success(
        &mut self,
        kind: &ExportKind,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if matches!(kind, ExportKind::Artifact { .. }) && self.artifact_export_still_current(kind) {
            self.live_artifacts.export_error = None;
            self.live_artifacts.export_notice = Some(if t.zh {
                format!("已导出文件：{name}")
            } else {
                format!("Exported file: {name}")
            });
        } else {
            self.notice(format!("{}“{name}”", t.tr("Exported ", "已导出")), cx);
        }
        cx.notify();
    }

    fn report_plugin_export_error(
        &mut self,
        kind: &ExportKind,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if matches!(kind, ExportKind::Artifact { .. }) && self.artifact_export_still_current(kind) {
            self.live_artifacts.export_notice = None;
            self.live_artifacts.export_error = Some(message);
        } else {
            self.notice(message, cx);
        }
        cx.notify();
    }

    fn begin_inline_export_save_dialog(
        &mut self,
        suggested: String,
        pieces: Vec<WireExportPiece>,
        kind: ExportKind,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        let dir = default_export_dir();
        let dialog = cx.prompt_for_new_path(&dir, Some(&suggested));

        cx.spawn(async move |this, cx| {
            let chosen = match dialog.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) => return,
                _ => {
                    let _ = this.update(cx, |app, cx| {
                        app.report_plugin_export_error(
                            &kind,
                            t.tr(
                                "Could not open the Save dialog.",
                                "无法打开系统保存对话框。",
                            )
                            .to_owned(),
                            cx,
                        );
                    });
                    return;
                }
            };

            let saved = cx
                .background_executor()
                .spawn(async move { decode_and_save_plugin_export(&chosen, &pieces) })
                .await;

            let _ = this.update(cx, |app, cx| match saved {
                Ok(dest) => {
                    let name = dest
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&suggested);
                    app.report_plugin_export_success(&kind, name, cx);
                }
                Err(err) => {
                    app.report_plugin_export_error(&kind, save_error_label(err, t).to_owned(), cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_slot_type_maps_text_kinds_and_skips_diagram_slides_and_canvas() {
        assert_eq!(artifact_slot_type(LiveKind::Document), Some("document"));
        assert_eq!(artifact_slot_type(LiveKind::Sheet), Some("sheet"));
        assert_eq!(artifact_slot_type(LiveKind::Web), Some("page"));
        assert_eq!(artifact_slot_type(LiveKind::Slides), None);
        assert_eq!(artifact_slot_type(LiveKind::Canvas), None);
        assert_eq!(artifact_slot_type(LiveKind::Diagram), None);
    }

    #[test]
    fn matches_export_when_checks_of_types_and_wildcards() {
        let empty = BTreeMap::new();
        assert!(matches_export_when(&empty, "conversation", None));
        assert!(matches_export_when(&empty, "artifact", Some("document")));

        let conv_only = BTreeMap::from([("of".to_owned(), vec!["conversation".to_owned()])]);
        assert!(matches_export_when(&conv_only, "conversation", None));
        assert!(!matches_export_when(
            &conv_only,
            "artifact",
            Some("document")
        ));

        let doc_or_page = BTreeMap::from([
            ("of".to_owned(), vec!["artifact".to_owned()]),
            (
                "types".to_owned(),
                vec!["document".to_owned(), "page".to_owned()],
            ),
        ]);
        assert!(matches_export_when(
            &doc_or_page,
            "artifact",
            Some("document")
        ));
        assert!(matches_export_when(&doc_or_page, "artifact", Some("page")));
        assert!(!matches_export_when(
            &doc_or_page,
            "artifact",
            Some("sheet")
        ));
        assert!(!matches_export_when(&doc_or_page, "conversation", None));

        let wildcard = BTreeMap::from([("types".to_owned(), vec!["text/*".to_owned()])]);
        assert!(matches_export_when(
            &wildcard,
            "artifact",
            Some("text/plain")
        ));
        assert!(!matches_export_when(
            &wildcard,
            "artifact",
            Some("image/png")
        ));
    }

    #[test]
    fn prepare_export_input_keeps_small_inline_and_splits_over_7mib_utf8_safely() {
        let small = "hello 世界 🚀".to_owned();
        assert_eq!(
            prepare_export_input(small.clone()),
            Ok(PreparedExportInput::Inline(small))
        );

        // Over 7 MiB multibyte UTF-8 input with CJK + 4-byte emoji + JSON-escaped chars.
        let unit = "记录🚀测试\n\"quote\"\\slash\n";
        let repeats = (8 * 1024 * 1024) / unit.len() + 1;
        let big = unit.repeat(repeats);
        assert!(big.len() > 7 * 1024 * 1024);

        let PreparedExportInput::Chunked(chunks) =
            prepare_export_input(big.clone()).expect("chunked")
        else {
            panic!("expected chunked input for >7 MiB text");
        };
        assert!(chunks.len() >= 16);
        for chunk in &chunks {
            assert!(chunk.len() <= INPUT_CHUNK_MAX_BYTES);
            let wire = json!({
                "action": "views.slotExportChunk",
                "uploadId": "0123456789abcdef0123456789abcdef",
                "index": 0,
                "text": chunk,
            });
            // Every chunk stays far below the 7 MiB local & remote packet cap.
            assert!(wire.to_string().len() < 7 * 1024 * 1024);
        }
        assert_eq!(chunks.concat(), big);

        // Exceeding UTF-16 limit fails cleanly with `text_too_long`.
        assert_eq!(
            prepare_export_input_with_limits("🚀".repeat(5), 4, 4, 8),
            Err("text_too_long")
        );
    }

    #[test]
    fn sanitize_name_and_destination_align_with_upstream_executable_rules() {
        assert_eq!(
            sanitize_plugin_export_name(None, "Sprint Plan"),
            "Sprint Plan.txt"
        );
        assert_eq!(
            sanitize_plugin_export_name(Some("report.pdf"), "Sprint"),
            "report.pdf"
        );
        assert_eq!(
            sanitize_plugin_export_name(Some("report.html"), "Sprint"),
            "report.html"
        );
        assert_eq!(
            sanitize_plugin_export_name(Some("evil.ps1"), "Sprint"),
            "evil.txt"
        );
        assert_eq!(
            sanitize_plugin_export_name(Some("run.webloc"), "Sprint"),
            "run.txt"
        );
        assert_eq!(
            sanitize_plugin_export_name(Some("CON.pdf"), "Sprint"),
            "Sprint.txt"
        );

        let dir = std::env::temp_dir();
        assert_eq!(
            validate_plugin_export_destination(Path::new("rel.pdf")),
            Err(PluginExportSaveError::InvalidDestination)
        );
        for blocked in ["run.exe", "run.js", "run.command", "run.desktop", "run.sh"] {
            assert_eq!(
                validate_plugin_export_destination(&dir.join(blocked)),
                Err(PluginExportSaveError::RejectedExtension)
            );
        }
        assert_eq!(
            validate_plugin_export_destination(&dir.join("..").join("x.pdf")),
            Err(PluginExportSaveError::InvalidDestination)
        );
        assert_eq!(
            validate_plugin_export_destination(&dir.join("NUL.txt")),
            Err(PluginExportSaveError::InvalidDestination)
        );
        for allowed in ["out.pdf", "page.html", "notes.md", "data.json"] {
            assert_eq!(
                validate_plugin_export_destination(&dir.join(allowed)).unwrap(),
                dir.join(allowed)
            );
        }
    }

    #[test]
    fn decode_and_save_joins_text_and_base64_chunks_without_overwrite() {
        let pieces = vec![
            WireExportPiece::Text {
                text: "Hello ".to_owned(),
            },
            WireExportPiece::Base64 {
                base64: "V29ybGQ=".to_owned(),
            },
        ];
        let joined = decode_plugin_export_content(&pieces, 64).expect("joined");
        assert_eq!(joined, b"Hello World");
        assert_eq!(
            decode_plugin_export_content(&pieces, 5),
            Err(PluginExportSaveError::TooLarge)
        );

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("exported.txt");
        let saved = decode_and_save_plugin_export(&target, &pieces).expect("saved");
        assert_eq!(saved, target);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "Hello World");
        assert_eq!(
            decode_and_save_plugin_export(&target, &pieces),
            Err(PluginExportSaveError::AlreadyExists)
        );
    }

    #[test]
    fn streamed_temp_file_writes_multi_chunks_atomically_and_cleans_up_on_abort() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("streamed.txt");
        let tmp = create_staged_temp_file(&dest).expect("staged tmp");

        // Multi-chunk UTF-8 across chunks (split mid-string on raw bytes, joined identically).
        let part1 = "第一块🎉";
        let part2 = "第二块🚀";
        let b1 = crate::base64::encode_base64(part1.as_bytes());
        let b2 = crate::base64::encode_base64(part2.as_bytes());

        let StreamChunkWriteOutcome::Continue(tmp, w1) =
            append_and_maybe_finalize_stream_chunk(tmp, &b1, dest.clone(), false, 1024)
                .expect("chunk 1")
        else {
            panic!("expected continue after chunk 1");
        };
        assert_eq!(w1, part1.len());
        assert!(!dest.exists());

        let StreamChunkWriteOutcome::Finished(final_dest) =
            append_and_maybe_finalize_stream_chunk(tmp, &b2, dest.clone(), true, 1024)
                .expect("chunk 2")
        else {
            panic!("expected finished after chunk 2");
        };
        assert_eq!(final_dest, dest);
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            format!("{part1}{part2}")
        );

        // Existing destination is never overwritten and temp file is cleaned up on error.
        let tmp2 = create_staged_temp_file(&dest).expect("staged tmp 2");
        let err = append_and_maybe_finalize_stream_chunk(tmp2, &b1, dest.clone(), true, 1024);
        assert!(matches!(err, Err(PluginExportSaveError::AlreadyExists)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // Corrupt base64 fails and drops temp file leaving zero stray files.
        let dest2 = dir.path().join("corrupt.bin");
        let tmp3 = create_staged_temp_file(&dest2).expect("staged tmp 3");
        let bad = append_and_maybe_finalize_stream_chunk(tmp3, "!!!bad!!!", dest2, false, 1024);
        assert!(matches!(bad, Err(PluginExportSaveError::DecodeFailed)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn state_clear_releases_all_phases_and_temp_files_without_leaks() {
        let entry = SlotEntry {
            plugin_id: "acme.pdf".to_owned(),
            plugin_name: "PDF Export".to_owned(),
            slot: "export.format".to_owned(),
            id: "pdf".to_owned(),
            key: "acme.pdf/pdf".to_owned(),
            title: "PDF (.pdf)".to_owned(),
            ..Default::default()
        };
        let mut state = State::default();
        assert!(!state.is_busy());
        assert_eq!(state.busy_artifact_entry_key("art_1", 2), None);

        state.source_fetch = Some(PendingSourceFetch {
            row_id: 0,
            token: 7,
            entry,
            title: "Spec".to_owned(),
            artifact_id: "art_1".to_owned(),
            version: 2,
            artifact_type: "document",
            generation: 1,
            source_action: "export",
        });
        assert!(state.is_busy());
        assert_eq!(
            state.busy_artifact_entry_key("art_1", 2),
            Some("acme.pdf/pdf")
        );
        assert_eq!(state.busy_artifact_entry_key("art_1", 3), None);

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("aborted.bin");
        let tmp = create_staged_temp_file(&dest).expect("tmp");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        state.download = Some(ActiveDownload {
            row_id: 0,
            token: 9,
            export_id: "0123456789abcdef0123456789abcdef".to_owned(),
            total_chunks: 4,
            next_index: 1,
            bytes_written: 100,
            entry_key: "acme.pdf/pdf".to_owned(),
            entry_title: "PDF".to_owned(),
            suggested: "aborted.bin".to_owned(),
            dest,
            kind: ExportKind::Conversation,
            staging: Some(tmp),
            writing_chunk: false,
        });
        state.abort_tokens.insert((0, 12));

        state.clear();
        assert!(!state.is_busy());
        assert!(state.abort_tokens.is_empty());
        assert_eq!(state.busy_artifact_entry_key("art_1", 2), None);
        // Staged NamedTempFile was dropped and deleted from disk.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
