//! Strict preflight validation, semver range checks, prompt/file encoding,
//! and MCP server normalization for the native OpenCode server driver.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde_json::{Map, Value, json};

use super::super::{DriverResult, Turn};

/// Minimum and exclusive maximum OpenCode versions verified for `opencode serve`
/// (`OPENCODE.preferred.checked = '>=2.3.2 <3.0.0'` in `src/agent-host/agents/opencode.ts`).
pub(super) const MIN_OPENCODE_VERSION: (u64, u64, u64) = (2, 3, 2);
pub(super) const MAX_OPENCODE_MAJOR_EXCL: u64 = 3;

pub(super) const MAX_ID_BYTES: usize = 256;
pub(super) const MAX_EFFORT_BYTES: usize = 64;
pub(super) const MAX_ARGS_COUNT: usize = 128;
pub(super) const MAX_ARG_BYTES: usize = 4 * 1024;
pub(super) const MAX_PROMPT_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_IMAGES: usize = 20;
pub(super) const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub(super) const MAX_TOTAL_IMAGE_BYTES: usize = 40 * 1024 * 1024;
pub(super) const MAX_FILES: usize = 64;
pub(super) const MAX_MCP_SERVERS: usize = 64;

/// Linked files larger than this are named in prompt text instead of attached,
/// matching `ATTACH_BYTES` in `src/agent-host/opencode/connection.ts`.
pub(super) const ATTACH_BYTES: u64 = 5 * 1024 * 1024;

pub(super) const DEFAULT_EFFORT: &str = "default";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ModelRef {
    pub(super) provider_id: String,
    pub(super) id: String,
    pub(super) variant: Option<String>,
}

impl ModelRef {
    pub(super) fn value(&self) -> String {
        format!("{}/{}", self.provider_id, self.id)
    }

    pub(super) fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_owned(), Value::String(self.id.clone()));
        map.insert(
            "providerID".to_owned(),
            Value::String(self.provider_id.clone()),
        );
        if let Some(variant) = &self.variant
            && !variant.is_empty()
            && variant != DEFAULT_EFFORT
        {
            map.insert("variant".to_owned(), Value::String(variant.clone()));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PromptFile {
    pub(super) uri: String,
    pub(super) name: Option<String>,
    pub(super) inline: bool,
    pub(super) display_path: Option<String>,
}

impl PromptFile {
    pub(super) fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("uri".to_owned(), Value::String(self.uri.clone()));
        if let Some(name) = &self.name {
            map.insert("name".to_owned(), Value::String(name.clone()));
        }
        if self.inline {
            map.insert("source".to_owned(), json!({ "type": "inline" }));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug)]
pub(super) struct PromptPayload {
    pub(super) text: String,
    pub(super) files: Vec<PromptFile>,
}

#[derive(Clone)]
pub(super) struct NormalizedMcp {
    pub(super) name: String,
    pub(super) config: Value,
}

impl std::fmt::Debug for NormalizedMcp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NormalizedMcp")
            .field("name", &self.name)
            .field("config", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(super) struct ValidatedTurn {
    pub(super) cwd: String,
    pub(super) spawn_args: Vec<String>,
    pub(super) resume: Option<String>,
    pub(super) model: Option<ModelRef>,
    pub(super) mode: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) mcp_servers: Vec<NormalizedMcp>,
}

/// Strict preflight determining whether the native OpenCode localhost serve driver
/// may handle `turn`. Returns `false` for explicit ACP fallback (`acp`), non-OpenCode
/// agents, unverified `kettu_*` providers, unsupported MCP transports, Windows
/// batch shims, or non-loopback serve arguments.
pub(super) fn supports(turn: &Turn) -> bool {
    supports_for_platform(turn, cfg!(windows))
}

pub(super) fn supports_for_platform(turn: &Turn, is_windows: bool) -> bool {
    validate_turn_for_platform(turn, is_windows).is_ok()
}

/// Validates all turn fields before spawning or creating any session side effects.
/// Returns `Err("needs_host")` for unsupported host-managed features or Windows
/// shell-backed batch shims, and `Err("invalid_request")` for malformed inputs.
pub(super) fn validate_turn_preflight(turn: &Turn) -> DriverResult<ValidatedTurn> {
    validate_turn_for_platform(turn, cfg!(windows))
}

pub(super) fn validate_turn_for_platform(
    turn: &Turn,
    is_windows: bool,
) -> DriverResult<ValidatedTurn> {
    if turn.agent != "opencode" {
        return Err("unsupported_agent");
    }

    if !is_safe_program(&turn.program, is_windows)? {
        return Err("invalid_request");
    }
    let cwd = validate_cwd(&turn.cwd, is_windows)?;
    let spawn_args = build_serve_args(&turn.args)?;

    let resume = match turn.resume.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if !is_valid_session_id(trimmed) {
                return Err("invalid_session_id");
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };

    let model = match (turn.model.as_deref(), turn.provider.as_ref()) {
        (Some(raw), Some(provider)) => {
            let model = provider.opencode_model(raw)?;
            Some(parse_model_ref(&model).ok_or("invalid_model")?)
        }
        (None, Some(_)) => return Err("invalid_model"),
        (Some(raw), None) => {
            let parsed = parse_model_ref(raw).ok_or("invalid_model")?;
            // Kettu-managed `kettu_*` providers are injected via host config.
            if parsed.provider_id.starts_with("kettu_") {
                return Err("needs_host");
            }
            Some(parsed)
        }
        (None, None) => None,
    };

    let mode = match turn.mode.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.len() > MAX_ID_BYTES
                || has_any_control_chars(trimmed)
                || trimmed.chars().any(char::is_whitespace)
            {
                return Err("invalid_mode");
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };

    let effort = match turn.effort.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.len() > MAX_EFFORT_BYTES
                || has_any_control_chars(trimmed)
                || trimmed.chars().any(char::is_whitespace)
            {
                return Err("invalid_effort");
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };

    if turn.text.len() > MAX_PROMPT_BYTES || turn.text.contains('\0') {
        return Err("invalid_request");
    }
    if turn.images.len() > MAX_IMAGES || turn.files.len() > MAX_FILES {
        return Err("invalid_request");
    }
    for img in &turn.images {
        if !is_safe_attachment_path(img, is_windows) {
            return Err("invalid_request");
        }
    }
    for file in &turn.files {
        if !is_safe_attachment_path(file, is_windows) {
            return Err("invalid_request");
        }
    }
    if turn.text.trim().is_empty() && turn.images.is_empty() && turn.files.is_empty() {
        return Err("empty_prompt");
    }

    let mcp_servers = normalize_mcp_servers(&turn.mcp_servers)?;

    Ok(ValidatedTurn {
        cwd,
        spawn_args,
        resume,
        model,
        mode,
        effort,
        mcp_servers,
    })
}

/// Checks OpenCode's preferred server version range: `>=2.3.2 <3.0.0` (matching
/// `OPENCODE.preferred.checked` in `src/agent-host/agents/opencode.ts` and
/// `inNpmRange(..., { includePrerelease: true })` in `harness-manifest.ts`).
pub(super) fn version_supported(raw: &str) -> bool {
    let Some(ver) = parse_semver_core(raw) else {
        return false;
    };
    ver >= MIN_OPENCODE_VERSION && ver.0 < MAX_OPENCODE_MAJOR_EXCL
}

fn parse_semver_core(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() || trimmed.len() > 128 || has_any_control_chars(trimmed) {
        return None;
    }
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub(super) fn is_valid_session_id(value: &str) -> bool {
    if value.len() <= 4 || value.len() > MAX_ID_BYTES {
        return false;
    }
    let Some(rest) = value.strip_prefix("ses_") else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(super) fn parse_model_ref(value: &str) -> Option<ModelRef> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_BYTES || has_any_control_chars(trimmed) {
        return None;
    }
    let slash = trimmed.find('/')?;
    if slash == 0 || slash + 1 >= trimmed.len() {
        return None;
    }
    let provider_id = &trimmed[..slash];
    let id = &trimmed[slash + 1..];
    if provider_id.chars().any(char::is_whitespace) || id.chars().any(char::is_whitespace) {
        return None;
    }
    Some(ModelRef {
        provider_id: provider_id.to_owned(),
        id: id.to_owned(),
        variant: None,
    })
}

/// Parses a prompt that is a leading slash command (`/name` or `/name args`),
/// matching `COMMAND` in `src/agent-host/opencode/connection.ts`.
pub(super) fn parse_command(text: &str) -> Option<(String, String)> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('/')?;
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let mut name_end = first.len_utf8();
    for (idx, ch) in chars {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            name_end = idx + ch.len_utf8();
        } else if ch == ' ' || ch == '\t' {
            let name = rest[..name_end].to_owned();
            let args = rest[idx..].trim().to_owned();
            return Some((name, args));
        } else {
            return None;
        }
    }
    Some((rest[..name_end].to_owned(), String::new()))
}

/// Extracts `/skill-id` mentions in order of first appearance, matching
/// `mentionedSkillIds` in `src/agent-host/opencode/connection.ts`.
pub(super) fn mentioned_skill_ids(
    text: &str,
    skills: &[String],
    commands: &[String],
) -> Vec<String> {
    if skills.is_empty() || !text.contains('/') {
        return Vec::new();
    }
    let claimed: HashSet<&str> = commands
        .iter()
        .map(String::as_str)
        .chain(std::iter::once("compact"))
        .collect();
    let available: HashSet<&str> = skills
        .iter()
        .map(String::as_str)
        .filter(|id| !id.is_empty() && !claimed.contains(id))
        .collect();
    if available.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            let prev_ok = i == 0
                || bytes[i - 1].is_ascii_whitespace()
                || matches!(bytes[i - 1], b'(' | b'[' | b'{' | b'"' | b'\'' | b'`');
            if prev_ok {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'_' | b'-' | b':' | b'.'))
                {
                    end += 1;
                }
                if end > start {
                    let token = &text[start..end];
                    if available.contains(token) && seen.insert(token) {
                        out.push(token.to_owned());
                    }
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Validates `turn.args` and builds the normalized `opencode serve` argv:
/// `[...prefix, "serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"]`.
/// Rejects explicit ACP fallback (`acp` / `--acp`), non-loopback hostnames,
/// fixed ports, and permission-bypass flags.
fn build_serve_args(args: &[String]) -> DriverResult<Vec<String>> {
    if args.len() > MAX_ARGS_COUNT {
        return Err("invalid_request");
    }
    for arg in args {
        if arg.len() > MAX_ARG_BYTES || has_any_control_chars(arg) {
            return Err("invalid_request");
        }
        let lower = arg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "acp"
                | "--acp"
                | "--dangerously-skip-permissions"
                | "--dangerously-bypass-approvals-and-sandbox"
                | "--yolo"
                | "--auto-approve"
                | "--trust-all-tools"
        ) {
            return Err("unsupported_agent_args");
        }
    }

    let prefix = if args.is_empty() {
        &[][..]
    } else if let Some(serve_pos) = args.iter().position(|a| a == "serve") {
        let before = &args[..serve_pos];
        let after = &args[serve_pos + 1..];
        if before.iter().any(|a| {
            a == "--hostname"
                || a.starts_with("--hostname=")
                || a == "--port"
                || a.starts_with("--port=")
                || a == "--stdio"
        }) {
            return Err("unsupported_agent_args");
        }
        validate_serve_flags(after)?;
        before
    } else {
        return Err("unsupported_agent_args");
    };

    let mut out = Vec::with_capacity(prefix.len() + 6);
    out.extend(prefix.iter().cloned());
    out.push("serve".to_owned());
    out.push("--stdio".to_owned());
    out.push("--hostname".to_owned());
    out.push("127.0.0.1".to_owned());
    out.push("--port".to_owned());
    out.push("0".to_owned());
    Ok(out)
}

fn validate_serve_flags(flags: &[String]) -> DriverResult<()> {
    let mut i = 0;
    while i < flags.len() {
        let flag = flags[i].as_str();
        match flag {
            "--stdio" => i += 1,
            "--hostname" => {
                let Some(val) = flags.get(i + 1) else {
                    return Err("unsupported_agent_args");
                };
                if val != "127.0.0.1" {
                    return Err("unsupported_agent_args");
                }
                i += 2;
            }
            "--port" => {
                let Some(val) = flags.get(i + 1) else {
                    return Err("unsupported_agent_args");
                };
                if val != "0" {
                    return Err("unsupported_agent_args");
                }
                i += 2;
            }
            _ => {
                if let Some(val) = flag.strip_prefix("--hostname=") {
                    if val != "127.0.0.1" {
                        return Err("unsupported_agent_args");
                    }
                    i += 1;
                } else if let Some(val) = flag.strip_prefix("--port=") {
                    if val != "0" {
                        return Err("unsupported_agent_args");
                    }
                    i += 1;
                } else {
                    return Err("unsupported_agent_args");
                }
            }
        }
    }
    Ok(())
}

/// Normalizes MCP servers into OpenCode's `/api/experimental/mcp/{name}` schema,
/// matching `mcpConfig` in `src/agent-host/opencode/connection.ts`.
fn normalize_mcp_servers(servers: &[Value]) -> DriverResult<Vec<NormalizedMcp>> {
    if servers.len() > MAX_MCP_SERVERS {
        return Err("invalid_mcp_server");
    }
    let mut out = Vec::with_capacity(servers.len());
    let mut seen = HashSet::with_capacity(servers.len());

    for raw in servers {
        let Some(obj) = raw.as_object() else {
            return Err("invalid_mcp_server");
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_any_control_chars(s))
        else {
            return Err("invalid_mcp_server");
        };
        if !seen.insert(name.to_owned()) {
            return Err("invalid_mcp_server");
        }

        // Prompt-bearing MCP servers need host instruction injection; delegate cleanly.
        if let Some(prompt) = obj.get("prompt").and_then(Value::as_array)
            && !prompt.is_empty()
        {
            return Err("needs_host");
        }

        let transport =
            obj.get("type")
                .and_then(Value::as_str)
                .unwrap_or(if obj.contains_key("command") {
                    "stdio"
                } else {
                    ""
                });

        match transport {
            "http" => {
                let url = parse_http_url(obj.get("url"))?;
                let headers = parse_kv_map(obj.get("headers"))?;
                out.push(NormalizedMcp {
                    name: name.to_owned(),
                    config: json!({
                        "type": "remote",
                        "url": url,
                        "headers": headers,
                        "oauth": false,
                    }),
                });
            }
            "stdio" => {
                let Some(command) = obj
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty() && !has_any_control_chars(s))
                else {
                    return Err("invalid_mcp_server");
                };
                let args = parse_string_array(obj.get("args"))?;
                let env = parse_kv_map(obj.get("env"))?;
                let mut argv = Vec::with_capacity(1 + args.len());
                argv.push(Value::String(command.to_owned()));
                argv.extend(args.into_iter().map(Value::String));
                out.push(NormalizedMcp {
                    name: name.to_owned(),
                    config: json!({
                        "type": "local",
                        "command": argv,
                        "environment": env,
                    }),
                });
            }
            "sse" => return Err("unsupported_mcp_transport"),
            _ => return Err("invalid_mcp_server"),
        }
    }

    Ok(out)
}

fn parse_http_url(raw: Option<&Value>) -> DriverResult<String> {
    let Some(url) = raw.and_then(Value::as_str).map(str::trim) else {
        return Err("invalid_mcp_server");
    };
    if url.is_empty() || url.len() > MAX_ARG_BYTES || has_any_control_chars(url) {
        return Err("invalid_mcp_server");
    }
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("invalid_mcp_server");
    }
    Ok(url.to_owned())
}

fn parse_string_array(raw: Option<&Value>) -> DriverResult<Vec<String>> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    let Some(items) = val.as_array() else {
        return Err("invalid_mcp_server");
    };
    if items.len() > MAX_ARGS_COUNT {
        return Err("invalid_mcp_server");
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err("invalid_mcp_server");
        };
        if text.len() > MAX_ARG_BYTES || has_any_control_chars(text) {
            return Err("invalid_mcp_server");
        }
        out.push(text.to_owned());
    }
    Ok(out)
}

fn parse_kv_map(raw: Option<&Value>) -> DriverResult<Map<String, Value>> {
    let Some(val) = raw else {
        return Ok(Map::new());
    };
    let mut out = Map::new();
    match val {
        Value::Array(items) => {
            if items.len() > MAX_ARGS_COUNT {
                return Err("invalid_mcp_server");
            }
            for item in items {
                let Some(obj) = item.as_object() else {
                    return Err("invalid_mcp_server");
                };
                let Some(k) = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && !has_any_control_chars(s))
                else {
                    return Err("invalid_mcp_server");
                };
                let Some(v) = obj
                    .get("value")
                    .and_then(Value::as_str)
                    .filter(|s| !has_any_control_chars(s))
                else {
                    return Err("invalid_mcp_server");
                };
                out.insert(k.to_owned(), Value::String(v.to_owned()));
            }
        }
        Value::Object(map) => {
            if map.len() > MAX_ARGS_COUNT {
                return Err("invalid_mcp_server");
            }
            for (k, v) in map {
                if k.is_empty() || has_any_control_chars(k) {
                    return Err("invalid_mcp_server");
                }
                let Some(text) = v.as_str().filter(|s| !has_any_control_chars(s)) else {
                    return Err("invalid_mcp_server");
                };
                out.insert(k.clone(), Value::String(text.to_owned()));
            }
        }
        _ => return Err("invalid_mcp_server"),
    }
    Ok(out)
}

/// Reads and encodes prompt attachments before sending to OpenCode:
/// - Images become inline `data:<mime>;base64,...` entries.
/// - Files `<= ATTACH_BYTES` (or directories) become `file://` URI entries.
/// - Larger or unreadable files are appended as `@<path>` in the prompt text.
pub(super) fn build_prompt_payload(turn: &Turn) -> DriverResult<PromptPayload> {
    let mut files = Vec::with_capacity(turn.images.len() + turn.files.len());
    let mut named: Vec<String> = Vec::new();
    let mut total_image_bytes: usize = 0;

    for image_path in &turn.images {
        let resolved = resolve_attachment_path(&turn.cwd, image_path);
        let (entry, raw_len) = read_inline_image(&resolved, total_image_bytes)?;
        total_image_bytes = total_image_bytes.saturating_add(raw_len);
        files.push(entry);
    }

    for file_path in &turn.files {
        let resolved = resolve_attachment_path(&turn.cwd, file_path);
        let display = resolved.to_string_lossy().into_owned();
        let bytes = match fs::metadata(&resolved) {
            Ok(meta) if meta.is_dir() => Some(0),
            Ok(meta) => Some(meta.len()),
            Err(_) => None,
        };
        if let Some(size) = bytes
            && size <= ATTACH_BYTES
        {
            let uri = file_uri_from_path(&resolved)?;
            let name = resolved
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty());
            files.push(PromptFile {
                uri,
                name,
                inline: false,
                display_path: Some(display),
            });
        } else {
            named.push(display);
        }
    }

    let text = with_named(&turn.text, &named);
    if text.len() > MAX_PROMPT_BYTES {
        return Err("prompt_too_large");
    }
    if text.trim().is_empty() && files.is_empty() {
        return Err("empty_prompt");
    }

    Ok(PromptPayload { text, files })
}

pub(super) fn with_named(text: &str, named: &[String]) -> String {
    if named.is_empty() {
        return text.to_owned();
    }
    let list = named
        .iter()
        .map(|item| format!("@{item}"))
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        list
    } else {
        format!("{text}\n\n{list}")
    }
}

fn read_inline_image(path: &Path, already_used: usize) -> DriverResult<(PromptFile, usize)> {
    let file = File::open(path).map_err(|_| "image_read_failed")?;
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

    let mime = sniff_image_mime(&bytes).ok_or("unsupported_image_type")?;
    let encoded = BASE64_STANDARD.encode(&bytes);
    let ext = mime.split('/').nth(1).unwrap_or("png");
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("image.{ext}"));

    Ok((
        PromptFile {
            uri: format!("data:{mime};base64,{encoded}"),
            name: Some(name),
            inline: true,
            display_path: None,
        },
        bytes.len(),
    ))
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

fn resolve_attachment_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

/// Converts a local filesystem path into a `file://` URI without shell calls.
pub(super) fn file_uri_from_path(path: &Path) -> DriverResult<String> {
    let raw = path.to_str().ok_or("invalid_request")?;
    if raw.is_empty() || has_any_control_chars(raw) {
        return Err("invalid_request");
    }
    if let Some(unc) = raw.strip_prefix(r"\\") {
        let mut out = String::from("file://");
        for (idx, part) in unc.split('\\').enumerate() {
            if idx > 0 {
                out.push('/');
            }
            out.push_str(&encode_uri_component(part));
        }
        return Ok(out);
    }

    let normalized = raw.replace('\\', "/");
    let bytes = normalized.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/' {
        let mut out = String::from("file:///");
        out.push(bytes[0] as char);
        out.push(':');
        for seg in normalized[2..].split('/') {
            if seg.is_empty() {
                continue;
            }
            out.push('/');
            out.push_str(&encode_uri_component(seg));
        }
        return Ok(out);
    }

    if normalized.starts_with('/') {
        let mut out = String::from("file://");
        for seg in normalized.split('/') {
            if seg.is_empty() {
                continue;
            }
            out.push('/');
            out.push_str(&encode_uri_component(seg));
        }
        if out == "file://" {
            out.push('/');
        }
        return Ok(out);
    }

    Err("invalid_request")
}

/// Encodes `location[directory]=<dir>` matching `locationQuery` in `server.ts`.
pub(super) fn location_query(directory: &str) -> String {
    format!(
        "location%5Bdirectory%5D={}",
        encode_uri_component(directory)
    )
}

pub(super) fn encode_uri_component(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

pub(super) fn has_any_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn is_safe_program(program: &Path, is_windows: bool) -> DriverResult<bool> {
    let Some(raw) = program.to_str() else {
        return Ok(false);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_any_control_chars(raw) {
        return Ok(false);
    }
    if is_windows {
        if is_windows_device_path_str(raw) {
            return Ok(false);
        }
        // Refuse shell-backed .bat/.cmd shims before spawning anything.
        if is_windows_batch_shim_str(raw) {
            return Err("needs_host");
        }
    }
    Ok(true)
}

fn validate_cwd(cwd: &Path, is_windows: bool) -> DriverResult<String> {
    let Some(raw) = cwd.to_str() else {
        return Err("invalid_request");
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_any_control_chars(raw) {
        return Err("invalid_request");
    }
    if !is_absolute_any(trimmed) {
        return Err("invalid_request");
    }
    if is_windows && is_windows_device_path_str(trimmed) {
        return Err("invalid_request");
    }
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn is_safe_attachment_path(path: &Path, is_windows: bool) -> bool {
    let Some(raw) = path.to_str() else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_any_control_chars(raw) {
        return false;
    }
    if is_windows && is_windows_device_path_str(trimmed) {
        return false;
    }
    !trimmed.split(['/', '\\']).any(|seg| seg == "..")
}

fn is_absolute_any(path: &str) -> bool {
    if path.starts_with('/') {
        return true;
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    path.starts_with(r"\\") && path.len() > 2
}

pub(super) fn is_windows_batch_shim_str(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches([' ', '\t', '.']);
    if trimmed.is_empty() {
        return false;
    }
    let base_start = trimmed
        .rfind(['/', '\\'])
        .map(|idx| idx + 1)
        .unwrap_or_else(|| {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                2
            } else {
                0
            }
        });
    let base = &trimmed[base_start..];
    let lower = base.to_ascii_lowercase();
    lower.ends_with(".bat") || lower.ends_with(".cmd")
}

pub(super) fn is_windows_device_path_str(raw: &str) -> bool {
    let normalized = raw.replace('/', "\\").to_ascii_lowercase();
    normalized.starts_with(r"\\.\")
        || normalized.starts_with(r"\??\")
        || normalized.starts_with(r"\\?\pipe\")
}
