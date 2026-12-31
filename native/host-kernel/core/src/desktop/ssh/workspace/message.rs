//! Message parsing, worktree validation, terminal mentions, and remote attachment staging.
//!
//! Mirrors `native/desktop/preview/live-protocol.ts` (`liveMessage`, `parseCreateWorktree`),
//! `native/desktop/preview/live-attachments.ts` (`parseAttachments`, `parseTerminalRefs`,
//! `stageAttachments`, `sendLiveMessage`), and `src/shared/attachments.ts`.

use std::collections::HashSet;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Map, Value, json};

use super::mentions::expand_computer_mentions;
use super::{
    HostPlatform, INVALID_PATH, INVALID_REQUEST, MAX_PROMPT_BYTES, OPERATION_RESTRICTED,
    PROJECT_UNAVAILABLE, TEXT_TOO_LONG, UNEXPECTED_FIELD, is_bidi_control, json_u64_opt, utf16_len,
};

const ATTACHMENT_LIMIT: usize = 20;
const MAX_TERMINAL_REFS_PER_MESSAGE: usize = 32;
const TERMINAL_ID_CHARS: usize = 128;
const TERMINAL_NAME_CHARS: usize = 256;
const MAX_ATTACHMENT_PATH_CHARS: usize = 4_096;
const MAX_WORKTREE_REPOSITORIES: usize = 8;

const ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
const IMAGE_BYTES: u64 = 3_932_160; // 3.75 MiB
const EMBED_BYTES: u64 = 256 * 1024;
const PROMPT_BYTES: u64 = 20 * 1024 * 1024;
const THUMB_CHARS: usize = 256 * 1024;
const MAX_BASE64_PER_COPY: usize = 4 * (IMAGE_BYTES as usize).div_ceil(3);

const TEXT_TYPES: &[&str] = &[
    "application/json",
    "application/xml",
    "application/yaml",
    "application/toml",
    "application/sql",
    "application/x-sh",
    "image/svg+xml",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TerminalMentionRef {
    pub(super) terminal_id: String,
    pub(super) name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AttachmentSelection {
    File {
        path: String,
        size: Option<u64>,
    },
    Image {
        path: String,
        size: Option<u64>,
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
        thumb: Option<String>,
        name: String,
        data: String,
    },
    Local,
    LocalImage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParsedLiveMessage {
    pub(super) text: String,
    pub(super) attachments: Vec<AttachmentSelection>,
    pub(super) terminal_refs: Vec<TerminalMentionRef>,
}

fn exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> Result<(), &'static str> {
    if obj.len() != expected.len() || !expected.iter().all(|k| obj.contains_key(*k)) {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn is_valid_attachment_id(id: &str) -> bool {
    let len = id.len();
    (1..=128).contains(&len)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_valid_thumb_data_url(raw: &str) -> bool {
    if utf16_len(raw) > THUMB_CHARS {
        return false;
    }
    let Some(rest) = raw
        .strip_prefix("data:image/png;base64,")
        .or_else(|| raw.strip_prefix("data:image/jpeg;base64,"))
        .or_else(|| raw.strip_prefix("data:image/webp;base64,"))
        .or_else(|| raw.strip_prefix("data:image/gif;base64,"))
    else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let trimmed = rest.trim_end_matches('=');
    let pad = rest.len() - trimmed.len();
    pad <= 2
        && !trimmed.is_empty()
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn parse_optional_thumb(obj: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    match obj.get("thumb") {
        None => Ok(None),
        Some(Value::String(s)) if is_valid_thumb_data_url(s) => Ok(Some(s.clone())),
        Some(_) => Err(INVALID_REQUEST),
    }
}

fn parse_attachment_selection(raw: &Value) -> Result<AttachmentSelection, &'static str> {
    let Some(obj) = raw.as_object() else {
        return Err(INVALID_REQUEST);
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return Err(INVALID_REQUEST);
    };
    match kind {
        "local" | "localImage" => {
            let has_thumb = kind == "localImage" && obj.contains_key("thumb");
            if has_thumb {
                exact_keys(obj, &["kind", "localPath", "size", "modified", "thumb"])?;
                let _ = parse_optional_thumb(obj)?;
            } else {
                exact_keys(obj, &["kind", "localPath", "size", "modified"])?;
            }
            let Some(local_path) = obj.get("localPath").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            if local_path.is_empty() || utf16_len(local_path) > MAX_ATTACHMENT_PATH_CHARS {
                return Err(INVALID_REQUEST);
            }
            let _ = json_u64_opt(obj.get("modified")).ok_or(INVALID_REQUEST)?;
            if kind == "local" && obj.get("size") == Some(&Value::Null) {
                return Ok(AttachmentSelection::Local);
            }
            let _ = json_u64_opt(obj.get("size")).ok_or(INVALID_REQUEST)?;
            Ok(if kind == "localImage" {
                AttachmentSelection::LocalImage
            } else {
                AttachmentSelection::Local
            })
        }
        "copy" => {
            exact_keys(obj, &["kind", "name", "data"])?;
            let Some(name) = obj.get("name").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            let Some(data) = obj.get("data").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            if utf16_len(name) > 255
                || name.contains('/')
                || name.contains('\\')
                || utf16_len(data) > MAX_BASE64_PER_COPY
            {
                return Err(INVALID_REQUEST);
            }
            Ok(AttachmentSelection::Copy {
                name: name.to_owned(),
                data: data.to_owned(),
            })
        }
        "picture" => {
            if obj.contains_key("thumb") {
                exact_keys(obj, &["kind", "name", "data", "thumb"])?;
            } else {
                exact_keys(obj, &["kind", "name", "data"])?;
            }
            let Some(name) = obj.get("name").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            let Some(data) = obj.get("data").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            if utf16_len(name) > 255
                || name.contains('/')
                || name.contains('\\')
                || utf16_len(data) > MAX_BASE64_PER_COPY
            {
                return Err(INVALID_REQUEST);
            }
            Ok(AttachmentSelection::Picture {
                thumb: parse_optional_thumb(obj)?,
                name: name.to_owned(),
                data: data.to_owned(),
            })
        }
        "folder" => {
            exact_keys(obj, &["kind", "path"])?;
            let Some(path) = obj.get("path").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            if utf16_len(path) > MAX_ATTACHMENT_PATH_CHARS {
                return Err(INVALID_REQUEST);
            }
            Ok(AttachmentSelection::Folder {
                path: path.to_owned(),
            })
        }
        "file" => {
            let has_size = obj.contains_key("size");
            let has_modified = obj.contains_key("modified");
            let size = if has_size || has_modified {
                exact_keys(obj, &["kind", "path", "size", "modified"])?;
                let s = json_u64_opt(obj.get("size")).ok_or(INVALID_REQUEST)?;
                let _ = json_u64_opt(obj.get("modified")).ok_or(INVALID_REQUEST)?;
                Some(s)
            } else {
                exact_keys(obj, &["kind", "path"])?;
                None
            };
            let Some(path) = obj.get("path").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            if utf16_len(path) > MAX_ATTACHMENT_PATH_CHARS {
                return Err(INVALID_REQUEST);
            }
            Ok(AttachmentSelection::File {
                path: path.to_owned(),
                size,
            })
        }
        "image" => {
            let has_size = obj.contains_key("size");
            let has_modified = obj.contains_key("modified");
            let has_thumb = obj.contains_key("thumb");
            let mut expected = vec!["kind", "path"];
            if has_size || has_modified {
                expected.push("size");
                expected.push("modified");
            }
            if has_thumb {
                expected.push("thumb");
            }
            exact_keys(obj, &expected)?;
            let thumb = if has_thumb {
                parse_optional_thumb(obj)?
            } else {
                None
            };
            let size = if has_size || has_modified {
                let s = json_u64_opt(obj.get("size")).ok_or(INVALID_REQUEST)?;
                let _ = json_u64_opt(obj.get("modified")).ok_or(INVALID_REQUEST)?;
                Some(s)
            } else {
                None
            };
            let Some(path) = obj.get("path").and_then(Value::as_str) else {
                return Err(INVALID_REQUEST);
            };
            if utf16_len(path) > MAX_ATTACHMENT_PATH_CHARS {
                return Err(INVALID_REQUEST);
            }
            Ok(AttachmentSelection::Image {
                path: path.to_owned(),
                size,
                thumb,
            })
        }
        _ => Err(INVALID_REQUEST),
    }
}

fn parse_attachments(raw: &Value) -> Result<Vec<AttachmentSelection>, &'static str> {
    let Some(arr) = raw.as_array() else {
        return Err(INVALID_REQUEST);
    };
    if arr.is_empty() || arr.len() > ATTACHMENT_LIMIT {
        return Err(INVALID_REQUEST);
    }
    let mut items = Vec::with_capacity(arr.len());
    let mut encoded_total: usize = 0;
    for entry in arr {
        let sel = parse_attachment_selection(entry)?;
        match &sel {
            AttachmentSelection::Copy { data, .. } | AttachmentSelection::Picture { data, .. } => {
                encoded_total = encoded_total.saturating_add(utf16_len(data));
            }
            _ => {}
        }
        items.push(sel);
    }
    if encoded_total > MAX_BASE64_PER_COPY + 4 * items.len() {
        return Err(INVALID_REQUEST);
    }
    Ok(items)
}

fn parse_terminal_refs(raw: &Value) -> Result<Vec<TerminalMentionRef>, &'static str> {
    let Some(arr) = raw.as_array() else {
        return Err(INVALID_REQUEST);
    };
    if arr.is_empty() || arr.len() > MAX_TERMINAL_REFS_PER_MESSAGE {
        return Err(INVALID_REQUEST);
    }
    let mut refs = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            return Err(INVALID_REQUEST);
        };
        exact_keys(obj, &["terminalId", "name"])?;
        let Some(terminal_id) = obj.get("terminalId").and_then(Value::as_str) else {
            return Err(INVALID_REQUEST);
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            return Err(INVALID_REQUEST);
        };
        if terminal_id.is_empty()
            || utf16_len(terminal_id) > TERMINAL_ID_CHARS
            || terminal_id.chars().any(char::is_control)
            || name.is_empty()
            || utf16_len(name) > TERMINAL_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(INVALID_REQUEST);
        }
        refs.push(TerminalMentionRef {
            terminal_id: terminal_id.to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(refs)
}

/// Parses `text`, optional `attachments`, `terminalRefs`, and `hostMentions` matching
/// `liveMessage` in `native/desktop/preview/live-protocol.ts`.
pub(super) fn parse_live_message(
    obj: &Map<String, Value>,
) -> Result<ParsedLiveMessage, &'static str> {
    let attachments = match obj.get("attachments") {
        None => Vec::new(),
        Some(v) => parse_attachments(v)?,
    };
    let terminal_refs = match obj.get("terminalRefs") {
        None => Vec::new(),
        Some(v) => parse_terminal_refs(v)?,
    };
    let raw_text = obj.get("text").and_then(Value::as_str);
    let host_mentions = obj.get("hostMentions");

    if host_mentions.is_none()
        && (!attachments.is_empty() || !terminal_refs.is_empty())
        && raw_text == Some("")
    {
        return Ok(ParsedLiveMessage {
            text: String::new(),
            attachments,
            terminal_refs,
        });
    }

    let Some(raw_text) = raw_text else {
        return Err(INVALID_REQUEST);
    };
    let text = match host_mentions {
        Some(raw_mentions) => expand_computer_mentions(raw_text, raw_mentions)?,
        None => raw_text.to_owned(),
    };
    if text.len() > MAX_PROMPT_BYTES {
        return Err(TEXT_TOO_LONG);
    }
    if text.trim().is_empty() {
        return Err(INVALID_REQUEST);
    }
    Ok(ParsedLiveMessage {
        text,
        attachments,
        terminal_refs,
    })
}

fn is_sensitive_segment(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    if lower == ".env" || lower.starts_with(".env.") {
        return true;
    }
    if matches!(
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
    ) {
        return true;
    }
    for ext in [".pem", ".key", ".p12", ".pfx"] {
        if lower.len() > ext.len() && lower.ends_with(ext) {
            return true;
        }
    }
    false
}

fn is_safe_attachment_rel_path(value: &str) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_ATTACHMENT_PATH_CHARS
        || value.starts_with('/')
        || value.ends_with('/')
        || value.contains('\\')
        || value.chars().any(|c| c.is_control() || is_bidi_control(c))
    {
        return false;
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    for segment in value.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || is_sensitive_segment(segment)
        {
            return false;
        }
    }
    true
}

fn safe_remote_project_path(
    project_path: &str,
    platform: HostPlatform,
) -> Result<(), &'static str> {
    if project_path.is_empty()
        || utf16_len(project_path) > MAX_ATTACHMENT_PATH_CHARS
        || project_path
            .chars()
            .any(|c| c.is_control() || is_bidi_control(c))
        || project_path.starts_with("//")
        || project_path.starts_with("\\\\")
        || project_path.starts_with("\\??\\")
    {
        return Err(OPERATION_RESTRICTED);
    }
    platform
        .validate_project_path(project_path)
        .map_err(|_| OPERATION_RESTRICTED)?;
    Ok(())
}

fn is_text_mime(mime: Option<&str>) -> bool {
    match mime {
        Some(m) => m.starts_with("text/") || TEXT_TYPES.contains(&m),
        None => false,
    }
}

fn prompt_share(att: &Map<String, Value>) -> u64 {
    let kind = att.get("type").and_then(Value::as_str).unwrap_or("");
    let size = json_u64_opt(att.get("size"));
    let mime = att.get("mimeType").and_then(Value::as_str);
    let animated = att.get("animated").and_then(Value::as_bool) == Some(true);
    match kind {
        "image" => {
            if animated {
                0
            } else {
                size.unwrap_or(0).saturating_mul(4).div_ceil(3)
            }
        }
        "text" => size.filter(|&s| s <= EMBED_BYTES).unwrap_or(0),
        "file" => {
            if is_text_mime(mime) {
                size.filter(|&s| s <= EMBED_BYTES).unwrap_or(0)
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// Validates and stages remote project attachments via `attachments.add`, rolling back via
/// `attachments.remove` on any failure.
///
/// Remote workspaces never read local disk (`local`/`localImage` -> `operation_restricted`).
/// Copied bytes are handed directly to the authenticated RPC stream.
pub(super) fn stage_remote_attachments<F>(
    items: &[AttachmentSelection],
    project_path: Option<&str>,
    platform: HostPlatform,
    prompt_text_bytes: usize,
    rpc: &mut F,
) -> Result<Vec<Value>, &'static str>
where
    F: FnMut(&str, Value, Option<Vec<u8>>) -> Result<Value, &'static str>,
{
    if items.is_empty() {
        return Ok(Vec::new());
    }

    let needs_project = items.iter().any(|item| {
        matches!(
            item,
            AttachmentSelection::File { .. }
                | AttachmentSelection::Image { .. }
                | AttachmentSelection::Folder { .. }
        )
    });
    let resolved_project = if needs_project {
        let p = project_path.ok_or(PROJECT_UNAVAILABLE)?;
        safe_remote_project_path(p, platform)?;
        Some(p)
    } else {
        None
    };

    // Preflight the entire batch before issuing any `attachments.add` RPC.
    struct Planned<'a> {
        item: &'a AttachmentSelection,
        rel_path: &'a str,
        basename: &'a str,
        thumb: Option<&'a str>,
        expected_size: Option<u64>,
        upload: Option<(&'static str, Vec<u8>)>,
    }

    let mut planned: Vec<Planned<'_>> = Vec::with_capacity(items.len());
    let mut preflight_total: u64 = 0;
    let mut copied_total = 0;

    for item in items {
        match item {
            AttachmentSelection::Local | AttachmentSelection::LocalImage => {
                return Err(OPERATION_RESTRICTED);
            }
            AttachmentSelection::Copy { name, data }
            | AttachmentSelection::Picture { name, data, .. } => {
                if !is_safe_attachment_rel_path(name) {
                    return Err(OPERATION_RESTRICTED);
                }
                let decoded = BASE64_STANDARD
                    .decode(data.as_bytes())
                    .map_err(|_| INVALID_REQUEST)?;
                if BASE64_STANDARD.encode(&decoded) != *data {
                    return Err(INVALID_REQUEST);
                }
                let size = decoded.len() as u64;
                copied_total += size;
                preflight_total += size;
                if copied_total > IMAGE_BYTES || preflight_total > ATTACHMENT_BYTES {
                    return Err(TEXT_TOO_LONG);
                }
                let mime = match crate::desktop::files::detect_image_mime(&decoded) {
                    Some(mime @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp")) => mime,
                    _ if matches!(item, AttachmentSelection::Picture { .. }) => {
                        return Err(INVALID_REQUEST);
                    }
                    _ if size <= EMBED_BYTES
                        && !decoded.contains(&0)
                        && std::str::from_utf8(&decoded).is_ok() =>
                    {
                        let text = std::str::from_utf8(&decoded).map_err(|_| INVALID_REQUEST)?;
                        if crate::desktop::files::redact_log_text(text) != text {
                            return Err(OPERATION_RESTRICTED);
                        }
                        "text/plain"
                    }
                    _ => "application/octet-stream",
                };
                planned.push(Planned {
                    item,
                    rel_path: name,
                    basename: name,
                    thumb: match item {
                        AttachmentSelection::Picture { thumb, .. } => thumb.as_deref(),
                        _ => None,
                    },
                    expected_size: Some(size),
                    upload: Some((mime, decoded)),
                });
            }
            AttachmentSelection::File { path, size } => {
                if !is_safe_attachment_rel_path(path) {
                    return Err(OPERATION_RESTRICTED);
                }
                let s = size.unwrap_or(0);
                preflight_total = preflight_total.saturating_add(s);
                if preflight_total > ATTACHMENT_BYTES {
                    return Err(TEXT_TOO_LONG);
                }
                let basename = path.rsplit('/').next().unwrap_or(path);
                planned.push(Planned {
                    item,
                    rel_path: path,
                    basename,
                    thumb: None,
                    expected_size: *size,
                    upload: None,
                });
            }
            AttachmentSelection::Image { path, size, thumb } => {
                if !is_safe_attachment_rel_path(path) {
                    return Err(OPERATION_RESTRICTED);
                }
                let s = size.unwrap_or(0);
                preflight_total = preflight_total.saturating_add(s);
                if s > IMAGE_BYTES || preflight_total > ATTACHMENT_BYTES {
                    return Err(TEXT_TOO_LONG);
                }
                let basename = path.rsplit('/').next().unwrap_or(path);
                planned.push(Planned {
                    item,
                    rel_path: path,
                    basename,
                    thumb: thumb.as_deref(),
                    expected_size: *size,
                    upload: None,
                });
            }
            AttachmentSelection::Folder { path } => {
                if !is_safe_attachment_rel_path(path) {
                    return Err(OPERATION_RESTRICTED);
                }
                let basename = path.rsplit('/').next().unwrap_or(path);
                planned.push(Planned {
                    item,
                    rel_path: path,
                    basename,
                    thumb: None,
                    expected_size: None,
                    upload: None,
                });
            }
        }
    }

    let mut staged: Vec<Value> = Vec::with_capacity(planned.len());
    let mut seen_ids: HashSet<String> = HashSet::with_capacity(planned.len());
    let mut actual_total: u64 = 0;
    let mut prompt_total: u64 = prompt_text_bytes as u64;

    for entry in planned {
        let thumb_val = entry
            .thumb
            .map_or(Value::Null, |t| Value::String(t.to_owned()));
        let (source, bytes) = match entry.upload {
            Some((mime, bytes)) => (
                json!({ "name":entry.basename,"mimeType":mime }),
                Some(bytes),
            ),
            None => (
                json!({ "projectPath": resolved_project, "path": entry.rel_path }),
                None,
            ),
        };
        let added = match rpc(
            "attachments.add",
            json!({"source":source,"thumb":thumb_val}),
            bytes,
        ) {
            Ok(val) => val,
            Err(code) => {
                release_remote_attachments(&staged, &mut |m, p| rpc(m, p, None));
                return Err(code);
            }
        };

        let validation: Result<(), &'static str> = (|| {
            let obj = added.as_object().ok_or(INVALID_REQUEST)?;
            let id = obj
                .get("id")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            if !is_valid_attachment_id(id) || !seen_ids.insert(id.to_owned()) {
                return Err(INVALID_REQUEST);
            }
            let att_name = obj
                .get("name")
                .and_then(Value::as_str)
                .ok_or(INVALID_PATH)?;
            let att_type = obj
                .get("type")
                .and_then(Value::as_str)
                .ok_or(INVALID_PATH)?;
            if att_name != entry.basename || obj.get("sent") != Some(&Value::Null) {
                return Err(INVALID_PATH);
            }
            let resolved_size = match entry.item {
                AttachmentSelection::Folder { .. } => {
                    if att_type != "folder" || obj.get("size") != Some(&Value::Null) {
                        return Err(INVALID_PATH);
                    }
                    0u64
                }
                AttachmentSelection::File { .. } => {
                    if !matches!(att_type, "file" | "image") {
                        return Err(INVALID_PATH);
                    }
                    let sz = json_u64_opt(obj.get("size")).ok_or(INVALID_PATH)?;
                    if let Some(exp) = entry.expected_size
                        && exp > 0
                        && sz != exp
                    {
                        return Err(INVALID_PATH);
                    }
                    sz
                }
                AttachmentSelection::Image { .. } => {
                    if att_type != "image" {
                        return Err(INVALID_PATH);
                    }
                    let sz = json_u64_opt(obj.get("size")).ok_or(INVALID_PATH)?;
                    if let Some(exp) = entry.expected_size
                        && exp > 0
                        && sz != exp
                    {
                        return Err(INVALID_PATH);
                    }
                    sz
                }
                AttachmentSelection::Copy { .. } | AttachmentSelection::Picture { .. } => {
                    let sz = json_u64_opt(obj.get("size")).ok_or(INVALID_PATH)?;
                    if Some(sz) != entry.expected_size
                        || !matches!(att_type, "file" | "text" | "image")
                        || matches!(entry.item, AttachmentSelection::Picture { .. })
                            && att_type != "image"
                    {
                        return Err(INVALID_PATH);
                    }
                    sz
                }
                _ => return Err(OPERATION_RESTRICTED),
            };

            actual_total = actual_total.saturating_add(resolved_size);
            let animated = obj.get("animated").and_then(Value::as_bool) == Some(true);
            if actual_total > ATTACHMENT_BYTES
                || (!animated && att_type == "image" && resolved_size > IMAGE_BYTES)
            {
                return Err(TEXT_TOO_LONG);
            }
            prompt_total = prompt_total.saturating_add(prompt_share(obj));
            if prompt_total > PROMPT_BYTES {
                return Err(TEXT_TOO_LONG);
            }
            Ok(())
        })();

        // Track before returning error so any post-add rejection releases the newly created record too.
        let added_id_present = added
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(is_valid_attachment_id);
        if added_id_present {
            staged.push(added.clone());
        }
        if let Err(code) = validation {
            release_remote_attachments(&staged, &mut |m, p| rpc(m, p, None));
            return Err(code);
        }
        if !added_id_present {
            release_remote_attachments(&staged, &mut |m, p| rpc(m, p, None));
            return Err(INVALID_REQUEST);
        }
    }

    Ok(staged)
}

pub(super) fn release_remote_attachments<F>(attachments: &[Value], rpc: &mut F)
where
    F: FnMut(&str, Value) -> Result<Value, &'static str>,
{
    for att in attachments {
        if let Some(id) = att.get("id").and_then(Value::as_str) {
            let _ = rpc("attachments.remove", json!({ "id": id }));
        }
    }
}

pub(super) fn build_user_content(
    text: &str,
    terminal_refs: &[TerminalMentionRef],
    attachments: &[Value],
) -> Vec<Value> {
    let mut content =
        Vec::with_capacity(usize::from(!text.is_empty()) + terminal_refs.len() + attachments.len());
    if !text.is_empty() {
        content.push(json!({ "type": "text", "text": text }));
    }
    for tref in terminal_refs {
        content.push(json!({
            "type": "ref",
            "ref": {
                "kind": "terminal",
                "terminalId": tref.terminal_id,
                "name": tref.name,
            }
        }));
    }
    for att in attachments {
        content.push(json!({
            "type": "ref",
            "ref": {
                "kind": "attachment",
                "attachment": att,
            }
        }));
    }
    content
}

fn has_git_ref_problem(name: &str, max_len: usize) -> bool {
    if name.is_empty()
        || utf16_len(name) > max_len
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.contains("//")
        || name.contains("..")
        || name.contains("@{")
    {
        return true;
    }
    name.chars().any(|c| {
        let code = c as u32;
        code <= 0x20
            || code == 0x7f
            || c.is_control()
            || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    })
}

fn has_branch_problem(branch: &str) -> bool {
    if has_git_ref_problem(branch, 255)
        || branch.starts_with('.')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch == "@"
    {
        return true;
    }
    for segment in branch.split('/') {
        if segment.is_empty() || segment.starts_with('.') || segment.ends_with(".lock") {
            return true;
        }
    }
    false
}

/// Validates `worktree` on `op: "create"` matching `parseCreateWorktree` in `live-protocol.ts`.
pub(super) fn parse_create_worktree(
    raw: &Value,
    platform: HostPlatform,
) -> Result<Value, &'static str> {
    let Some(obj) = raw.as_object() else {
        return Err(INVALID_REQUEST);
    };
    if obj.contains_key("path") {
        if obj.keys().any(|k| k != "path") {
            return Err(UNEXPECTED_FIELD);
        }
        let Some(wt_path) = obj.get("path").and_then(Value::as_str) else {
            return Err(INVALID_REQUEST);
        };
        platform
            .validate_project_path(wt_path)
            .map_err(|_| INVALID_REQUEST)?;
        return Ok(json!({ "path": wt_path }));
    }

    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "base" | "branch" | "repositories"))
    {
        return Err(UNEXPECTED_FIELD);
    }
    let Some(base) = obj.get("base").and_then(Value::as_str) else {
        return Err(INVALID_REQUEST);
    };
    if has_git_ref_problem(base, 256) {
        return Err(INVALID_REQUEST);
    }
    let mut out = Map::new();
    out.insert("base".to_owned(), Value::String(base.to_owned()));

    if let Some(branch_val) = obj.get("branch") {
        let Some(branch) = branch_val.as_str() else {
            return Err(INVALID_REQUEST);
        };
        if has_branch_problem(branch) {
            return Err(INVALID_REQUEST);
        }
        out.insert("branch".to_owned(), Value::String(branch.to_owned()));
    }

    if let Some(repos_val) = obj.get("repositories") {
        let Some(arr) = repos_val.as_array() else {
            return Err(INVALID_REQUEST);
        };
        if arr.is_empty() || arr.len() > MAX_WORKTREE_REPOSITORIES {
            return Err(INVALID_REQUEST);
        }
        let mut seen = HashSet::new();
        let mut repos = Vec::with_capacity(arr.len());
        for item in arr {
            let Some(repo_path) = item.as_str() else {
                return Err(INVALID_PATH);
            };
            platform.validate_project_path(repo_path)?;
            if seen.insert(repo_path.to_owned()) {
                repos.push(Value::String(repo_path.to_owned()));
            }
        }
        out.insert("repositories".to_owned(), Value::Array(repos));
    }

    Ok(Value::Object(out))
}
