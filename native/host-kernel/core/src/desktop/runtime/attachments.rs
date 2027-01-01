//! Validated resolution of GPUI `Submission` wire attachments into local paths
//! for a Rust agent `Turn`.
//!
//! Mirrors `native/desktop/src/composer/attachments/selection.rs`,
//! `native/desktop/preview/live-attachments.ts`, and `src/agent-host/attachments.ts`:
//! all schema, path-scope, symlink, hardlink, stat-snapshot, image-signature,
//! secret-redaction, and size/prompt-budget checks complete before any temporary
//! file is created on disk. Materialized temporary files are owned by
//! [`Attachments`] and removed on drop.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Map, Value};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tempfile::TempDir;

const ATTACHMENT_LIMIT: usize = 20;
const MAX_PROMPT_U16: usize = 256 * 1024;
const MAX_PATH_U16: usize = 4_096;
const MAX_NAME_U16: usize = 255;
const IMAGE_BYTES: u64 = 15 * 1024 * 1024 / 4;
const ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
const PROMPT_BYTES: u64 = 20 * 1024 * 1024;
const EMBED_BYTES: u64 = 256 * 1024;
const THUMB_CHARS: usize = 256 * 1024;
const MAX_COPY_BASE64_LEN: usize = 4 * (IMAGE_BYTES as usize).div_ceil(3);
const MAX_SAFE_INTEGER: u64 = (1_u64 << 53) - 1;
const TEXT_PROBE_BYTES: usize = 8_000;

/// Validated file and image paths for a local Rust agent `Turn`.
///
/// Retains the temporary directory guard for any materialized wire copies or
/// pasted images; dropping `Attachments` deletes those temporary files.
#[derive(Debug, Default)]
pub struct Attachments {
    pub files: Vec<PathBuf>,
    pub images: Vec<PathBuf>,
    _temp_dir: Option<TempDir>,
}

impl Attachments {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.images.is_empty()
    }
}

enum WireSelection {
    Local {
        local_path: String,
        size: Option<u64>,
        modified: u64,
        image: bool,
    },
    Project {
        path: String,
        size: u64,
        modified: u64,
        image: bool,
    },
    Folder {
        path: String,
    },
    Copy {
        name: String,
        data: String,
        require_image: bool,
    },
}

enum PreflightItem {
    Folder {
        local_root: Option<PathBuf>,
        relative: String,
        modified: Option<u64>,
    },
    File {
        local_root: Option<PathBuf>,
        relative: String,
        size: u64,
        modified: u64,
        image: bool,
    },
    Temp {
        name: String,
        bytes: Vec<u8>,
        image: bool,
    },
}

struct ParsedSubmission {
    prompt_bytes: u64,
    items: Vec<PreflightItem>,
}

enum ResolvedItem {
    Disk {
        path: PathBuf,
        image: bool,
    },
    Temp {
        name: String,
        bytes: Vec<u8>,
        image: bool,
    },
}

/// Validates a serialized GPUI `Submission` without filesystem IO or temporary
/// writes. Returns `Ok(false)` for plain text submissions, `Ok(true)` when
/// supported attachment media fields are present, or a concrete error if
/// the submission still contains unresolved references or session actions.
pub fn eligible(data: &Value) -> Result<bool, &'static str> {
    Ok(!parse_submission(data)?.items.is_empty())
}

fn add_prompt_bytes(prompt_bytes: &mut u64, delta: u64) -> Result<(), &'static str> {
    *prompt_bytes = prompt_bytes.saturating_add(delta);
    if *prompt_bytes > PROMPT_BYTES {
        return Err("text_too_long");
    }
    Ok(())
}

fn parse_submission(data: &Value) -> Result<ParsedSubmission, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "text" | "attachments" | "terminalRefs" | "hostMentions" | "quickReply" | "unarchive"
        ) {
            return Err("invalid_request");
        }
    }

    let text = obj
        .get("text")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if text.contains('\0') || utf16_len(text) > MAX_PROMPT_U16 {
        return Err("invalid_request");
    }

    // Validate the whole envelope before reading media. Context references
    // and lifecycle actions must be resolved before a plain turn can use it.
    let mut unresolved = None;
    for key in ["terminalRefs", "hostMentions"] {
        if let Some(val) = obj.get(key) {
            if val.as_array().is_none_or(Vec::is_empty) {
                return Err("invalid_request");
            }
            unresolved = Some("unresolved_reference");
        }
    }
    for (key, reason) in [
        ("quickReply", "invalid_entry"),
        ("unarchive", "session_closed"),
    ] {
        if let Some(val) = obj.get(key) {
            if val.as_bool() != Some(true) {
                return Err("invalid_request");
            }
            unresolved = Some(reason);
        }
    }
    if let Some(reason) = unresolved {
        return Err(reason);
    }

    let Some(raw_attachments) = obj.get("attachments") else {
        if text.trim().is_empty() {
            return Err("invalid_request");
        }
        return Ok(ParsedSubmission {
            prompt_bytes: text.len() as u64,
            items: Vec::new(),
        });
    };

    if !text.is_empty() && text.trim().is_empty() {
        return Err("invalid_request");
    }

    let selections = parse_attachments(raw_attachments)?;
    let mut prompt_bytes = text.len() as u64;
    let mut copies_bytes = 0_u64;
    let mut total_bytes = 0_u64;
    let mut items = Vec::with_capacity(selections.len());

    for selection in selections {
        let item = match selection {
            WireSelection::Folder { path } => {
                safe_name(&path)?;
                PreflightItem::Folder {
                    local_root: None,
                    relative: path,
                    modified: None,
                }
            }
            WireSelection::Project {
                path,
                size,
                modified,
                image,
            } => {
                safe_name(&path)?;
                if image {
                    check_image_budget(size, &mut total_bytes)?;
                }
                PreflightItem::File {
                    local_root: None,
                    relative: path,
                    size,
                    modified,
                    image,
                }
            }
            WireSelection::Local {
                local_path,
                size,
                modified,
                image,
            } => {
                let (root, relative) = split_local_path(&local_path)?;
                safe_name(&relative)?;
                match size {
                    Some(size) => {
                        if image {
                            check_image_budget(size, &mut total_bytes)?;
                        }
                        PreflightItem::File {
                            local_root: Some(root),
                            relative,
                            size,
                            modified,
                            image,
                        }
                    }
                    None => PreflightItem::Folder {
                        local_root: Some(root),
                        relative,
                        modified: Some(modified),
                    },
                }
            }
            WireSelection::Copy {
                name,
                data,
                require_image,
            } => validate_copy(
                name,
                data,
                require_image,
                &mut copies_bytes,
                &mut total_bytes,
                &mut prompt_bytes,
            )?,
        };
        items.push(item);
    }

    Ok(ParsedSubmission {
        prompt_bytes,
        items,
    })
}

fn check_image_budget(size: u64, total_bytes: &mut u64) -> Result<(), &'static str> {
    if size > IMAGE_BYTES {
        return Err("text_too_long");
    }
    *total_bytes = total_bytes.saturating_add(size);
    if *total_bytes > ATTACHMENT_BYTES {
        return Err("text_too_long");
    }
    Ok(())
}

fn validate_copy(
    name: String,
    data: String,
    require_image: bool,
    copies_bytes: &mut u64,
    total_bytes: &mut u64,
    prompt_bytes: &mut u64,
) -> Result<PreflightItem, &'static str> {
    safe_name(&name)?;
    let bytes = decode_canonical_base64(&data)?;
    let size = bytes.len() as u64;
    *copies_bytes = copies_bytes.saturating_add(size);
    *total_bytes = total_bytes.saturating_add(size);
    if *copies_bytes > IMAGE_BYTES || *total_bytes > ATTACHMENT_BYTES {
        return Err("text_too_long");
    }
    if let Some(mime) = model_image_type(&bytes) {
        let animated = mime == "image/gif" && is_animated_gif(&bytes);
        let name = ensure_image_extension(&name, mime);
        if !animated {
            add_prompt_bytes(prompt_bytes, sent_bytes(size))?;
        }
        Ok(PreflightItem::Temp {
            name,
            bytes,
            image: !animated,
        })
    } else if require_image {
        Err("invalid_request")
    } else {
        if size <= EMBED_BYTES
            && let Some(decoded) = text_of(&bytes)
        {
            if crate::desktop::files::redact_log_text(decoded) != decoded {
                return Err("operation_restricted");
            }
            if !has_binary_attachment_mime(&name) {
                add_prompt_bytes(prompt_bytes, size)?;
            }
        }
        Ok(PreflightItem::Temp {
            name,
            bytes,
            image: false,
        })
    }
}

/// Validates a full serialized GPUI `Submission` and resolves its attachments
/// into local file and image paths suitable for `Turn`.
pub fn prepare(profile: &Path, cwd: &Path, data: &Value) -> Result<Attachments, &'static str> {
    let parsed = parse_submission(data)?;
    if parsed.items.is_empty() {
        return Ok(Attachments::default());
    }

    let mut prompt_bytes = parsed.prompt_bytes;
    let mut resolved = Vec::with_capacity(parsed.items.len());
    let mut project_root: Option<PathBuf> = None;

    // Phase 1: validate every selection in the batch with zero filesystem writes.
    for item in parsed.items {
        match item {
            PreflightItem::Folder {
                local_root,
                relative,
                modified,
            } => {
                let (root, same_dev) = match local_root.as_deref() {
                    Some(r) => (r, false),
                    None => (
                        verified_project_root(&mut project_root, profile, cwd)?,
                        true,
                    ),
                };
                let checked = check_disk_path(root, &relative, None, modified, same_dev)?;
                verify_dir_readable(&checked)?;
                resolved.push(ResolvedItem::Disk {
                    path: checked.canonical,
                    image: false,
                });
            }
            PreflightItem::File {
                local_root,
                relative,
                size,
                modified,
                image,
            } => {
                let (root, same_dev) = match local_root.as_deref() {
                    Some(r) => (r, false),
                    None => (
                        verified_project_root(&mut project_root, profile, cwd)?,
                        true,
                    ),
                };
                let checked =
                    check_disk_path(root, &relative, Some(size), Some(modified), same_dev)?;
                let file = open_verified_file(&checked, size, modified)?;
                let as_image = if image {
                    let animated =
                        inspect_disk_image(file, &checked.canonical, size, checked.modified_time)?;
                    if !animated {
                        add_prompt_bytes(&mut prompt_bytes, sent_bytes(size))?;
                    }
                    !animated
                } else {
                    let share = inspect_disk_file(
                        file,
                        &checked.canonical,
                        size,
                        checked.modified_time,
                        local_root.is_some(),
                    )?;
                    add_prompt_bytes(&mut prompt_bytes, share)?;
                    false
                };
                resolved.push(ResolvedItem::Disk {
                    path: checked.canonical,
                    image: as_image,
                });
            }
            PreflightItem::Temp { name, bytes, image } => {
                resolved.push(ResolvedItem::Temp { name, bytes, image });
            }
        }
    }

    let needs_temp = resolved
        .iter()
        .any(|item| matches!(item, ResolvedItem::Temp { .. }));

    // Phase 2: materialize temporary copies/images only after all checks pass.
    let temp_dir = if needs_temp {
        Some(create_temp_dir(profile)?)
    } else {
        None
    };

    let mut files = Vec::new();
    let mut images = Vec::new();
    for (idx, item) in resolved.into_iter().enumerate() {
        let (path, is_image) = match item {
            ResolvedItem::Disk { path, image } => (path, image),
            ResolvedItem::Temp { name, bytes, image } => {
                let dir = temp_dir.as_ref().ok_or("request_failed")?;
                (write_temp_file(dir.path(), idx, &name, &bytes)?, image)
            }
        };
        if is_image {
            images.push(path);
        } else {
            files.push(path);
        }
    }

    Ok(Attachments {
        files,
        images,
        _temp_dir: temp_dir,
    })
}

fn parse_attachments(value: &Value) -> Result<Vec<WireSelection>, &'static str> {
    let arr = value.as_array().ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > ATTACHMENT_LIMIT {
        return Err("invalid_request");
    }
    let mut items = Vec::with_capacity(arr.len());
    let mut encoded_total: usize = 0;
    for raw in arr {
        let item = parse_selection(raw)?;
        if let WireSelection::Copy { data, .. } = &item {
            encoded_total = encoded_total.saturating_add(data.len());
        }
        items.push(item);
    }
    let limit = MAX_COPY_BASE64_LEN.saturating_add(4 * items.len());
    if encoded_total > limit {
        return Err("invalid_request");
    }
    Ok(items)
}

fn parse_selection(value: &Value) -> Result<WireSelection, &'static str> {
    let item = value.as_object().ok_or("invalid_request")?;
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    match kind {
        "local" | "localImage" => {
            let image = kind == "localImage";
            let opt: &[&str] = if image { &["thumb"] } else { &[] };
            check_keys(item, &["kind", "localPath", "size", "modified"], opt)?;
            if let Some(thumb) = item.get("thumb") {
                check_thumb(thumb)?;
            }
            let local_path = str_field(item, "localPath")?;
            if local_path.is_empty() || utf16_len(local_path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            let size = match item.get("size") {
                Some(Value::Null) if !image => None,
                Some(v) => Some(json_safe_u64(v).ok_or("invalid_request")?),
                None => return Err("invalid_request"),
            };
            Ok(WireSelection::Local {
                local_path: local_path.to_owned(),
                size,
                modified: safe_u64_field(item, "modified")?,
                image,
            })
        }
        "copy" | "picture" => {
            let require_image = kind == "picture";
            let opt: &[&str] = if require_image { &["thumb"] } else { &[] };
            check_keys(item, &["kind", "name", "data"], opt)?;
            if let Some(thumb) = item.get("thumb") {
                check_thumb(thumb)?;
            }
            let name = str_field(item, "name")?;
            if utf16_len(name) > MAX_NAME_U16 || name.contains(['/', '\\']) {
                return Err("invalid_request");
            }
            let data = str_field(item, "data")?;
            if data.len() > MAX_COPY_BASE64_LEN {
                return Err("invalid_request");
            }
            Ok(WireSelection::Copy {
                name: name.to_owned(),
                data: data.to_owned(),
                require_image,
            })
        }
        "folder" => {
            check_keys(item, &["kind", "path"], &[])?;
            let path = str_field(item, "path")?;
            if utf16_len(path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            Ok(WireSelection::Folder {
                path: path.to_owned(),
            })
        }
        "file" | "image" => {
            let image = kind == "image";
            let opt: &[&str] = if image { &["thumb"] } else { &[] };
            check_keys(item, &["kind", "path", "size", "modified"], opt)?;
            if let Some(thumb) = item.get("thumb") {
                check_thumb(thumb)?;
            }
            let path = str_field(item, "path")?;
            if utf16_len(path) > MAX_PATH_U16 {
                return Err("invalid_request");
            }
            Ok(WireSelection::Project {
                path: path.to_owned(),
                size: safe_u64_field(item, "size")?,
                modified: safe_u64_field(item, "modified")?,
                image,
            })
        }
        _ => Err("invalid_request"),
    }
}

fn check_keys(
    obj: &Map<String, Value>,
    required: &[&str],
    optional: &[&str],
) -> Result<(), &'static str> {
    if !required.iter().all(|k| obj.contains_key(*k)) {
        return Err("invalid_request");
    }
    for key in obj.keys() {
        let k = key.as_str();
        if !required.contains(&k) && !optional.contains(&k) {
            return Err("invalid_request");
        }
    }
    Ok(())
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, &'static str> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or("invalid_request")
}

fn safe_u64_field(obj: &Map<String, Value>, key: &str) -> Result<u64, &'static str> {
    obj.get(key)
        .and_then(json_safe_u64)
        .ok_or("invalid_request")
}

fn json_safe_u64(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&n| n <= MAX_SAFE_INTEGER)
}

fn check_thumb(value: &Value) -> Result<(), &'static str> {
    let raw = value.as_str().ok_or("invalid_request")?;
    if !is_valid_thumb_data_url(raw) {
        return Err("invalid_request");
    }
    Ok(())
}

fn is_valid_thumb_data_url(value: &str) -> bool {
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

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn sent_bytes(size: u64) -> u64 {
    size.saturating_mul(4).div_ceil(3)
}

fn is_bidi_control(c: char) -> bool {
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

fn safe_name(value: &str) -> Result<(), &'static str> {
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

fn decode_canonical_base64(encoded: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = BASE64_STANDARD
        .decode(encoded)
        .map_err(|_| "invalid_request")?;
    if BASE64_STANDARD.encode(&bytes) != encoded {
        return Err("invalid_request");
    }
    Ok(bytes)
}

fn model_image_type(bytes: &[u8]) -> Option<&'static str> {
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

fn is_model_image_extension(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp")
    )
}

fn ensure_image_extension(name: &str, mime: &str) -> String {
    let ext = match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return name.to_owned(),
    };
    let current = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    let matches_mime = match (mime, current.as_deref()) {
        ("image/png", Some("png")) => true,
        ("image/jpeg", Some("jpg" | "jpeg")) => true,
        ("image/gif", Some("gif")) => true,
        ("image/webp", Some("webp")) => true,
        _ => false,
    };
    if matches_mime {
        return name.to_owned();
    }
    let suffix = format!(".{ext}");
    let max_stem = MAX_NAME_U16.saturating_sub(suffix.len());
    let mut end = 0;
    let mut u16_count = 0;
    for (idx, ch) in name.char_indices() {
        let next_u16 = u16_count + ch.len_utf16();
        let next_bytes = idx + ch.len_utf8();
        if next_u16 > max_stem || next_bytes > max_stem {
            break;
        }
        u16_count = next_u16;
        end = next_bytes;
    }
    let stem = name[..end].trim_end_matches(['.', ' ']);
    if stem.is_empty() || is_windows_device_name(stem) || is_git_or_short_alias(stem) {
        format!("image{suffix}")
    } else {
        format!("{stem}{suffix}")
    }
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

fn is_animated_gif(bytes: &[u8]) -> bool {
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

fn text_of(bytes: &[u8]) -> Option<&str> {
    let probe = &bytes[..bytes.len().min(TEXT_PROBE_BYTES)];
    if probe.contains(&0) {
        return None;
    }
    std::str::from_utf8(bytes).ok()
}

fn has_binary_attachment_mime(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "pdf"
                | "zip"
                | "gz"
                | "tar"
                | "avif"
                | "bmp"
                | "heic"
                | "tif"
                | "tiff"
                | "mp3"
                | "wav"
                | "m4a"
                | "ogg"
                | "aac"
                | "flac"
                | "opus"
                | "oga"
                | "mp4"
                | "m4v"
                | "mov"
                | "webm"
                | "mkv"
                | "avi"
                | "wmv"
                | "mpg"
                | "mpeg"
                | "ogv"
                | "docx"
                | "xlsx"
                | "pptx"
                | "7z"
                | "rar"
                | "wasm"
        )
    )
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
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

fn normalize_canonical_path(path: PathBuf) -> Result<PathBuf, &'static str> {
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

fn trim_trailing_sep(path: &str) -> &str {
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

fn path_key(path: &Path) -> Option<String> {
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

fn same_path(a: &Path, b: &Path) -> bool {
    matches!((path_key(a), path_key(b)), (Some(ka), Some(kb)) if ka == kb)
}

fn is_strictly_inside(child: &Path, root: &Path) -> bool {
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

fn is_allowed_absolute_root(path: &Path) -> bool {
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

fn split_local_path(local_path: &str) -> Result<(PathBuf, String), &'static str> {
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
        let rest = &local_path[3..];
        let relative = rest.replace('\\', "/");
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

fn verified_project_root<'a>(
    slot: &'a mut Option<PathBuf>,
    profile: &Path,
    cwd: &Path,
) -> Result<&'a Path, &'static str> {
    if slot.is_none() {
        if !is_allowed_absolute_root(cwd) {
            return Err("operation_restricted");
        }
        let meta = fs::symlink_metadata(cwd).map_err(|_| "invalid_path")?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err("operation_restricted");
        }
        let canonical =
            normalize_canonical_path(fs::canonicalize(cwd).map_err(|_| "invalid_path")?)?;
        // Projectless turns pass `profile` as `cwd`; never expose the profile
        // root or any subdirectory inside it as a project attachment scope.
        let profile_canonical = fs::canonicalize(profile)
            .ok()
            .and_then(|p| normalize_canonical_path(p).ok());
        let in_profile = |p: &Path| same_path(&canonical, p) || is_strictly_inside(&canonical, p);
        if profile_canonical.as_deref().is_some_and(in_profile) || in_profile(profile) {
            return Err("operation_restricted");
        }
        *slot = Some(canonical);
    }
    Ok(slot.as_deref().expect("root initialized"))
}

struct CheckedDiskPath {
    canonical: PathBuf,
    modified_time: std::time::SystemTime,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(windows)]
    volume_serial: Option<u32>,
}

fn check_disk_path(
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

fn mtime_matches(actual: std::time::SystemTime, expected_ms: u64) -> bool {
    let Ok(duration) = actual.duration_since(UNIX_EPOCH) else {
        return false;
    };
    let actual_ms = duration.as_secs_f64() * 1000.0;
    (actual_ms - expected_ms as f64).abs() <= 1.0
}

fn open_no_follow(path: &Path, dir: bool) -> Result<File, &'static str> {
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
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            "operation_restricted"
        } else {
            "invalid_path"
        }
    })
}

fn verify_dir_readable(checked: &CheckedDiskPath) -> Result<(), &'static str> {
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
        if err.kind() == std::io::ErrorKind::PermissionDenied {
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

fn open_verified_file(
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

fn read_exact_verified(
    mut file: File,
    expected_size: u64,
    expected_mtime: std::time::SystemTime,
) -> Result<Vec<u8>, &'static str> {
    let mut data = Vec::with_capacity(expected_size as usize);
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

/// Validates a disk-backed `file` or `local` file and returns its `PROMPT_BYTES` share.
fn inspect_disk_file(
    mut file: File,
    canonical: &Path,
    expected_size: u64,
    expected_mtime: std::time::SystemTime,
    reject_secret_text: bool,
) -> Result<u64, &'static str> {
    let image_ext = is_model_image_extension(canonical);
    if expected_size <= EMBED_BYTES {
        let bytes = read_exact_verified(file, expected_size, expected_mtime)?;
        if image_ext && model_image_type(&bytes).is_some() {
            return Err("invalid_path");
        }
        if let Some(text) = text_of(&bytes) {
            if reject_secret_text && crate::desktop::files::redact_log_text(text) != text {
                return Err("operation_restricted");
            }
            let binary_mime = canonical
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(has_binary_attachment_mime);
            return Ok(if binary_mime { 0 } else { expected_size });
        }
        return Ok(0);
    }
    if image_ext {
        let mut head = [0_u8; 12];
        let mut read = 0_usize;
        while read < head.len() {
            let n = file.read(&mut head[read..]).map_err(|_| "invalid_path")?;
            if n == 0 {
                break;
            }
            read += n;
        }
        let after = file.metadata().map_err(|_| "invalid_path")?;
        if after.len() != expected_size
            || after.modified().map_err(|_| "invalid_path")? != expected_mtime
        {
            return Err("invalid_path");
        }
        if model_image_type(&head[..read]).is_some() {
            return Err("invalid_path");
        }
    }
    Ok(0)
}

/// Validates a disk-backed `image` or `localImage` and returns whether it is an animated GIF.
fn inspect_disk_image(
    file: File,
    canonical: &Path,
    expected_size: u64,
    expected_mtime: std::time::SystemTime,
) -> Result<bool, &'static str> {
    if !is_model_image_extension(canonical) {
        return Err("invalid_path");
    }
    let bytes = read_exact_verified(file, expected_size, expected_mtime)?;
    let mime = model_image_type(&bytes).ok_or("invalid_path")?;
    Ok(mime == "image/gif" && is_animated_gif(&bytes))
}

fn ensure_private_dir(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt as _;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            match builder.create(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let meta = fs::symlink_metadata(path).map_err(|_| "request_failed")?;
                    if is_symlink_or_reparse(&meta) {
                        Err("operation_restricted")
                    } else if meta.is_dir() {
                        Ok(())
                    } else {
                        Err("request_failed")
                    }
                }
                Err(_) => Err("request_failed"),
            }
        }
        Err(_) => Err("request_failed"),
    }
}

fn create_temp_dir(profile: &Path) -> Result<TempDir, &'static str> {
    if !is_allowed_absolute_root(profile) {
        return Err("operation_restricted");
    }
    let meta = fs::symlink_metadata(profile).map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    if !meta.is_dir() {
        return Err("request_failed");
    }
    let canonical_profile =
        normalize_canonical_path(fs::canonicalize(profile).map_err(|_| "request_failed")?)?;
    let attachments_dir = canonical_profile.join("attachments");
    ensure_private_dir(&attachments_dir)?;
    let tmp_root = attachments_dir.join("tmp");
    ensure_private_dir(&tmp_root)?;
    let canonical_tmp =
        normalize_canonical_path(fs::canonicalize(&tmp_root).map_err(|_| "request_failed")?)?;
    if !same_path(&canonical_tmp, &tmp_root)
        || !is_strictly_inside(&canonical_tmp, &canonical_profile)
    {
        return Err("operation_restricted");
    }
    let temp_dir = tempfile::Builder::new()
        .prefix("turn-")
        .tempdir_in(&canonical_tmp)
        .map_err(|_| "request_failed")?;
    let dir_meta = fs::symlink_metadata(temp_dir.path()).map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&dir_meta) || !dir_meta.is_dir() {
        return Err("operation_restricted");
    }
    Ok(temp_dir)
}

fn write_temp_file(
    temp_root: &Path,
    index: usize,
    name: &str,
    bytes: &[u8],
) -> Result<PathBuf, &'static str> {
    let canonical_root =
        normalize_canonical_path(fs::canonicalize(temp_root).map_err(|_| "request_failed")?)?;
    let slot = canonical_root.join(index.to_string());
    ensure_private_dir(&slot)?;
    let target = slot.join(name);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = opts.open(&target).map_err(|_| "request_failed")?;
    file.write_all(bytes).map_err(|_| "request_failed")?;
    file.flush().map_err(|_| "request_failed")?;
    drop(file);
    let canonical =
        normalize_canonical_path(fs::canonicalize(&target).map_err(|_| "request_failed")?)?;
    if !same_path(&canonical, &target) || !is_strictly_inside(&canonical, &canonical_root) {
        return Err("operation_restricted");
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    const ANIMATED_GIF_2F: &[u8] = &[
        b'G', b'I', b'F', b'8', b'9', b'a', 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
        // Frame 1
        0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x4c, 0x01, 0x00,
        // Frame 2
        0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x4c, 0x01, 0x00,
        0x3b,
    ];

    fn make_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = normalize_canonical_path(fs::canonicalize(dir.path()).expect("canonical"))
            .expect("normalize");
        let profile = root.join("profile");
        let project = root.join("project");
        let external = root.join("external");
        fs::create_dir_all(&profile).expect("profile");
        fs::create_dir_all(&project).expect("project");
        fs::create_dir_all(&external).expect("external");
        (dir, profile, project, external)
    }

    fn stat_ms(path: &Path) -> (u64, u64) {
        let meta = fs::metadata(path).expect("metadata");
        let ms = meta
            .modified()
            .expect("mtime")
            .duration_since(UNIX_EPOCH)
            .expect("epoch")
            .as_millis() as u64;
        (meta.len(), ms)
    }

    fn selected_file(project: &Path, rel: &str, kind: &str) -> Value {
        let (size, modified) = stat_ms(&project.join(rel));
        json!({ "kind": kind, "path": rel, "size": size, "modified": modified })
    }

    fn selected_local(path: &Path, kind: &str) -> Value {
        let meta = fs::metadata(path).expect("metadata");
        let modified = meta
            .modified()
            .expect("mtime")
            .duration_since(UNIX_EPOCH)
            .expect("epoch")
            .as_millis() as u64;
        let size = if meta.is_dir() {
            Value::Null
        } else {
            json!(meta.len())
        };
        json!({
            "kind": kind,
            "localPath": path.to_str().expect("utf8 path"),
            "size": size,
            "modified": modified,
        })
    }

    #[test]
    fn plain_submission_resolves_empty_without_creating_temp_dir() {
        let (_dir, profile, project, _) = make_workspace();
        let out = prepare(&profile, &project, &json!({ "text": "hello" })).expect("plain");
        assert!(out.is_empty());
        assert!(!profile.join("attachments").exists());
    }

    #[test]
    fn reports_unresolved_submission_fields_before_side_effects() {
        let (_dir, profile, project, _) = make_workspace();
        let pic = json!({
            "kind": "picture",
            "name": "shot.png",
            "data": BASE64_STANDARD.encode(PNG_1X1),
        });
        for payload in [
            json!({ "text": "hi", "terminalRefs": [{ "terminalId": "t1", "name": "zsh" }], "attachments": [pic] }),
            json!({ "text": "hi", "hostMentions": [{ "hostId": "h1" }], "attachments": [pic] }),
            json!({ "text": "hi", "quickReply": true, "attachments": [pic] }),
            json!({ "text": "hi", "unarchive": true, "attachments": [pic] }),
        ] {
            assert_eq!(
                prepare(&profile, &project, &payload).unwrap_err(),
                if payload["quickReply"] == true {
                    "invalid_entry"
                } else if payload["unarchive"] == true {
                    "session_closed"
                } else {
                    "unresolved_reference"
                }
            );
        }
        assert!(!profile.join("attachments").exists());
    }

    #[test]
    fn rejects_invalid_wire_shapes_and_unknown_fields() {
        let (_dir, profile, project, _) = make_workspace();
        let pic = json!({
            "kind": "picture",
            "name": "shot.png",
            "data": BASE64_STANDARD.encode(PNG_1X1),
        });
        for bad in [
            json!("not-an-object"),
            json!({ "text": "" }),
            json!({ "text": "   " }),
            json!({ "text": "hi\0" }),
            json!({ "text": "hi", "extra": 1 }),
            json!({ "text": "hi", "attachments": [] }),
            json!({ "text": "hi", "attachments": [null] }),
            json!({ "text": "", "attachments": vec![pic.clone(); ATTACHMENT_LIMIT + 1] }),
            json!({ "text": "", "attachments": [{ "kind": "picture", "name": "../a.png", "data": BASE64_STANDARD.encode(PNG_1X1) }] }),
            json!({ "text": "", "attachments": [{ "kind": "picture", "name": "a.png", "data": "not-base64" }] }),
            json!({ "text": "", "attachments": [{ "kind": "picture", "name": "a.png", "data": BASE64_STANDARD.encode(b"plain text") }] }),
            json!({ "text": "", "attachments": [{ "kind": "picture", "name": "a.png", "data": BASE64_STANDARD.encode(PNG_1X1), "thumb": "javascript:alert(1)" }] }),
            json!({ "text": "", "attachments": [{ "kind": "picture", "name": "a.png", "data": BASE64_STANDARD.encode(PNG_1X1), "id": "guessed" }] }),
            json!({ "text": "", "attachments": [{ "kind": "file", "path": "a.txt" }] }),
            json!({ "text": "", "attachments": [{ "kind": "file", "path": "a.txt", "size": -1, "modified": 1 }] }),
            json!({ "text": "", "attachments": [{ "kind": "file", "path": "a.txt", "size": 1, "modified": 0.5 }] }),
            json!({ "text": "", "attachments": [{ "kind": "attachment", "id": "guessed" }] }),
        ] {
            assert_eq!(
                prepare(&profile, &project, &bad).unwrap_err(),
                "invalid_request",
                "payload={bad}"
            );
        }
        assert!(!profile.join("attachments").exists());
    }

    #[test]
    fn resolves_project_file_folder_image_and_large_disk_reference() {
        let (_dir, profile, project, _) = make_workspace();
        fs::create_dir_all(project.join("docs")).expect("docs");
        fs::write(project.join("read me.txt"), "hello world").expect("txt");
        fs::write(project.join("photo.png"), PNG_1X1).expect("png");
        let large = project.join("large.bin");
        let f = File::create(&large).expect("create large");
        f.set_len(ATTACHMENT_BYTES + 1).expect("sparse large");
        drop(f);

        let payload = json!({
            "text": "",
            "attachments": [
                selected_file(&project, "read me.txt", "file"),
                { "kind": "folder", "path": "docs" },
                selected_file(&project, "photo.png", "image"),
                selected_file(&project, "large.bin", "file"),
            ]
        });
        let prepared = prepare(&profile, &project, &payload).expect("resolve");
        assert_eq!(
            prepared.files,
            vec![
                project.join("read me.txt"),
                project.join("docs"),
                project.join("large.bin"),
            ]
        );
        assert_eq!(prepared.images, vec![project.join("photo.png")]);
        assert!(!profile.join("attachments").exists());
    }

    #[test]
    fn resolves_local_external_files_folder_and_image_and_blocks_secrets() {
        let (_dir, profile, project, external) = make_workspace();
        let note = external.join("note.txt");
        let pic = external.join("pic.png");
        let secret = external.join("secret.txt");
        fs::write(&note, "plain notes").expect("note");
        fs::write(&pic, PNG_1X1).expect("pic");
        fs::write(&secret, "token ghp_123456789012345678901234567890123456").expect("secret");

        let ok_payload = json!({
            "text": "check these",
            "attachments": [
                selected_local(&note, "local"),
                selected_local(&external, "local"),
                selected_local(&pic, "localImage"),
            ]
        });
        let prepared = prepare(&profile, &project, &ok_payload).expect("local ok");
        assert_eq!(prepared.files, vec![note.clone(), external.clone()]);
        assert_eq!(prepared.images, vec![pic.clone()]);

        let bad_secret = json!({
            "text": "",
            "attachments": [
                selected_local(&note, "local"),
                selected_local(&secret, "local"),
            ]
        });
        assert_eq!(
            prepare(&profile, &project, &bad_secret).unwrap_err(),
            "operation_restricted"
        );
    }

    #[test]
    fn rejects_sensitive_paths_traversal_hardlinks_and_profile_as_project() {
        let (_dir, profile, project, external) = make_workspace();
        fs::write(project.join(".env"), "SECRET=1").expect("env");
        fs::write(project.join("fake.png"), "not a png").expect("fake");
        fs::write(project.join("real.png"), PNG_1X1).expect("real");
        fs::write(profile.join("settings.json"), "{}").expect("settings");
        let outside = external.join("outside.txt");
        fs::write(&outside, "outside").expect("outside");
        let hardlink = project.join("hardlink.txt");
        fs::hard_link(&outside, &hardlink).expect("hardlink");

        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [selected_file(&project, ".env", "file")] })
            )
            .unwrap_err(),
            "operation_restricted"
        );
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [{ "kind": "folder", "path": "../external" }] })
            )
            .unwrap_err(),
            "operation_restricted"
        );
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [{ "kind": "folder", "path": ".git" }] })
            )
            .unwrap_err(),
            "operation_restricted"
        );
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [selected_file(&project, "hardlink.txt", "file")] })
            )
            .unwrap_err(),
            "invalid_path"
        );
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [selected_file(&project, "fake.png", "image")] })
            )
            .unwrap_err(),
            "invalid_path"
        );
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [selected_file(&project, "real.png", "file")] })
            )
            .unwrap_err(),
            "invalid_path"
        );
        // Projectless turns pass `profile` as `cwd`; relative paths into `profile` are forbidden.
        assert_eq!(
            prepare(
                &profile,
                &profile,
                &json!({ "text": "", "attachments": [selected_file(&profile, "settings.json", "file")] })
            )
            .unwrap_err(),
            "operation_restricted"
        );
    }

    #[test]
    fn rejects_symlink_escape() {
        let (_dir, profile, project, external) = make_workspace();
        let outside = external.join("secret.txt");
        fs::write(&outside, "outside").expect("outside");
        let link_path = project.join("escape");

        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&external, &link_path).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&external, &link_path).is_ok();

        if !linked {
            // Windows without Developer Mode / SeCreateSymbolicLinkPrivilege skips symlink creation.
            return;
        }
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [{ "kind": "folder", "path": "escape" }] })
            )
            .unwrap_err(),
            "operation_restricted"
        );
    }

    #[test]
    fn rejects_stale_size_or_mtime_and_produces_no_temp_files_on_batch_failure() {
        let (_dir, profile, project, _) = make_workspace();
        fs::write(project.join("a.txt"), "abc").expect("a");
        let mut stale_size = selected_file(&project, "a.txt", "file");
        stale_size["size"] = json!(4);
        let mut stale_mtime = selected_file(&project, "a.txt", "file");
        stale_mtime["modified"] =
            json!(stale_mtime["modified"].as_u64().unwrap().saturating_sub(50));

        let pic = json!({
            "kind": "picture",
            "name": "shot.png",
            "data": BASE64_STANDARD.encode(PNG_1X1),
        });
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [pic, stale_size] })
            )
            .unwrap_err(),
            "invalid_path"
        );
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [pic, stale_mtime] })
            )
            .unwrap_err(),
            "invalid_path"
        );
        // Validation must finish before any temp directory is created.
        assert!(!profile.join("attachments").exists());
    }

    #[test]
    fn materializes_pictures_and_copies_and_cleans_up_on_drop() {
        let (_dir, profile, project, _) = make_workspace();
        let valid_thumb = format!("data:image/png;base64,{}", BASE64_STANDARD.encode(PNG_1X1));
        let payload = json!({
            "text": "describe",
            "attachments": [
                {
                    "kind": "picture",
                    "name": "Image 1.png",
                    "data": BASE64_STANDARD.encode(PNG_1X1),
                    "thumb": valid_thumb,
                },
                {
                    "kind": "picture",
                    "name": "Image 1.png",
                    "data": BASE64_STANDARD.encode(PNG_1X1),
                },
                {
                    "kind": "copy",
                    "name": "notes.txt",
                    "data": BASE64_STANDARD.encode(b"hello notes"),
                },
                {
                    "kind": "picture",
                    "name": "anim.gif",
                    "data": BASE64_STANDARD.encode(ANIMATED_GIF_2F),
                }
            ]
        });

        let (img0, img1, txt_path, gif_path) = {
            let prepared = prepare(&profile, &project, &payload).expect("materialize");
            assert_eq!(prepared.images.len(), 2);
            assert_eq!(prepared.files.len(), 2);
            assert_ne!(prepared.images[0], prepared.images[1]);
            assert_eq!(fs::read(&prepared.images[0]).expect("read img0"), PNG_1X1);
            assert_eq!(fs::read(&prepared.images[1]).expect("read img1"), PNG_1X1);
            assert_eq!(
                fs::read(&prepared.files[0]).expect("read copy"),
                b"hello notes"
            );
            assert_eq!(
                fs::read(&prepared.files[1]).expect("read gif"),
                ANIMATED_GIF_2F
            );
            (
                prepared.images[0].clone(),
                prepared.images[1].clone(),
                prepared.files[0].clone(),
                prepared.files[1].clone(),
            )
        };

        assert!(!img0.exists());
        assert!(!img1.exists());
        assert!(!txt_path.exists());
        assert!(!gif_path.exists());
    }

    #[test]
    fn rejects_secret_copy_non_canonical_base64_and_oversize_batches() {
        let (_dir, profile, project, _) = make_workspace();
        let secret_copy = json!({
            "kind": "copy",
            "name": "notes.txt",
            "data": BASE64_STANDARD.encode(b"Authorization: Bearer supersecretvalue12345"),
        });
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [secret_copy] })
            )
            .unwrap_err(),
            "operation_restricted"
        );

        // Non-canonical base64 (missing padding / whitespace) must be rejected.
        for bad_b64 in ["YQ", " YQ==", "YQ==\n"] {
            assert_eq!(
                prepare(
                    &profile,
                    &project,
                    &json!({
                        "text": "",
                        "attachments": [{ "kind": "copy", "name": "a.txt", "data": bad_b64 }]
                    })
                )
                .unwrap_err(),
                "invalid_request"
            );
        }

        // Oversized disk image must fail with text_too_long before reading.
        let huge = project.join("huge.png");
        let f = File::create(&huge).expect("create huge");
        f.set_len(IMAGE_BYTES + 1).expect("sparse huge");
        drop(f);
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [selected_file(&project, "huge.png", "image")] })
            )
            .unwrap_err(),
            "text_too_long"
        );

        // Copies exceeding cumulative encoded limit fail with invalid_request.
        let half_plus = vec![b'a'; (IMAGE_BYTES as usize / 2) + 64];
        let encoded = BASE64_STANDARD.encode(&half_plus);
        let copy = json!({ "kind": "copy", "name": "a.txt", "data": encoded });
        assert_eq!(
            prepare(
                &profile,
                &project,
                &json!({ "text": "", "attachments": [copy.clone(), copy] })
            )
            .unwrap_err(),
            "invalid_request"
        );

        // Copy carrying real PNG bytes routes to images with canonical extension;
        // empty copy routes to files.
        let mixed = prepare(
            &profile,
            &project,
            &json!({
                "text": "",
                "attachments": [
                    { "kind": "copy", "name": "clip", "data": BASE64_STANDARD.encode(PNG_1X1) },
                    { "kind": "copy", "name": "empty.txt", "data": "" },
                ]
            }),
        )
        .expect("mixed copy");
        assert_eq!(mixed.images.len(), 1);
        assert_eq!(
            mixed.images[0].file_name().and_then(|n| n.to_str()),
            Some("clip.png")
        );
        assert_eq!(mixed.files.len(), 1);
        assert_eq!(fs::read(&mixed.files[0]).expect("read empty"), b"");
        let img_path = mixed.images[0].clone();
        drop(mixed);
        assert!(!img_path.exists());
    }

    #[test]
    fn eligible_validates_submission_media_and_metadata_without_io() {
        let valid_thumb = format!("data:image/png;base64,{}", BASE64_STANDARD.encode(PNG_1X1));
        let pic = json!({
            "kind": "picture",
            "name": "shot.png",
            "data": BASE64_STANDARD.encode(PNG_1X1),
            "thumb": valid_thumb,
        });
        let local_sample = if cfg!(windows) {
            r"C:\nonexistent-oinas-dir\pic.png"
        } else {
            "/nonexistent-oinas-dir/pic.png"
        };

        assert_eq!(eligible(&json!({ "text": "hello" })), Ok(false));
        assert_eq!(
            eligible(&json!({
                "text": "",
                "attachments": [
                    { "kind": "file", "path": "missing/notes.txt", "size": 12, "modified": 1000 },
                    { "kind": "image", "path": "missing/a.png", "size": 67, "modified": 1000, "thumb": valid_thumb },
                    { "kind": "folder", "path": "missing-dir" },
                    { "kind": "local", "localPath": local_sample, "size": null, "modified": 1000 },
                    { "kind": "localImage", "localPath": local_sample, "size": 67, "modified": 1000, "thumb": valid_thumb },
                    { "kind": "copy", "name": "clip.txt", "data": BASE64_STANDARD.encode(b"ok") },
                    pic,
                ]
            })),
            Ok(true)
        );

        for host_only in [
            json!({ "text": "", "terminalRefs": [{ "terminalId": "t1", "name": "zsh" }] }),
            json!({ "text": "hi", "hostMentions": [{ "hostId": "h1" }] }),
            json!({ "text": "hi", "quickReply": true }),
            json!({ "text": "hi", "unarchive": true }),
            json!({ "text": "hi", "unarchive": true, "attachments": [pic] }),
        ] {
            assert_eq!(
                eligible(&host_only),
                Err(if host_only["quickReply"] == true {
                    "invalid_entry"
                } else if host_only["unarchive"] == true {
                    "session_closed"
                } else {
                    "unresolved_reference"
                }),
                "payload={host_only}"
            );
        }

        for invalid in [
            json!({ "text": "" }),
            json!({ "text": "   ", "attachments": [{ "kind": "folder", "path": "docs" }] }),
            json!({ "text": "hi", "terminalRefs": [] }),
            json!({ "text": "hi", "hostMentions": [] }),
            json!({ "text": "hi", "quickReply": false }),
            json!({ "text": "hi", "unarchive": false }),
            json!({ "text": "hi", "terminalRefs": [{ "terminalId": "t1" }], "quickReply": false }),
            json!({ "text": "", "attachments": [{ "kind": "image", "path": "a.png" }] }),
            json!({ "text": "", "attachments": [{ "kind": "image", "path": "a.png", "thumb": valid_thumb }] }),
            json!({ "text": "", "attachments": [{ "kind": "file", "path": "a.txt", "size": 1, "modified": 1, "thumb": valid_thumb }] }),
            json!({ "text": "", "attachments": [{ "kind": "picture", "name": "a.png", "data": BASE64_STANDARD.encode(PNG_1X1), "id": "guessed" }] }),
        ] {
            assert_eq!(
                eligible(&invalid),
                Err("invalid_request"),
                "payload={invalid}"
            );
        }

        assert_eq!(
            eligible(&json!({ "text": "", "attachments": [{ "kind": "folder", "path": ".env" }] })),
            Err("operation_restricted")
        );
        assert_eq!(
            eligible(&json!({
                "text": "",
                "attachments": [{ "kind": "image", "path": "huge.png", "size": IMAGE_BYTES + 1, "modified": 1000 }]
            })),
            Err("text_too_long")
        );
    }

    #[test]
    fn rejects_profile_subdir_and_symlinked_temp_root() {
        let (_dir, profile, project, external) = make_workspace();
        let nested_profile = profile.join("state");
        fs::create_dir_all(&nested_profile).expect("nested profile");
        fs::write(nested_profile.join("sessions.json"), "{}").expect("sessions");
        assert_eq!(
            prepare(
                &profile,
                &nested_profile,
                &json!({ "text": "", "attachments": [selected_file(&nested_profile, "sessions.json", "file")] })
            )
            .unwrap_err(),
            "operation_restricted"
        );

        let symlinked_attachments = profile.join("attachments");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&external, &symlinked_attachments).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&external, &symlinked_attachments).is_ok();
        if linked {
            let pic = json!({
                "kind": "picture",
                "name": "shot.png",
                "data": BASE64_STANDARD.encode(PNG_1X1),
            });
            assert_eq!(
                prepare(
                    &profile,
                    &project,
                    &json!({ "text": "", "attachments": [pic] })
                )
                .unwrap_err(),
                "operation_restricted"
            );
            assert!(
                fs::read_dir(&external)
                    .expect("read external")
                    .next()
                    .is_none()
            );
        }
    }

    #[test]
    fn resolves_gpui_image_thumbs_and_respects_binary_mime_prompt_share() {
        let (_dir, profile, project, external) = make_workspace();
        let valid_thumb = format!("data:image/png;base64,{}", BASE64_STANDARD.encode(PNG_1X1));
        fs::write(project.join("photo.png"), PNG_1X1).expect("photo");
        let ext_pic = external.join("ext.png");
        fs::write(&ext_pic, PNG_1X1).expect("ext pic");
        fs::write(project.join("doc.pdf"), "%PDF-1.7 minimal text").expect("pdf");

        let mut proj_img = selected_file(&project, "photo.png", "image");
        proj_img["thumb"] = json!(valid_thumb);
        let mut local_img = selected_local(&ext_pic, "localImage");
        local_img["thumb"] = json!(valid_thumb);

        let payload = json!({
            "text": "check",
            "attachments": [
                proj_img,
                local_img,
                selected_file(&project, "doc.pdf", "file"),
            ]
        });
        assert_eq!(eligible(&payload), Ok(true));
        let prepared = prepare(&profile, &project, &payload).expect("resolve thumbs");
        assert_eq!(prepared.images, vec![project.join("photo.png"), ext_pic]);
        assert_eq!(prepared.files, vec![project.join("doc.pdf")]);
        assert!(!profile.join("attachments").exists());
    }

    #[test]
    fn resolves_multibyte_utf8_attachment_names_and_paths() {
        let (_dir, profile, project, external) = make_workspace();
        let proj_dir = project.join("图片");
        let ext_dir = external.join("图片");
        fs::create_dir_all(&proj_dir).expect("proj dir");
        fs::create_dir_all(&ext_dir).expect("ext dir");
        let proj_img = proj_dir.join("截图 1.png");
        let proj_txt = proj_dir.join("说明.txt");
        let ext_img = ext_dir.join("照片 1.png");
        fs::write(&proj_img, PNG_1X1).expect("proj img");
        fs::write(&proj_txt, "hello").expect("proj txt");
        fs::write(&ext_img, PNG_1X1).expect("ext img");

        let payload = json!({
            "text": "请查看图片",
            "attachments": [
                {
                    "kind": "picture",
                    "name": "图片 1.png",
                    "data": BASE64_STANDARD.encode(PNG_1X1),
                },
                selected_file(&project, "图片/截图 1.png", "image"),
                selected_file(&project, "图片/说明.txt", "file"),
                { "kind": "folder", "path": "图片" },
                selected_local(&ext_img, "localImage"),
            ]
        });

        assert_eq!(eligible(&payload), Ok(true));
        let prepared = prepare(&profile, &project, &payload).expect("resolve utf8 attachments");
        assert_eq!(prepared.images.len(), 3);
        assert_eq!(
            prepared.images[0].file_name().and_then(|n| n.to_str()),
            Some("图片 1.png")
        );
        assert_eq!(prepared.images[1], proj_img);
        assert_eq!(prepared.images[2], ext_img);
        assert_eq!(prepared.files, vec![proj_txt, proj_dir]);

        assert_eq!(
            eligible(&json!({
                "text": "",
                "attachments": [{ "kind": "folder", "path": "GIT~1" }]
            })),
            Err("operation_restricted")
        );
        let _ = normalize_canonical_path(PathBuf::from(r"\\?\图片\a.png"));
    }
}
