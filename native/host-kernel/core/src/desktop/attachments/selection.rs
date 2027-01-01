//! Wire selection parsing, path/content validation, MIME detection, GIF animation
//! checks, text thumbnail generation, and safe disk verification for desktop attachments.
//!
//! Mirrors `native/desktop/preview/live-attachments.ts`, `src/shared/attachments.ts`,
//! `src/shared/image-info.ts`, and `src/agent-host/attachments.ts`.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Map, Value};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const ATTACHMENT_LIMIT: usize = 20;
pub const PROMPT_BYTES: u64 = 20 * 1024 * 1024;
pub const IMAGE_BYTES: u64 = 15 * 1024 * 1024 / 4; // 3.75 MiB (5 MiB in base64)
pub const ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
pub const THUMB_CHARS: usize = 256 * 1024;
pub const EMBED_BYTES: u64 = 256 * 1024;
pub const MEDIA_EMBED_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_HELD_IDS: usize = 200;
pub const MAX_READ_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_TERMINAL_REFS_PER_MESSAGE: usize = 32;
pub const TERMINAL_ID_CHARS: usize = 128;
pub const TERMINAL_NAME_CHARS: usize = 256;
pub const MAX_SAFE_INTEGER: u64 = (1_u64 << 53) - 1;
pub const REDACTED: &str = "<redacted>";

const MAX_PATH_U16: usize = 4_096;
const MAX_NAME_U16: usize = 255;
const MAX_COPY_BASE64_LEN: usize = 4 * (IMAGE_BYTES as usize).div_ceil(3);
const TEXT_PROBE_BYTES: usize = 8_000;
const PREVIEW_LINES: usize = 3;
const PREVIEW_LINE_CHARS: usize = 120;

pub const MODEL_IMAGE_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Local {
        local_path: String,
        size: Option<u64>,
        modified: u64,
    },
    LocalImage {
        local_path: String,
        size: u64,
        modified: u64,
        thumb: Option<String>,
    },
    File {
        path: String,
        size: Option<u64>,
        modified: Option<u64>,
    },
    Image {
        path: String,
        size: Option<u64>,
        modified: Option<u64>,
        thumb: Option<String>,
    },
    Folder {
        path: String,
    },
    Copy {
        name: String,
        data: String,
    },
    Picture {
        name: String,
        data: String,
        thumb: Option<String>,
    },
}

impl Selection {
    pub fn needs_project(&self) -> bool {
        matches!(
            self,
            Self::File { .. } | Self::Image { .. } | Self::Folder { .. }
        )
    }

    pub fn thumb(&self) -> Option<&str> {
        match self {
            Self::LocalImage { thumb, .. }
            | Self::Image { thumb, .. }
            | Self::Picture { thumb, .. } => thumb.as_deref(),
            _ => None,
        }
    }

    pub fn encoded_data_len(&self) -> usize {
        match self {
            Self::Copy { data, .. } | Self::Picture { data, .. } => data.len(),
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalMentionRef {
    pub terminal_id: String,
    pub name: String,
}

pub fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

pub fn sent_bytes(size: u64) -> u64 {
    size.saturating_mul(4).div_ceil(3)
}

pub fn is_valid_attachment_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

pub fn is_valid_thumb_data_url(value: &str) -> bool {
    if utf16_len(value) > THUMB_CHARS {
        return false;
    }
    let Some(rest) = value.strip_prefix("data:image/") else {
        return false;
    };
    let Some(b64) = rest
        .strip_prefix("png;base64,")
        .or_else(|| rest.strip_prefix("jpeg;base64,"))
        .or_else(|| rest.strip_prefix("webp;base64,"))
        .or_else(|| rest.strip_prefix("gif;base64,"))
    else {
        return false;
    };
    let body = b64
        .strip_suffix("==")
        .or_else(|| b64.strip_suffix('='))
        .unwrap_or(b64);
    !body.is_empty()
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

pub fn decode_canonical_base64(encoded: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = BASE64_STANDARD
        .decode(encoded)
        .map_err(|_| "invalid_request")?;
    if BASE64_STANDARD.encode(&bytes) != encoded {
        return Err("invalid_request");
    }
    Ok(bytes)
}

pub fn decode_bounded_image_base64(raw: &str, max_bytes: usize) -> Result<Vec<u8>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() % 4 != 0 {
        return Err("invalid_request");
    }
    let body = trimmed
        .strip_suffix("==")
        .or_else(|| trimmed.strip_suffix('='))
        .unwrap_or(trimmed);
    if !body
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return Err("invalid_request");
    }
    let max_encoded = max_bytes.div_ceil(3) * 4;
    if trimmed.len() > max_encoded {
        return Err("text_too_long");
    }
    let bytes = BASE64_STANDARD
        .decode(trimmed)
        .map_err(|_| "invalid_request")?;
    if bytes.is_empty() || bytes.len() > max_bytes {
        return Err("text_too_long");
    }
    Ok(bytes)
}

fn check_exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> Result<(), &'static str> {
    if obj.len() != expected.len() || !expected.iter().all(|key| obj.contains_key(*key)) {
        return Err("invalid_request");
    }
    Ok(())
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, &'static str> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or("invalid_request")
}

fn safe_u64(value: &Value) -> Option<u64> {
    if let Some(u) = value.as_u64() {
        return (u <= MAX_SAFE_INTEGER).then_some(u);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INTEGER as f64 {
            return Some(f as u64);
        }
    }
    None
}

fn safe_u64_field(obj: &Map<String, Value>, key: &str) -> Result<u64, &'static str> {
    obj.get(key).and_then(safe_u64).ok_or("invalid_request")
}

fn opt_thumb_field(obj: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    let Some(raw) = obj.get("thumb") else {
        return Ok(None);
    };
    let s = raw.as_str().ok_or("invalid_request")?;
    if !is_valid_thumb_data_url(s) {
        return Err("invalid_request");
    }
    Ok(Some(s.to_owned()))
}

pub fn parse_selection(value: &Value) -> Result<Selection, &'static str> {
    let item = value.as_object().ok_or("invalid_request")?;
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    match kind {
        "local" => {
            check_exact_keys(item, &["kind", "localPath", "size", "modified"])?;
            let local_path = str_field(item, "localPath")?;
            if local_path.is_empty() || utf16_len(local_path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            let modified = safe_u64_field(item, "modified")?;
            let size = match item.get("size") {
                Some(Value::Null) => None,
                Some(v) => Some(safe_u64(v).ok_or("invalid_request")?),
                None => return Err("invalid_request"),
            };
            Ok(Selection::Local {
                local_path: local_path.to_owned(),
                size,
                modified,
            })
        }
        "localImage" => {
            let has_thumb = item.contains_key("thumb");
            if has_thumb {
                check_exact_keys(item, &["kind", "localPath", "size", "modified", "thumb"])?;
            } else {
                check_exact_keys(item, &["kind", "localPath", "size", "modified"])?;
            }
            let local_path = str_field(item, "localPath")?;
            if local_path.is_empty() || utf16_len(local_path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            let modified = safe_u64_field(item, "modified")?;
            let size = safe_u64_field(item, "size")?;
            let thumb = opt_thumb_field(item)?;
            Ok(Selection::LocalImage {
                local_path: local_path.to_owned(),
                size,
                modified,
                thumb,
            })
        }
        "copy" => {
            check_exact_keys(item, &["kind", "name", "data"])?;
            let name = str_field(item, "name")?;
            if utf16_len(name) > MAX_NAME_U16 || name.contains(['/', '\\']) {
                return Err("invalid_request");
            }
            let data = str_field(item, "data")?;
            if data.len() > MAX_COPY_BASE64_LEN {
                return Err("invalid_request");
            }
            Ok(Selection::Copy {
                name: name.to_owned(),
                data: data.to_owned(),
            })
        }
        "picture" => {
            let has_thumb = item.contains_key("thumb");
            if has_thumb {
                check_exact_keys(item, &["kind", "name", "data", "thumb"])?;
            } else {
                check_exact_keys(item, &["kind", "name", "data"])?;
            }
            let thumb = opt_thumb_field(item)?;
            let name = str_field(item, "name")?;
            if utf16_len(name) > MAX_NAME_U16 || name.contains(['/', '\\']) {
                return Err("invalid_request");
            }
            let data = str_field(item, "data")?;
            if data.len() > MAX_COPY_BASE64_LEN {
                return Err("invalid_request");
            }
            Ok(Selection::Picture {
                name: name.to_owned(),
                data: data.to_owned(),
                thumb,
            })
        }
        "folder" => {
            check_exact_keys(item, &["kind", "path"])?;
            let path = str_field(item, "path")?;
            if utf16_len(path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            Ok(Selection::Folder {
                path: path.to_owned(),
            })
        }
        "file" => {
            let has_size = item.contains_key("size");
            let has_modified = item.contains_key("modified");
            let (size, modified) = if has_size || has_modified {
                check_exact_keys(item, &["kind", "path", "size", "modified"])?;
                (
                    Some(safe_u64_field(item, "size")?),
                    Some(safe_u64_field(item, "modified")?),
                )
            } else {
                check_exact_keys(item, &["kind", "path"])?;
                (None, None)
            };
            let path = str_field(item, "path")?;
            if utf16_len(path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            Ok(Selection::File {
                path: path.to_owned(),
                size,
                modified,
            })
        }
        "image" => {
            let has_size = item.contains_key("size");
            let has_modified = item.contains_key("modified");
            let has_thumb = item.contains_key("thumb");
            match (has_size || has_modified, has_thumb) {
                (true, true) => {
                    check_exact_keys(item, &["kind", "path", "size", "modified", "thumb"])?
                }
                (true, false) => check_exact_keys(item, &["kind", "path", "size", "modified"])?,
                (false, true) => check_exact_keys(item, &["kind", "path", "thumb"])?,
                (false, false) => check_exact_keys(item, &["kind", "path"])?,
            }
            let thumb = opt_thumb_field(item)?;
            let path = str_field(item, "path")?;
            if utf16_len(path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            let (size, modified) = if has_size || has_modified {
                (
                    Some(safe_u64_field(item, "size")?),
                    Some(safe_u64_field(item, "modified")?),
                )
            } else {
                (None, None)
            };
            Ok(Selection::Image {
                path: path.to_owned(),
                size,
                modified,
                thumb,
            })
        }
        _ => Err("invalid_request"),
    }
}

pub fn parse_attachments(value: &Value) -> Result<Vec<Selection>, &'static str> {
    let arr = value.as_array().ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > ATTACHMENT_LIMIT {
        return Err("invalid_request");
    }
    let mut items = Vec::with_capacity(arr.len());
    let mut encoded: usize = 0;
    for raw in arr {
        let item = parse_selection(raw)?;
        encoded = encoded.saturating_add(item.encoded_data_len());
        items.push(item);
    }
    let limit = MAX_COPY_BASE64_LEN.saturating_add(4 * items.len());
    if encoded > limit {
        return Err("invalid_request");
    }
    Ok(items)
}

pub fn parse_terminal_refs(value: &Value) -> Result<Vec<TerminalMentionRef>, &'static str> {
    let arr = value.as_array().ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > MAX_TERMINAL_REFS_PER_MESSAGE {
        return Err("invalid_request");
    }
    let mut refs = Vec::with_capacity(arr.len());
    for raw in arr {
        let item = raw.as_object().ok_or("invalid_request")?;
        check_exact_keys(item, &["terminalId", "name"])?;
        let terminal_id = str_field(item, "terminalId")?;
        let name = str_field(item, "name")?;
        if terminal_id.is_empty()
            || utf16_len(terminal_id) > TERMINAL_ID_CHARS
            || terminal_id.chars().any(char::is_control)
            || name.is_empty()
            || utf16_len(name) > TERMINAL_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err("invalid_request");
        }
        refs.push(TerminalMentionRef {
            terminal_id: terminal_id.to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(refs)
}

// ---------------------------------------------------------------------------
// Path, filename, and secret-name validation
// ---------------------------------------------------------------------------

pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split_once('.')
        .map_or(segment, |(head, _)| head.trim_end_matches(' '));
    let lower = stem.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) {
        return true;
    }
    if let Some(tail) = lower
        .strip_prefix("com")
        .or_else(|| lower.strip_prefix("lpt"))
    {
        let mut chars = tail.chars();
        if let (Some(d), None) = (chars.next(), chars.next()) {
            return matches!(d, '0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

fn is_git_or_short_alias(segment: &str) -> bool {
    if segment.eq_ignore_ascii_case(".git") {
        return true;
    }
    let bytes = segment.as_bytes();
    bytes.len() > 4
        && bytes[..4].eq_ignore_ascii_case(b"git~")
        && bytes[4..].iter().all(u8::is_ascii_digit)
}

fn is_sensitive_segment(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    if lower == ".env"
        || lower.starts_with(".env.")
        || matches!(
            lower.as_str(),
            ".npmrc"
                | ".netrc"
                | ".pypirc"
                | ".git-credentials"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "credentials.json"
        )
    {
        return true;
    }
    [".pem", ".key", ".p12", ".pfx"]
        .iter()
        .any(|ext| lower.len() > ext.len() && lower.ends_with(ext))
}

pub fn safe_name(value: &str) -> Result<(), &'static str> {
    if value.is_empty() || utf16_len(value) > MAX_PATH_U16 || value.contains('\\') {
        return Err("operation_restricted");
    }
    if value.chars().any(|c| {
        c.is_control() || is_bidi_control(c) || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
    }) {
        return Err("operation_restricted");
    }
    if crate::desktop::files::redact_log_text(value) != value {
        return Err("operation_restricted");
    }
    for part in value.split('/') {
        if part.is_empty()
            || utf16_len(part) > MAX_NAME_U16
            || part.ends_with('.')
            || part.ends_with(' ')
            || is_windows_device_name(part)
            || is_git_or_short_alias(part)
            || is_sensitive_segment(part)
        {
            return Err("operation_restricted");
        }
    }
    Ok(())
}

pub fn safe_remote_project_path(project_path: &str) -> Result<(), &'static str> {
    if project_path.is_empty()
        || utf16_len(project_path) > MAX_PATH_U16
        || project_path
            .chars()
            .any(|c| c.is_control() || is_bidi_control(c))
        || project_path.starts_with("//")
        || project_path.starts_with(r"\\")
        || project_path.starts_with(r"\??\")
    {
        return Err("operation_restricted");
    }
    let bytes = project_path.as_bytes();
    let is_posix_abs = project_path.starts_with('/');
    let is_win_abs = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if !is_posix_abs && !is_win_abs {
        return Err("operation_restricted");
    }
    Ok(())
}

pub fn is_allowed_absolute_root(path: &Path) -> bool {
    let Some(raw) = path.to_str() else {
        return false;
    };
    if raw.is_empty()
        || utf16_len(raw) > MAX_PATH_U16
        || raw.chars().any(|c| c.is_control() || is_bidi_control(c))
    {
        return false;
    }
    #[cfg(windows)]
    {
        let b = raw.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
    }
    #[cfg(not(windows))]
    {
        raw.starts_with('/') && !raw.starts_with("//")
    }
}

pub fn split_local_path(local_path: &str) -> Result<(PathBuf, String), &'static str> {
    if local_path.is_empty()
        || utf16_len(local_path) > MAX_PATH_U16
        || local_path
            .chars()
            .any(|c| c.is_control() || is_bidi_control(c))
    {
        return Err("operation_restricted");
    }
    #[cfg(windows)]
    {
        let bytes = local_path.as_bytes();
        if bytes.len() < 4
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || !matches!(bytes[2], b'\\' | b'/')
        {
            return Err("operation_restricted");
        }
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let root = PathBuf::from(format!("{drive}:\\"));
        let relative = local_path[3..].replace('\\', "/");
        Ok((root, relative))
    }
    #[cfg(not(windows))]
    {
        if !local_path.starts_with('/') || local_path.starts_with("//") || local_path.len() < 2 {
            return Err("operation_restricted");
        }
        let relative = &local_path[1..];
        let first = relative.split('/').next().unwrap_or_default();
        if matches!(first, "dev" | "proc" | "sys") {
            return Err("operation_restricted");
        }
        Ok((PathBuf::from("/"), relative.to_owned()))
    }
}

// ---------------------------------------------------------------------------
// MIME, image signature, animated GIF, text detection & thumbnails
// ---------------------------------------------------------------------------

pub fn model_image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

fn skip_gif_sub_blocks(bytes: &[u8], mut offset: usize) -> Option<usize> {
    while offset < bytes.len() {
        let size = usize::from(bytes[offset]);
        offset += 1;
        if size == 0 {
            return Some(offset);
        }
        offset = offset.checked_add(size)?;
        if offset > bytes.len() {
            return None;
        }
    }
    None
}

pub fn is_animated_gif(bytes: &[u8]) -> bool {
    if bytes.len() < 13 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return false;
    }
    let mut offset = 13_usize;
    let packed = bytes[10];
    if (packed & 0x80) != 0 {
        offset += 3 * (1_usize << ((packed & 0x07) + 1));
        if offset > bytes.len() {
            return false;
        }
    }
    let mut frames = 0_u32;
    while offset < bytes.len() {
        let introducer = bytes[offset];
        offset += 1;
        match introducer {
            0x3b => break,
            0x00 => continue,
            0x2c => {
                if offset + 9 > bytes.len() {
                    break;
                }
                let img_packed = bytes[offset + 8];
                offset += 9;
                if (img_packed & 0x80) != 0 {
                    offset += 3 * (1_usize << ((img_packed & 0x07) + 1));
                }
                if offset >= bytes.len() {
                    break;
                }
                frames += 1;
                if frames >= 2 {
                    return true;
                }
                offset += 1;
                let Some(next) = skip_gif_sub_blocks(bytes, offset) else {
                    break;
                };
                offset = next;
            }
            0x21 => {
                if offset >= bytes.len() {
                    break;
                }
                offset += 1;
                let Some(next) = skip_gif_sub_blocks(bytes, offset) else {
                    break;
                };
                offset = next;
            }
            _ => break,
        }
    }
    false
}

pub fn text_of(bytes: &[u8]) -> Option<&str> {
    let probe = &bytes[..bytes.len().min(TEXT_PROBE_BYTES)];
    if probe.contains(&0) {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

pub fn normalize_mime_alias(mime: &str) -> &str {
    match mime {
        "text/x-markdown" => "text/markdown",
        "text/x-python-script" => "text/x-python",
        other => other,
    }
}

pub fn is_text_type(mime_type: Option<&str>) -> bool {
    let Some(mime) = mime_type else {
        return false;
    };
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/xml"
                | "application/yaml"
                | "application/toml"
                | "application/sql"
                | "application/x-sh"
                | "image/svg+xml"
        )
}

pub fn image_extension_for_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some(".png"),
        "image/jpeg" => Some(".jpg"),
        "image/gif" => Some(".gif"),
        "image/webp" => Some(".webp"),
        _ => None,
    }
}

pub fn text_mime_for_ext(ext_dot_lower: &str) -> Option<&'static str> {
    match ext_dot_lower {
        ".txt" | ".log" => Some("text/plain"),
        ".md" | ".markdown" => Some("text/markdown"),
        ".csv" => Some("text/csv"),
        ".tsv" => Some("text/tab-separated-values"),
        ".html" | ".htm" => Some("text/html"),
        ".css" => Some("text/css"),
        ".js" | ".mjs" | ".cjs" | ".jsx" => Some("text/javascript"),
        ".ts" | ".tsx" | ".ets" => Some("text/x-typescript"),
        ".py" => Some("text/x-python"),
        ".go" => Some("text/x-go"),
        ".rs" => Some("text/x-rust"),
        ".java" => Some("text/x-java"),
        ".c" | ".h" => Some("text/x-c"),
        ".cpp" => Some("text/x-c++"),
        ".swift" => Some("text/x-swift"),
        ".json" => Some("application/json"),
        ".xml" => Some("application/xml"),
        ".yaml" | ".yml" => Some("application/yaml"),
        ".toml" => Some("application/toml"),
        ".sql" => Some("application/sql"),
        ".sh" => Some("application/x-sh"),
        ".svg" => Some("image/svg+xml"),
        _ => None,
    }
}

pub fn text_extension_for_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "text/plain" => Some(".txt"),
        "text/markdown" => Some(".md"),
        "text/csv" => Some(".csv"),
        "text/tab-separated-values" => Some(".tsv"),
        "text/html" => Some(".html"),
        "text/css" => Some(".css"),
        "text/javascript" => Some(".js"),
        "text/x-typescript" => Some(".ts"),
        "text/x-python" => Some(".py"),
        "text/x-go" => Some(".go"),
        "text/x-rust" => Some(".rs"),
        "text/x-java" => Some(".java"),
        "text/x-c" => Some(".c"),
        "text/x-c++" => Some(".cpp"),
        "text/x-swift" => Some(".swift"),
        "application/json" => Some(".json"),
        "application/xml" => Some(".xml"),
        "application/yaml" => Some(".yaml"),
        "application/toml" => Some(".toml"),
        "application/sql" => Some(".sql"),
        "application/x-sh" => Some(".sh"),
        "image/svg+xml" => Some(".svg"),
        _ => None,
    }
}

pub fn other_mime_for_ext(ext_dot_lower: &str) -> Option<&'static str> {
    match ext_dot_lower {
        ".pdf" => Some("application/pdf"),
        ".zip" => Some("application/zip"),
        ".gz" => Some("application/gzip"),
        ".tar" => Some("application/x-tar"),
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        ".avif" => Some("image/avif"),
        ".bmp" => Some("image/bmp"),
        ".heic" => Some("image/heic"),
        ".tif" | ".tiff" => Some("image/tiff"),
        ".mp3" => Some("audio/mpeg"),
        ".wav" => Some("audio/wav"),
        ".m4a" => Some("audio/mp4"),
        ".ogg" | ".opus" | ".oga" => Some("audio/ogg"),
        ".aac" => Some("audio/aac"),
        ".flac" => Some("audio/flac"),
        ".mp4" | ".m4v" => Some("video/mp4"),
        ".mov" => Some("video/quicktime"),
        ".webm" => Some("video/webm"),
        ".mkv" => Some("video/x-matroska"),
        ".avi" => Some("video/x-msvideo"),
        ".wmv" => Some("video/x-ms-wmv"),
        ".mpg" | ".mpeg" => Some("video/mpeg"),
        ".ogv" => Some("video/ogg"),
        ".docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        ".xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        ".pptx" => {
            Some("application/vnd.openxmlformats-officedocument.presentationml.presentation")
        }
        ".7z" => Some("application/x-7z-compressed"),
        ".rar" => Some("application/vnd.rar"),
        ".wasm" => Some("application/wasm"),
        _ => None,
    }
}

pub fn lowercase_dot_extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|ext| format!(".{}", ext.to_ascii_lowercase()))
        .unwrap_or_default()
}

pub fn binary_attachment_mime(name: &str) -> Option<&'static str> {
    let ext = lowercase_dot_extension(name);
    let mime = other_mime_for_ext(&ext)?;
    (!MODEL_IMAGE_TYPES.contains(&mime)).then_some(mime)
}

pub fn is_plain_extension(ext: &str) -> bool {
    let Some(rest) = ext.strip_prefix('.') else {
        return false;
    };
    !rest.is_empty()
        && rest.len() <= 16
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

pub fn prompt_share(kind: &str, mime_type: Option<&str>, size: Option<u64>, animated: bool) -> u64 {
    match kind {
        "image" => {
            if animated {
                0
            } else {
                sent_bytes(size.unwrap_or(0))
            }
        }
        "text" => match size {
            Some(s) if s <= EMBED_BYTES => s,
            _ => 0,
        },
        "file" => match size {
            Some(s) if is_text_type(mime_type) && s <= EMBED_BYTES => s,
            _ => 0,
        },
        _ => 0,
    }
}

pub fn line_count(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let bytes = text.as_bytes();
    let mut breaks = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            breaks += 1;
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else if bytes[i] == b'\n' {
            breaks += 1;
            i += 1;
        } else {
            i += 1;
        }
    }
    if bytes.ends_with(b"\n") || bytes.ends_with(b"\r") {
        breaks
    } else {
        breaks + 1
    }
}

fn cut_text_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let next = units + ch.len_utf16();
        if next > max_units {
            return &text[..end];
        }
        units = next;
        end = idx + ch.len_utf8();
    }
    text
}

fn encode_uri_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub fn text_thumb(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::with_capacity(PREVIEW_LINES);
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while lines.len() < PREVIEW_LINES && i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(cut_text_utf16(&text[start..i], PREVIEW_LINE_CHARS));
            i += if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                2
            } else {
                1
            };
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(cut_text_utf16(&text[start..i], PREVIEW_LINE_CHARS));
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if lines.len() < PREVIEW_LINES {
        lines.push(cut_text_utf16(&text[start..], PREVIEW_LINE_CHARS));
    }
    let joined = lines.join("\n");
    format!(
        "data:text/plain;charset=utf-8;lines={},{}",
        line_count(text),
        encode_uri_component(&joined)
    )
}

// ---------------------------------------------------------------------------
// Platform path normalization & verified disk inspection
// ---------------------------------------------------------------------------

pub fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

pub fn trim_trailing_sep(path: &str) -> &str {
    #[cfg(windows)]
    {
        let bytes = path.as_bytes();
        let min_len = if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
        {
            3
        } else {
            1
        };
        let mut end = path.len();
        while end > min_len && matches!(path.as_bytes()[end - 1], b'\\' | b'/') {
            end -= 1;
        }
        &path[..end]
    }
    #[cfg(not(windows))]
    {
        let mut end = path.len();
        while end > 1 && path.as_bytes()[end - 1] == b'/' {
            end -= 1;
        }
        &path[..end]
    }
}

pub fn normalize_canonical_path(path: PathBuf) -> Result<PathBuf, &'static str> {
    let raw = path.to_str().ok_or("operation_restricted")?;
    #[cfg(windows)]
    {
        let slashed = raw.replace('/', "\\");
        let bytes = slashed.as_bytes();
        if bytes.len() >= 8 && &bytes[..4] == br"\\?\" && bytes[4..8].eq_ignore_ascii_case(br"UNC\")
        {
            return Err("operation_restricted");
        }
        let stripped = slashed.strip_prefix(r"\\?\").unwrap_or(&slashed);
        if stripped.starts_with(r"\\") || stripped.starts_with(r"\??\") {
            return Err("operation_restricted");
        }
        Ok(PathBuf::from(trim_trailing_sep(stripped)))
    }
    #[cfg(not(windows))]
    {
        Ok(PathBuf::from(trim_trailing_sep(raw)))
    }
}

pub fn path_key(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    #[cfg(windows)]
    {
        let slashed = raw.replace('/', "\\");
        let stripped = slashed.strip_prefix(r"\\?\").unwrap_or(&slashed);
        Some(trim_trailing_sep(stripped).to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        Some(trim_trailing_sep(raw).to_owned())
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    matches!((path_key(a), path_key(b)), (Some(ka), Some(kb)) if ka == kb)
}

pub fn is_strictly_inside(child: &Path, root: &Path) -> bool {
    let (Some(child_key), Some(root_key)) = (path_key(child), path_key(root)) else {
        return false;
    };
    if child_key == root_key {
        return false;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let prefix = if root_key.ends_with(sep) {
        root_key
    } else {
        format!("{root_key}{sep}")
    };
    child_key.starts_with(&prefix)
}

pub struct CheckedDiskPath {
    pub canonical: PathBuf,
    pub modified_time: SystemTime,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    volume_serial: Option<u32>,
}

pub fn check_disk_path(
    root: &Path,
    relative: &str,
    expected_size: Option<u64>,
    expected_modified: Option<u64>,
    enforce_same_device: bool,
) -> Result<CheckedDiskPath, &'static str> {
    let mut current = root.to_path_buf();
    let mut info = fs::symlink_metadata(&current).map_err(|_| "invalid_path")?;
    if is_symlink_or_reparse(&info) || !info.is_dir() {
        return Err("operation_restricted");
    }

    #[cfg(unix)]
    let root_dev = {
        use std::os::unix::fs::MetadataExt as _;
        info.dev()
    };
    #[cfg(windows)]
    let root_volume = windows_volume_serial(&current);

    for part in relative.split('/') {
        if !info.is_dir() || is_symlink_or_reparse(&info) {
            return Err("operation_restricted");
        }
        current.push(part);
        info = fs::symlink_metadata(&current).map_err(|_| "invalid_path")?;
        if is_symlink_or_reparse(&info) {
            return Err("operation_restricted");
        }
        #[cfg(unix)]
        if enforce_same_device {
            use std::os::unix::fs::MetadataExt as _;
            if info.dev() != root_dev {
                return Err("operation_restricted");
            }
        }
        #[cfg(windows)]
        if enforce_same_device
            && let Some(expected_vol) = root_volume
            && windows_volume_serial(&current) != Some(expected_vol)
        {
            return Err("operation_restricted");
        }
    }

    let canonical =
        normalize_canonical_path(fs::canonicalize(&current).map_err(|_| "invalid_path")?)?;
    if !same_path(&canonical, &current) || !is_strictly_inside(&canonical, root) {
        return Err("operation_restricted");
    }

    let modified_time = info.modified().map_err(|_| "invalid_path")?;
    if let Some(expected_ms) = expected_modified
        && !mtime_matches(modified_time, expected_ms)
    {
        return Err("invalid_path");
    }

    match expected_size {
        None => {
            if !info.is_dir() {
                return Err("invalid_path");
            }
        }
        Some(size) => {
            if !info.is_file() || info.len() != size {
                return Err("invalid_path");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt as _;
                if info.nlink() != 1 {
                    return Err("invalid_path");
                }
            }
        }
    }

    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt as _;
        (info.dev(), info.ino())
    };

    Ok(CheckedDiskPath {
        canonical,
        modified_time,
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
        #[cfg(windows)]
        volume_serial: if enforce_same_device {
            root_volume
        } else {
            None
        },
    })
}

fn mtime_matches(actual: SystemTime, expected_ms: u64) -> bool {
    let Ok(duration) = actual.duration_since(UNIX_EPOCH) else {
        return false;
    };
    let actual_ms = duration.as_secs_f64() * 1000.0;
    (actual_ms - expected_ms as f64).abs() <= 1.0
}

pub fn open_no_follow(path: &Path, dir: bool) -> Result<File, &'static str> {
    let _ = dir;
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        opts.custom_flags(if dir {
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(if dir {
            libc::O_NOFOLLOW | libc::O_DIRECTORY
        } else {
            libc::O_NOFOLLOW
        });
    }
    opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if err.raw_os_error() == Some(libc::ELOOP) {
            return "operation_restricted";
        }
        if err.kind() == ErrorKind::PermissionDenied {
            "operation_restricted"
        } else {
            "invalid_path"
        }
    })
}

pub fn verify_dir_readable(checked: &CheckedDiskPath) -> Result<(), &'static str> {
    let dir = open_no_follow(&checked.canonical, true)?;
    let meta = dir.metadata().map_err(|_| "invalid_path")?;
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    if !meta.is_dir() {
        return Err("invalid_path");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.dev() != checked.dev || meta.ino() != checked.ino {
            return Err("operation_restricted");
        }
    }
    #[cfg(windows)]
    verify_windows_handle(&dir, &checked.canonical, checked.volume_serial, true)?;

    fs::read_dir(&checked.canonical).map_err(|err| {
        if err.kind() == ErrorKind::PermissionDenied {
            "operation_restricted"
        } else {
            "invalid_path"
        }
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let after = fs::symlink_metadata(&checked.canonical).map_err(|_| "invalid_path")?;
        if is_symlink_or_reparse(&after)
            || !after.is_dir()
            || after.dev() != checked.dev
            || after.ino() != checked.ino
        {
            return Err("operation_restricted");
        }
    }
    Ok(())
}

pub fn open_verified_file(
    checked: &CheckedDiskPath,
    expected_size: u64,
    expected_modified: u64,
) -> Result<File, &'static str> {
    let file = open_no_follow(&checked.canonical, false)?;
    let meta = file.metadata().map_err(|_| "invalid_path")?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    if meta.len() != expected_size {
        return Err("invalid_path");
    }
    let modified_time = meta.modified().map_err(|_| "invalid_path")?;
    if modified_time != checked.modified_time || !mtime_matches(modified_time, expected_modified) {
        return Err("invalid_path");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.dev() != checked.dev || meta.ino() != checked.ino {
            return Err("operation_restricted");
        }
        if meta.nlink() != 1 {
            return Err("invalid_path");
        }
    }
    #[cfg(windows)]
    verify_windows_handle(&file, &checked.canonical, checked.volume_serial, false)?;

    Ok(file)
}

pub fn read_exact_verified(
    mut file: File,
    expected_size: u64,
    expected_mtime: SystemTime,
) -> Result<Vec<u8>, &'static str> {
    let mut data = Vec::with_capacity(expected_size.min(ATTACHMENT_BYTES) as usize);
    (&mut file)
        .take(expected_size.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|_| "invalid_path")?;
    if data.len() as u64 != expected_size {
        return Err("invalid_path");
    }
    let after = file.metadata().map_err(|_| "invalid_path")?;
    if after.len() != expected_size
        || after.modified().map_err(|_| "invalid_path")? != expected_mtime
    {
        return Err("invalid_path");
    }
    Ok(data)
}

#[cfg(windows)]
fn windows_volume_serial(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is checked before wrapping.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            share,
            std::ptr::null(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: `raw` is a valid newly opened handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain Win32 C struct.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is valid and `info` is writable.
    if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    (info.dwVolumeSerialNumber != 0).then_some(info.dwVolumeSerialNumber)
}

#[cfg(windows)]
fn verify_windows_handle(
    file: &File,
    expected_path: &Path,
    expected_volume: Option<u32>,
    expect_dir: bool,
) -> Result<(), &'static str> {
    use std::os::windows::{ffi::OsStringExt as _, io::AsRawHandle as _};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_NAME_NORMALIZED, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    };

    let handle = file.as_raw_handle();
    // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain Win32 C struct.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let mut buf = vec![0_u16; 32_768];
    // SAFETY: `handle` stays open for this call and both output buffers are writable.
    let len = unsafe {
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return Err("invalid_path");
        }
        GetFinalPathNameByHandleW(
            handle,
            buf.as_mut_ptr(),
            buf.len() as u32,
            FILE_NAME_NORMALIZED,
        )
    } as usize;

    if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err("operation_restricted");
    }
    let is_dir = (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
    if expect_dir != is_dir {
        return Err(if expect_dir {
            "invalid_path"
        } else {
            "operation_restricted"
        });
    }
    if !expect_dir && info.nNumberOfLinks != 1 {
        return Err("invalid_path");
    }
    if let Some(vol) = expected_volume
        && info.dwVolumeSerialNumber != vol
    {
        return Err("operation_restricted");
    }
    if len == 0 || len >= buf.len() {
        return Err("operation_restricted");
    }
    let actual = normalize_canonical_path(std::ffi::OsString::from_wide(&buf[..len]).into())?;
    if !same_path(&actual, expected_path) {
        return Err("operation_restricted");
    }
    Ok(())
}
