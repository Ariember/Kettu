use super::super::{DriverResult, Turn};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) const MAX_IMAGES: usize = 20;
pub(super) const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub(super) const MAX_TOTAL_IMAGE_BYTES: usize = 40 * 1024 * 1024;
pub(super) const MAX_FILES: usize = 64;
pub(super) const MAX_PROMPT_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_ID_BYTES: usize = 256;
pub(super) const MAX_ARGS_COUNT: usize = 256;
pub(super) const MAX_ARG_BYTES: usize = 32_767;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ModelSpec<'a> {
    pub(super) provider: &'a str,
    pub(super) model_id: &'a str,
}

#[derive(Debug)]
pub(super) struct PromptPayload {
    pub(super) message: String,
    pub(super) images: Vec<Value>,
}

/// Strict preflight check before spawning or speaking Pi RPC.
///
/// Validates MCP servers (delivered via ephemeral `-e` extension + `KETTU_MCP_SERVERS`
/// env var), registered provider identity, permission modes and resume arguments.
pub(super) fn supports(turn: &Turn) -> bool {
    supports_for_platform(turn, cfg!(windows))
}

pub(super) fn supports_for_platform(turn: &Turn, is_windows: bool) -> bool {
    if turn.agent != "pi" {
        return false;
    }
    if !is_safe_program(&turn.program, is_windows) || !is_safe_cwd(&turn.cwd, is_windows) {
        return false;
    }
    let Some(pi_args) = pi_cli_args(&turn.program, &turn.args, is_windows) else {
        return false;
    };
    if !has_rpc_mode_arg(pi_args) {
        return false;
    }
    // Validate MCP servers (injected via ephemeral `-e` extension + `KETTU_MCP_SERVERS`).
    if super::mcp::validate_mcp_servers(&turn.mcp_servers).is_err() {
        return false;
    }
    // Never widen permissions: restricted modes require Kettu's extension tool gate.
    if !is_supported_mode(turn.mode.as_deref()) {
        return false;
    }
    if !resume_args_valid(turn.resume.as_deref(), pi_args) {
        return false;
    }
    if let Some(provider) = turn.provider.as_ref() {
        if provider.pi_key().is_err()
            || turn
                .model
                .as_deref()
                .is_none_or(|m| provider.selection["model"] != m)
        {
            return false;
        }
    } else if let Some(model) = turn.model.as_deref() {
        let Some(spec) = parse_model_value(model) else {
            return false;
        };
        if spec.provider.starts_with("kettu_") {
            return false;
        }
    }
    if let Some(effort) = turn.effort.as_deref()
        && !is_valid_effort(effort)
    {
        return false;
    }
    if turn.images.len() > MAX_IMAGES || turn.files.len() > MAX_FILES {
        return false;
    }
    if turn.images.iter().any(|p| !is_valid_path(p)) || turn.files.iter().any(|p| !is_valid_path(p))
    {
        return false;
    }
    if turn.text.len() > MAX_PROMPT_BYTES {
        return false;
    }
    if turn.text.trim().is_empty() && turn.images.is_empty() && turn.files.is_empty() {
        return false;
    }
    // Host-intercepted Pi slash commands have no native RPC text handler.
    if turn.images.is_empty() && turn.files.is_empty() && is_host_slash_command(&turn.text) {
        return false;
    }
    true
}

pub(super) fn is_supported_mode(mode: Option<&str>) -> bool {
    matches!(mode, None | Some("full-access"))
}

pub(super) fn is_valid_effort(level: &str) -> bool {
    matches!(
        level,
        "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

pub(super) fn parse_model_value(value: &str) -> Option<ModelSpec<'_>> {
    if value.is_empty() || value.len() > MAX_ID_BYTES || has_control_chars(value) {
        return None;
    }
    let slash = value.find('/')?;
    if slash == 0 || slash + 1 >= value.len() {
        return None;
    }
    let provider = &value[..slash];
    let model_id = &value[slash + 1..];
    if provider.eq_ignore_ascii_case("unknown") && model_id.eq_ignore_ascii_case("unknown") {
        return None;
    }
    Some(ModelSpec { provider, model_id })
}

pub(super) fn is_host_slash_command(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix('/') else {
        return false;
    };
    let word = rest.split_whitespace().next().unwrap_or("");
    matches!(
        word,
        "compact"
            | "autocompact"
            | "export"
            | "session"
            | "name"
            | "steering"
            | "follow-up"
            | "changelog"
    )
}

pub(super) fn has_rpc_mode_arg(args: &[String]) -> bool {
    let mut last_mode: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--mode" {
            let Some(val) = args.get(i + 1) else {
                return false;
            };
            last_mode = Some(val.as_str());
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--mode=") {
            last_mode = Some(val);
        }
        i += 1;
    }
    last_mode == Some("rpc")
}

pub(super) fn resume_args_valid(resume: Option<&str>, args: &[String]) -> bool {
    let mut has_no_session = false;
    let mut has_fork = false;
    let mut session_file: Option<&str> = None;
    let mut session_id: Option<&str> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break;
        }
        if arg == "--no-session" {
            has_no_session = true;
            i += 1;
            continue;
        }
        if arg == "--fork" {
            has_fork = true;
            i += 2;
            continue;
        }
        if arg.starts_with("--fork=") {
            has_fork = true;
            i += 1;
            continue;
        }
        if arg == "--session" {
            let Some(val) = args.get(i + 1) else {
                return false;
            };
            if val.is_empty() || val.contains('\0') {
                return false;
            }
            session_file = Some(val.as_str());
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--session=") {
            if val.is_empty() || val.contains('\0') {
                return false;
            }
            session_file = Some(val);
            i += 1;
            continue;
        }
        if arg == "--session-id" {
            let Some(val) = args.get(i + 1) else {
                return false;
            };
            if val.is_empty() || has_control_chars(val) {
                return false;
            }
            session_id = Some(val.as_str());
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--session-id=") {
            if val.is_empty() || has_control_chars(val) {
                return false;
            }
            session_id = Some(val);
            i += 1;
            continue;
        }
        i += 1;
    }

    if has_fork {
        return false;
    }

    match resume {
        Some(expected_id) => {
            if !is_valid_session_id(expected_id) || has_no_session {
                return false;
            }
            match (session_file, session_id) {
                (Some(_), None) => true,
                (None, Some(arg_id)) => arg_id == expected_id,
                _ => false,
            }
        }
        None => session_file.is_none() && session_id.is_none(),
    }
}

pub(super) fn build_prompt_payload(turn: &Turn) -> DriverResult<PromptPayload> {
    let mut message = turn.text.clone();
    for file in &turn.files {
        let link = format_file_link(&turn.cwd, file)?;
        if !message.is_empty() && !message.ends_with('\n') {
            message.push('\n');
        }
        message.push_str(&link);
        message.push('\n');
        if message.len() > MAX_PROMPT_BYTES {
            return Err("prompt_too_large");
        }
    }
    while message.ends_with('\n') {
        message.pop();
    }

    let mut images = Vec::with_capacity(turn.images.len());
    let mut total_bytes: usize = 0;
    for image_path in &turn.images {
        let (encoded, raw_len) = read_and_encode_image(&turn.cwd, image_path, total_bytes)?;
        total_bytes = total_bytes.saturating_add(raw_len);
        images.push(encoded);
    }

    if message.trim().is_empty() && images.is_empty() {
        return Err("empty_prompt");
    }

    Ok(PromptPayload { message, images })
}

fn read_and_encode_image(
    cwd: &Path,
    image_path: &Path,
    already_used: usize,
) -> DriverResult<(Value, usize)> {
    let resolved = resolve_attachment_path(cwd, image_path);
    let file = File::open(&resolved).map_err(|_| "image_read_failed")?;
    let meta = file.metadata().map_err(|_| "image_read_failed")?;
    if !meta.is_file() {
        return Err("image_read_failed");
    }
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err("image_too_large");
    }

    let cap = (meta.len() as usize).min(MAX_IMAGE_BYTES);
    let mut bytes = Vec::with_capacity(cap);
    file.take((MAX_IMAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "image_read_failed")?;
    if bytes.is_empty() {
        return Err("unsupported_image_type");
    }
    if bytes.len() > MAX_IMAGE_BYTES
        || already_used.saturating_add(bytes.len()) > MAX_TOTAL_IMAGE_BYTES
    {
        return Err("image_too_large");
    }

    let mime = detect_image_mime(&bytes).ok_or("unsupported_image_type")?;
    let data = STANDARD.encode(&bytes);
    let raw_len = bytes.len();
    Ok((
        json!({
            "type": "image",
            "data": data,
            "mimeType": mime,
        }),
        raw_len,
    ))
}

pub(super) fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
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

fn format_file_link(cwd: &Path, path: &Path) -> DriverResult<String> {
    let resolved = resolve_attachment_path(cwd, path);
    let raw = resolved.to_str().ok_or("invalid_file_path")?;
    if raw.is_empty() || raw.contains('\0') {
        return Err("invalid_file_path");
    }
    let normalized = raw.replace('\\', "/");
    let encoded = percent_encode_file_path(&normalized);
    let uri = if normalized.starts_with("//") {
        format!("file:{encoded}")
    } else if normalized.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    };

    let display = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(sanitize_link_name)
        .filter(|s| !s.is_empty());
    Ok(match display {
        Some(name) => format!("[@{name}]({uri})"),
        None => uri,
    })
}

fn resolve_attachment_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_relative() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    }
}

fn sanitize_link_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control() && *c != '[' && *c != ']')
        .collect()
}

fn percent_encode_file_path(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        let safe =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

fn is_valid_session_id(id: &str) -> bool {
    !id.is_empty() && id.trim() == id && id.len() <= MAX_ID_BYTES && !has_control_chars(id)
}

fn is_valid_path(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    path.to_str().is_some_and(|s| !s.contains('\0'))
}

fn is_safe_program(program: &Path, is_windows: bool) -> bool {
    let Some(raw) = program.to_str() else {
        return false;
    };
    if raw.trim().is_empty() || raw.len() > MAX_ARG_BYTES || has_control_chars(raw) {
        return false;
    }
    if is_windows
        && (is_windows_device_path_str(raw)
            || is_windows_batch_shim_str(raw)
            || is_node_script_str(raw))
    {
        return false;
    }
    true
}

fn is_safe_cwd(cwd: &Path, is_windows: bool) -> bool {
    let Some(raw) = cwd.to_str() else {
        return false;
    };
    if raw.trim().is_empty() || raw.len() > MAX_ARG_BYTES || has_control_chars(raw) {
        return false;
    }
    if is_windows && is_windows_device_path_str(raw) {
        return false;
    }
    true
}

fn pi_cli_args<'a>(program: &Path, args: &'a [String], is_windows: bool) -> Option<&'a [String]> {
    if args.len() > MAX_ARGS_COUNT
        || args
            .iter()
            .any(|arg| arg.len() > MAX_ARG_BYTES || has_control_chars(arg))
    {
        return None;
    }
    if is_node_runner_program(program) {
        let (script, rest) = args.split_first()?;
        if script.is_empty()
            || script.starts_with('-')
            || !is_node_script_str(script)
            || script.split(['/', '\\']).any(|seg| seg == "..")
        {
            return None;
        }
        if is_windows {
            if !is_strict_windows_absolute_path_str(script) || is_windows_device_path_str(script) {
                return None;
            }
        } else if !script.starts_with('/') {
            return None;
        }
        return Some(rest);
    }
    Some(args)
}

fn is_node_runner_program(program: &Path) -> bool {
    let Some(raw) = program.to_str() else {
        return false;
    };
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return false;
    }
    let base = path_basename_any(trimmed);
    base.eq_ignore_ascii_case("node") || base.eq_ignore_ascii_case("node.exe")
}

fn path_basename_any(raw: &str) -> &str {
    let base_start = raw
        .rfind(['/', '\\'])
        .map(|idx| idx + 1)
        .unwrap_or_else(|| {
            let bytes = raw.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                2
            } else {
                0
            }
        });
    &raw[base_start..]
}

fn is_windows_batch_shim_str(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches([' ', '\t', '.']);
    if trimmed.is_empty() {
        return false;
    }
    let lower = path_basename_any(trimmed).to_ascii_lowercase();
    lower.ends_with(".bat") || lower.ends_with(".cmd")
}

fn is_node_script_str(raw: &str) -> bool {
    let base = path_basename_any(raw);
    let lower = base.to_ascii_lowercase();
    (lower.ends_with(".js") && lower.len() > 3)
        || (lower.ends_with(".mjs") && lower.len() > 4)
        || (lower.ends_with(".cjs") && lower.len() > 4)
}

fn is_strict_windows_absolute_path_str(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if bytes.len() > 2
        && ((bytes[0] == b'\\' && bytes[1] == b'\\') || (bytes[0] == b'/' && bytes[1] == b'/'))
    {
        let rest = &path[2..];
        let mut parts = rest.split(['\\', '/']).filter(|s| !s.is_empty());
        return parts.next().is_some() && parts.next().is_some();
    }
    false
}

fn is_windows_device_path_str(raw: &str) -> bool {
    let normalized = raw.replace('/', "\\").to_ascii_lowercase();
    normalized.starts_with(r"\\.\")
        || normalized.starts_with(r"\??\")
        || normalized.starts_with(r"\\?\pipe\")
}

fn has_control_chars(value: &str) -> bool {
    value.bytes().any(|b| b < 0x20 || b == 0x7F)
}
