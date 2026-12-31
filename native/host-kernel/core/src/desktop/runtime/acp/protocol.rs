//! ACP v1/v2 wire-format serialization, bounded parsing, config/mode inspection,
//! prompt content block encoding, and JSON-RPC error classification.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};

use super::super::{DriverResult, Event, Turn};
use super::preflight::{
    AGY_MIN_VERSION, McpSupport, harness_of, has_any_control_chars, has_control_chars,
    version_at_least,
};

pub(super) const ERR_AUTH_REQUIRED: i64 = -32000;
pub(super) const ERR_UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
pub(super) const ERR_REQUEST_CANCELLED: i64 = -32800;
pub(super) const ERR_PARSE_ERROR: i64 = -32700;
pub(super) const ERR_INVALID_REQUEST: i64 = -32600;
pub(super) const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub(super) const ERR_INVALID_PARAMS: i64 = -32602;

pub(super) const MAX_CONFIG_OPTIONS: usize = 128;
pub(super) const MAX_CHOICES_PER_OPTION: usize = 512;
pub(super) const MAX_PERMISSION_OPTIONS: usize = 32;
pub(super) const MAX_TRACKED_TOOLS: usize = 512;
pub(super) const MAX_ID_BYTES: usize = 256;
pub(super) const MAX_TITLE_BYTES: usize = 512;
pub(super) const MAX_DETAIL_BYTES: usize = 4_096;
pub(super) const MAX_TOOL_BODY_BYTES: usize = 32 * 1024;
pub(super) const MAX_TEXT_CHUNK_BYTES: usize = 256 * 1024;

const MAX_IMAGES: usize = 16;
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_FILES: usize = 32;
const MAX_EMBEDDED_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_PROMPT_BYTES: usize = 20 * 1024 * 1024;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
pub(super) struct InitInfo {
    pub(super) protocol_version: u8,
    pub(super) load_session: bool,
    pub(super) resume_session: bool,
    pub(super) mcp: McpSupport,
    pub(super) prompt_image: bool,
    pub(super) prompt_embedded_context: bool,
}

#[derive(Clone, Debug)]
pub(super) struct SelectChoice {
    pub(super) value: String,
    pub(super) model_id: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct ParsedConfigOption {
    pub(super) id: String,
    pub(super) category: String,
    pub(super) is_legacy_mode: bool,
    pub(super) is_legacy_model: bool,
    pub(super) current_value: String,
    pub(super) choices: Vec<SelectChoice>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SessionConfig {
    pub(super) options: Vec<ParsedConfigOption>,
    pub(super) deveco_empty_models: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ToolSnapshot {
    pub(super) title: String,
    pub(super) body: String,
    pub(super) status: String,
}

#[derive(Clone, Debug)]
pub(super) struct ParsedPermissionRequest {
    pub(super) session_id: Option<String>,
    pub(super) tool_event: Option<Event>,
    pub(super) title: String,
    pub(super) detail: String,
    pub(super) options: Vec<Value>,
    pub(super) allowed_option_ids: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) enum IdleStop {
    Running,
    Completed,
    Cancelled,
    AuthRequired,
    Error,
    Invalid,
}

pub(super) fn dual_initialize_params() -> Value {
    let info = json!({
        "name": "Oinas",
        "title": "Oinas",
        "version": APP_VERSION,
    });
    json!({
        "protocolVersion": 2,
        "info": info,
        "capabilities": v2_client_capabilities(),
        "clientInfo": info,
        "clientCapabilities": v1_client_capabilities(),
    })
}

pub(super) fn strict_v1_initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientInfo": {
            "name": "Oinas",
            "title": "Oinas",
            "version": APP_VERSION,
        },
        "clientCapabilities": v1_client_capabilities(),
    })
}

pub(super) fn strict_v2_initialize_params() -> Value {
    json!({
        "protocolVersion": 2,
        "info": {
            "name": "Oinas",
            "title": "Oinas",
            "version": APP_VERSION,
        },
        "capabilities": v2_client_capabilities(),
    })
}

fn v1_client_capabilities() -> Value {
    json!({
        "fs": { "readTextFile": false, "writeTextFile": false },
        "terminal": false,
    })
}

fn v2_client_capabilities() -> Value {
    json!({})
}

/// Detects peers (such as Autohand 0.2.1) that echo `protocolVersion: 2` while actually
/// speaking ACP v1 (`agentInfo` + `agentCapabilities` without `info` or `capabilities`).
pub(super) fn echoes_v2_with_v1_fields(result: &Value) -> bool {
    let Some(obj) = result.as_object() else {
        return false;
    };
    obj.get("protocolVersion").and_then(Value::as_u64) == Some(2)
        && obj.contains_key("agentInfo")
        && obj.contains_key("agentCapabilities")
        && !obj.contains_key("info")
        && !obj.contains_key("capabilities")
}

pub(super) fn supported_protocol_versions(error_data: Option<&Value>) -> Vec<u64> {
    error_data
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("supported"))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default()
}

pub(super) fn parse_init_info(result: &Value, agent_id: &str) -> DriverResult<InitInfo> {
    let Some(obj) = result.as_object() else {
        return Err("invalid_response");
    };
    let protocol_version = match obj.get("protocolVersion").and_then(Value::as_u64) {
        Some(1) => 1u8,
        Some(2) => 2u8,
        _ => return Err("unsupported_protocol_version"),
    };

    let info_obj = if protocol_version == 2 {
        obj.get("info")
            .or_else(|| obj.get("agentInfo"))
            .and_then(Value::as_object)
    } else {
        obj.get("agentInfo")
            .or_else(|| obj.get("info"))
            .and_then(Value::as_object)
    };
    let agent_version = info_obj
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64 && !has_any_control_chars(s))
        .map(ToString::to_string);

    let harness = harness_of(agent_id);
    if harness == "antigravity"
        && let Some(ver) = agent_version.as_deref()
        && !version_at_least(ver, AGY_MIN_VERSION)
    {
        return Err("unsupported_agent_version");
    }

    if protocol_version == 2 {
        let caps = obj.get("capabilities").and_then(Value::as_object);
        let session_caps = caps
            .and_then(|c| c.get("session"))
            .and_then(Value::as_object);
        let mcp_caps = caps.and_then(|c| c.get("mcp")).and_then(Value::as_object);
        let prompt_caps = caps
            .and_then(|c| c.get("prompt"))
            .and_then(Value::as_object);

        let load_session = caps
            .and_then(|c| c.get("loadSession"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || session_caps
                .and_then(|s| s.get("load"))
                .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let resume_session = session_caps
            .and_then(|s| s.get("resume"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let mcp_stdio = mcp_caps
            .and_then(|m| m.get("stdio"))
            .map(|v| !v.is_null() && v.as_bool() != Some(false))
            .unwrap_or(true);
        let undeclared_http = harness == "antigravity"
            && agent_version
                .as_deref()
                .is_some_and(|ver| version_at_least(ver, AGY_MIN_VERSION));
        let mcp_http = undeclared_http
            || mcp_caps
                .and_then(|m| m.get("http"))
                .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let prompt_image = prompt_caps
            .and_then(|p| p.get("image"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let prompt_embedded_context = prompt_caps
            .and_then(|p| p.get("embeddedContext"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));

        return Ok(InitInfo {
            protocol_version,
            load_session,
            resume_session,
            mcp: McpSupport {
                stdio: mcp_stdio,
                http: mcp_http,
                sse: false,
            },
            prompt_image,
            prompt_embedded_context,
        });
    }

    let caps = obj.get("agentCapabilities").and_then(Value::as_object);
    let session_caps = caps
        .and_then(|c| c.get("sessionCapabilities"))
        .and_then(Value::as_object);
    let mcp_caps = caps
        .and_then(|c| c.get("mcpCapabilities"))
        .and_then(Value::as_object);
    let prompt_caps = caps
        .and_then(|c| c.get("promptCapabilities"))
        .and_then(Value::as_object);

    let load_session = caps
        .and_then(|c| c.get("loadSession"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let resume_session = session_caps
        .and_then(|s| s.get("resume"))
        .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
    let undeclared_http = harness == "antigravity"
        && agent_version
            .as_deref()
            .is_some_and(|ver| version_at_least(ver, AGY_MIN_VERSION));
    let mcp_http = undeclared_http
        || mcp_caps
            .and_then(|m| m.get("http"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let mcp_sse = mcp_caps
        .and_then(|m| m.get("sse"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prompt_image = prompt_caps
        .and_then(|p| p.get("image"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prompt_embedded_context = prompt_caps
        .and_then(|p| p.get("embeddedContext"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Ok(InitInfo {
        protocol_version,
        load_session,
        resume_session,
        mcp: McpSupport {
            stdio: true,
            http: mcp_http,
            sse: mcp_sse,
        },
        prompt_image,
        prompt_embedded_context,
    })
}

pub(super) fn parse_session_config(response: &Value) -> SessionConfig {
    let mut cfg = SessionConfig::default();
    let Some(obj) = response.as_object() else {
        return cfg;
    };
    if let Some(items) = obj.get("configOptions").and_then(Value::as_array) {
        cfg.options = parse_config_options_array(items, &mut cfg.deveco_empty_models);
    }

    if !cfg.options.iter().any(|opt| opt.category == "mode")
        && let Some(modes) = obj.get("modes").and_then(Value::as_object)
        && let Some(avail) = modes.get("availableModes").and_then(Value::as_array)
        && !avail.is_empty()
    {
        let current = modes
            .get("currentModeId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut choices = Vec::new();
        for item in avail.iter().take(MAX_CHOICES_PER_OPTION) {
            if let Some(id) = item
                .as_object()
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES)
            {
                choices.push(SelectChoice {
                    value: id.to_string(),
                    model_id: None,
                });
            }
        }
        if !choices.is_empty() {
            cfg.options.push(ParsedConfigOption {
                id: "__mode".to_string(),
                category: "mode".to_string(),
                is_legacy_mode: true,
                is_legacy_model: false,
                current_value: current,
                choices,
            });
        }
    }

    if !cfg.options.iter().any(|opt| opt.category == "model")
        && let Some(models) = obj.get("models").and_then(Value::as_object)
        && let Some(avail) = models.get("availableModels").and_then(Value::as_array)
        && !avail.is_empty()
    {
        let current = models
            .get("currentModelId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut choices = Vec::new();
        for item in avail.iter().take(MAX_CHOICES_PER_OPTION) {
            let Some(mobj) = item.as_object() else {
                continue;
            };
            let Some(id) = mobj
                .get("modelId")
                .or_else(|| mobj.get("id"))
                .or_else(|| mobj.get("value"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES)
            else {
                continue;
            };
            choices.push(SelectChoice {
                value: id.to_string(),
                model_id: Some(id.to_string()),
            });
        }
        if !choices.is_empty() {
            cfg.options.push(ParsedConfigOption {
                id: "model".to_string(),
                category: "model".to_string(),
                is_legacy_mode: false,
                is_legacy_model: true,
                current_value: current,
                choices,
            });
        }
    }

    cfg
}

pub(super) fn parse_config_options_array(
    items: &[Value],
    deveco_empty_models: &mut bool,
) -> Vec<ParsedConfigOption> {
    let mut out = Vec::new();
    for item in items.iter().take(MAX_CONFIG_OPTIONS) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .or_else(|| obj.get("configId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES)
        else {
            continue;
        };
        let opt_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if opt_type != "select" {
            continue;
        }
        let raw_cat = obj.get("category").and_then(Value::as_str);
        let category = match raw_cat {
            Some("mode" | "model" | "model_config" | "thought_level" | "other") => raw_cat.unwrap(),
            Some("context_window") => "model_config",
            _ if id == "mode" => "mode",
            _ if id == "model" => "model",
            _ if id == "thought_level" || id == "reasoning_effort" => "thought_level",
            _ if id == "context_window" => "model_config",
            _ => "other",
        };
        let current_value = obj
            .get("currentValue")
            .or_else(|| obj.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let mut choices = Vec::new();
        if let Some(raw_list) = obj
            .get("options")
            .or_else(|| obj.get("choices"))
            .and_then(Value::as_array)
        {
            for entry in raw_list {
                if choices.len() >= MAX_CHOICES_PER_OPTION {
                    break;
                }
                let Some(eobj) = entry.as_object() else {
                    continue;
                };
                if let Some(group_items) = eobj.get("options").and_then(Value::as_array) {
                    for sub in group_items {
                        if choices.len() >= MAX_CHOICES_PER_OPTION {
                            break;
                        }
                        if let Some(choice) = parse_select_choice(sub) {
                            choices.push(choice);
                        }
                    }
                } else if let Some(choice) = parse_select_choice(entry) {
                    choices.push(choice);
                }
            }
        }
        if category == "model" && choices.is_empty() {
            *deveco_empty_models = true;
        }
        out.push(ParsedConfigOption {
            id: id.to_string(),
            category: category.to_string(),
            is_legacy_mode: false,
            is_legacy_model: false,
            current_value,
            choices,
        });
    }
    out
}

fn parse_select_choice(value: &Value) -> Option<SelectChoice> {
    let obj = value.as_object()?;
    let val = obj
        .get("value")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES)?;
    let model_id = obj
        .get("modelId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES)
        .map(ToString::to_string);
    Some(SelectChoice {
        value: val.to_string(),
        model_id,
    })
}

impl SessionConfig {
    pub(super) fn mode_option(&self) -> Option<&ParsedConfigOption> {
        self.options
            .iter()
            .find(|opt| opt.category == "mode")
            .or_else(|| self.options.iter().find(|opt| opt.id == "mode"))
    }

    pub(super) fn model_option(&self) -> Option<&ParsedConfigOption> {
        self.options
            .iter()
            .find(|opt| opt.category == "model")
            .or_else(|| self.options.iter().find(|opt| opt.id == "model"))
    }

    pub(super) fn effort_option(&self) -> Option<&ParsedConfigOption> {
        self.options
            .iter()
            .find(|opt| opt.category == "thought_level")
            .or_else(|| {
                self.options
                    .iter()
                    .find(|opt| opt.id == "thought_level" || opt.id == "reasoning_effort")
            })
    }

    pub(super) fn merge_from_array(&mut self, items: &[Value]) {
        let mut ignored_empty = false;
        let incoming = parse_config_options_array(items, &mut ignored_empty);
        if incoming.is_empty() {
            return;
        }
        for next in incoming {
            if let Some(slot) = self.options.iter_mut().find(|opt| opt.id == next.id) {
                *slot = next;
            } else if self.options.len() < MAX_CONFIG_OPTIONS {
                self.options.push(next);
            }
        }
    }

    pub(super) fn set_mode_value(&mut self, mode_id: &str) {
        if let Some(slot) = self
            .options
            .iter_mut()
            .find(|opt| opt.category == "mode" || opt.id == "mode")
        {
            slot.current_value = mode_id.to_string();
        }
    }
}

/// Builds bounded ACP `ContentBlock`s from `turn.text`, `turn.images`, and `turn.files`.
pub(super) fn build_prompt_blocks(turn: &Turn, init: &InitInfo) -> DriverResult<Vec<Value>> {
    if turn.images.len() > MAX_IMAGES {
        return Err("attachment_too_large");
    }
    if turn.files.len() > MAX_FILES {
        return Err("attachment_too_large");
    }
    if !turn.images.is_empty() && !init.prompt_image {
        return Err("images_unsupported");
    }

    let mut blocks = Vec::new();
    let mut total_bytes: usize = 0;

    if !turn.text.is_empty() {
        if has_control_chars(&turn.text) {
            return Err("invalid_prompt");
        }
        total_bytes = total_bytes.saturating_add(turn.text.len());
        if total_bytes > MAX_TOTAL_PROMPT_BYTES {
            return Err("attachment_too_large");
        }
        blocks.push(json!({
            "type": "text",
            "text": turn.text,
        }));
    }

    for img_path in &turn.images {
        let bytes = read_bounded_regular_file(img_path, MAX_IMAGE_BYTES)?;
        if bytes.is_empty() {
            return Err("invalid_attachment");
        }
        let mime = detect_image_mime(&bytes, img_path).ok_or("unsupported_image_format")?;
        let encoded = STANDARD.encode(&bytes);
        total_bytes = total_bytes.saturating_add(encoded.len());
        if total_bytes > MAX_TOTAL_PROMPT_BYTES {
            return Err("attachment_too_large");
        }
        let mut block = Map::new();
        block.insert("type".to_string(), Value::String("image".to_string()));
        block.insert("mimeType".to_string(), Value::String(mime.to_string()));
        block.insert("data".to_string(), Value::String(encoded));
        if let Some(uri) = path_to_file_uri(img_path) {
            block.insert("uri".to_string(), Value::String(uri));
        }
        blocks.push(Value::Object(block));
    }

    for file_path in &turn.files {
        let meta = std::fs::metadata(file_path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "attachment_not_found"
            } else {
                "invalid_attachment"
            }
        })?;
        if !meta.is_file() {
            return Err("invalid_attachment");
        }
        let size = meta.len();
        let uri = path_to_file_uri(file_path).ok_or("invalid_attachment")?;
        let name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("attachment")
            .to_string();
        let mime = guess_file_mime(file_path);

        // Embed small UTF-8 text files when the agent supports embeddedContext; keep binary
        // files (and large files) as resource_link so binary blobs never poison model history.
        let mut embedded = false;
        if init.prompt_embedded_context
            && size <= MAX_EMBEDDED_FILE_BYTES
            && !is_binary_mime(mime)
            && let Ok(bytes) = read_bounded_regular_file(file_path, MAX_EMBEDDED_FILE_BYTES)
            && !bytes.contains(&0)
            && let Ok(text) = String::from_utf8(bytes)
        {
            let next_total = total_bytes.saturating_add(text.len());
            if next_total <= MAX_TOTAL_PROMPT_BYTES {
                total_bytes = next_total;
                blocks.push(json!({
                    "type": "resource",
                    "resource": {
                        "uri": uri,
                        "mimeType": mime.unwrap_or("text/plain"),
                        "text": text,
                    }
                }));
                embedded = true;
            }
        }

        if !embedded {
            let mut block = Map::new();
            block.insert(
                "type".to_string(),
                Value::String("resource_link".to_string()),
            );
            block.insert("uri".to_string(), Value::String(uri));
            block.insert("name".to_string(), Value::String(name));
            if let Some(m) = mime {
                block.insert("mimeType".to_string(), Value::String(m.to_string()));
            }
            block.insert("size".to_string(), json!(size));
            blocks.push(Value::Object(block));
        }
    }

    if blocks.is_empty() {
        return Err("empty_prompt");
    }

    Ok(blocks)
}

fn read_bounded_regular_file(path: &Path, max_bytes: u64) -> DriverResult<Vec<u8>> {
    let meta = std::fs::metadata(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            "attachment_not_found"
        } else {
            "invalid_attachment"
        }
    })?;
    if !meta.is_file() {
        return Err("invalid_attachment");
    }
    if meta.len() > max_bytes {
        return Err("attachment_too_large");
    }
    let file = File::open(path).map_err(|_| "invalid_attachment")?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "invalid_attachment")?;
    if (buf.len() as u64) > max_bytes {
        return Err("attachment_too_large");
    }
    Ok(buf)
}

fn detect_image_mime(bytes: &[u8], path: &Path) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn guess_file_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "log" => Some("text/plain"),
        "md" | "markdown" => Some("text/markdown"),
        "json" => Some("application/json"),
        "yaml" | "yml" => Some("text/yaml"),
        "toml" => Some("application/toml"),
        "csv" => Some("text/csv"),
        "html" | "htm" => Some("text/html"),
        "css" => Some("text/css"),
        "xml" | "svg" => Some("application/xml"),
        "rs" => Some("text/x-rust"),
        "ts" | "tsx" => Some("text/typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("text/javascript"),
        "py" => Some("text/x-python"),
        "pdf" => Some("application/pdf"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "zip" => Some("application/zip"),
        _ => None,
    }
}

fn is_binary_mime(mime: Option<&str>) -> bool {
    matches!(
        mime,
        Some(
            "application/pdf"
                | "application/zip"
                | "image/png"
                | "image/jpeg"
                | "image/webp"
                | "image/gif"
        )
    )
}

pub(super) fn path_to_file_uri(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    if raw.is_empty() || has_any_control_chars(raw) {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let prefix = if normalized.starts_with('/') {
        "file://"
    } else {
        "file:///"
    };
    let mut uri = String::with_capacity(prefix.len() + normalized.len() + 16);
    uri.push_str(prefix);
    for (idx, byte) in normalized.bytes().enumerate() {
        // Keep Windows drive colon (e.g. `C:`) unencoded.
        let keep_drive_colon =
            byte == b':' && idx == 1 && normalized.as_bytes()[0].is_ascii_alphabetic();
        if keep_drive_colon
            || byte.is_ascii_alphanumeric()
            || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~')
        {
            uri.push(byte as char);
        } else {
            uri.push('%');
            let hi = b"0123456789ABCDEF"[(byte >> 4) as usize] as char;
            let lo = b"0123456789ABCDEF"[(byte & 0x0F) as usize] as char;
            uri.push(hi);
            uri.push(lo);
        }
    }
    Some(uri)
}

/// Maps an ACP JSON-RPC error object into a static error code without leaking credentials
/// or raw upstream error strings.
pub(super) fn classify_rpc_error(error: &Value) -> &'static str {
    let code = error.get("code").and_then(Value::as_i64);
    if code == Some(ERR_AUTH_REQUIRED) {
        return "auth_required";
    }
    if code == Some(ERR_REQUEST_CANCELLED) {
        return "request_cancelled";
    }
    if looks_like_auth_rejection(error) {
        return "auth_required";
    }
    match code {
        Some(ERR_UNSUPPORTED_PROTOCOL_VERSION) => "unsupported_protocol_version",
        Some(ERR_METHOD_NOT_FOUND) => "method_not_found",
        Some(ERR_INVALID_PARAMS) => "invalid_params",
        Some(ERR_INVALID_REQUEST) => "invalid_request",
        Some(ERR_PARSE_ERROR) => "parse_error",
        _ => "agent_error",
    }
}

/// Detects explicit Antigravity `session/resume` -> `session/load` fallback error matching
/// `isAgySessionLoadFallbackError` in `src/agent-host/acp/agy-session-load-fallback.ts`.
pub(super) fn is_agy_session_load_fallback_error(error: &Value) -> bool {
    let code = error.get("code").and_then(Value::as_i64);
    if code == Some(ERR_AUTH_REQUIRED) {
        return false;
    }
    for text in extract_error_strings(error) {
        let lower = text.to_ascii_lowercase();
        if lower.contains("failed to read session") && lower.contains("session/load") {
            return true;
        }
    }
    false
}

fn looks_like_auth_rejection(error: &Value) -> bool {
    for text in extract_error_strings(error) {
        let lower = text.to_ascii_lowercase();
        if lower.contains("no api key found") && lower.contains("z_ai_api_key") {
            return true;
        }
        if lower.contains("authentication required")
            || lower.contains("not authenticated")
            || lower.contains("invalid_grant")
            || lower.contains("token has been expired or revoked")
        {
            return true;
        }
    }
    false
}

fn extract_error_strings(error: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    if let Some(msg) = error.get("message").and_then(Value::as_str) {
        out.push(msg);
    }
    if let Some(data) = error.get("data") {
        match data {
            Value::String(s) => out.push(s.as_str()),
            Value::Object(map) => {
                for key in ["details", "detail", "message", "error", "reason", "cause"] {
                    if let Some(s) = map.get(key).and_then(Value::as_str) {
                        out.push(s);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Returns `Some(true)` if the auth status update explicitly reports an unauthenticated
/// state, `Some(false)` if authenticated or auth not required, or `None` if unrecognized.
pub(super) fn parse_auth_status_update(params: &Value) -> Option<bool> {
    let obj = params.as_object()?;
    if let Some(state) = obj.get("state").and_then(Value::as_str) {
        return match state {
            "unauthenticated" => Some(true),
            "authenticated" | "not_required" => Some(false),
            _ => None,
        };
    }
    if let Some(status) = obj.get("authStatus").and_then(Value::as_object)
        && let Some(kind) = status.get("kind").and_then(Value::as_str)
    {
        return match kind {
            "none" => Some(true),
            "account" | "api_key" | "external" | "gateway" => Some(false),
            _ => None,
        };
    }
    None
}

/// Parses an incoming `session/request_permission` (ACP v1 or v2) into a safe, bounded
/// permission prompt with normalized `[{ id, name, kind }]` options.
pub(super) fn parse_permission_request(
    params: &Value,
    tools: &mut HashMap<String, ToolSnapshot>,
) -> Option<ParsedPermissionRequest> {
    let obj = params.as_object()?;
    let session_id = obj
        .get("sessionId")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let raw_options = obj.get("options").and_then(Value::as_array)?;
    let mut options = Vec::new();
    let mut allowed_option_ids = Vec::new();
    for raw in raw_options.iter().take(MAX_PERMISSION_OPTIONS) {
        let Some(opt) = raw.as_object() else {
            continue;
        };
        let Some(id) = opt
            .get("optionId")
            .or_else(|| opt.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_any_control_chars(s))
        else {
            continue;
        };
        if allowed_option_ids.iter().any(|existing| existing == id) {
            continue;
        }
        let name = opt
            .get("name")
            .and_then(Value::as_str)
            .map(|s| truncate_utf8(s.trim(), MAX_TITLE_BYTES))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.to_string());
        let kind = match opt.get("kind").and_then(Value::as_str) {
            Some("allow_once") => "allow_once",
            Some("allow_always") => "allow_always",
            Some("reject_once") => "reject_once",
            Some("reject_always") => "reject_always",
            _ => continue,
        };
        let mut mapped = Map::new();
        mapped.insert("id".to_string(), Value::String(id.to_string()));
        mapped.insert("name".to_string(), Value::String(name));
        mapped.insert("kind".to_string(), Value::String(kind.to_string()));
        if let Some(desc) = opt
            .get("description")
            .and_then(Value::as_str)
            .map(|s| truncate_utf8(s.trim(), MAX_DETAIL_BYTES))
            .filter(|s| !s.is_empty())
        {
            mapped.insert("description".to_string(), Value::String(desc));
        }
        allowed_option_ids.push(id.to_string());
        options.push(Value::Object(mapped));
    }

    if options.is_empty() {
        return None;
    }

    let tool_call = obj.get("toolCall").or_else(|| {
        obj.get("subject")
            .and_then(Value::as_object)
            .and_then(|subject| subject.get("toolCall"))
    });

    let mut title = String::from("Permission requested");
    let mut detail = String::new();
    let mut tool_event = None;

    if let Some(tc) = tool_call.and_then(Value::as_object) {
        if let Some(ev) = map_tool_update(tc, tools) {
            if let Event::Tool {
                title: ref t,
                body: ref b,
                ..
            } = ev
            {
                if !t.is_empty() {
                    title = truncate_utf8(t, MAX_TITLE_BYTES);
                }
                if !b.is_empty() {
                    detail = truncate_utf8(b, MAX_DETAIL_BYTES);
                }
            }
            tool_event = Some(ev);
        } else {
            if let Some(t) = tc.get("title").and_then(Value::as_str) {
                let clean = truncate_utf8(t.trim(), MAX_TITLE_BYTES);
                if !clean.is_empty() {
                    title = clean;
                }
            }
            detail = summarize_tool_detail(tc);
        }
    } else if let Some(subject) = obj.get("subject").and_then(Value::as_object) {
        if let Some(t) = subject
            .get("title")
            .or_else(|| subject.get("type"))
            .and_then(Value::as_str)
        {
            let clean = truncate_utf8(t.trim(), MAX_TITLE_BYTES);
            if !clean.is_empty() {
                title = clean;
            }
        }
        if let Some(reason) = subject
            .get("description")
            .or_else(|| subject.get("message"))
            .and_then(Value::as_str)
        {
            detail = truncate_utf8(reason.trim(), MAX_DETAIL_BYTES);
        }
    }

    Some(ParsedPermissionRequest {
        session_id,
        tool_event,
        title,
        detail,
        options,
        allowed_option_ids,
    })
}

/// Maps one ACP `session/update` payload into zero or more runtime `Event`s, plus optional
/// ACP v2 `state_update` idle completion signal.
pub(super) fn map_session_update(
    update: &Value,
    config: &mut SessionConfig,
    tools: &mut HashMap<String, ToolSnapshot>,
    suppress_transcript: bool,
) -> (Vec<Event>, Option<IdleStop>) {
    let mut events = Vec::new();
    let mut idle_stop = None;
    let Some(obj) = update.as_object() else {
        return (events, idle_stop);
    };
    let Some(kind) = obj.get("sessionUpdate").and_then(Value::as_str) else {
        return (events, idle_stop);
    };

    match kind {
        "agent_message_chunk" => {
            if !suppress_transcript {
                if let Some(text) = extract_chunk_text(obj)
                    && !text.is_empty()
                {
                    events.push(Event::Text(truncate_utf8(text, MAX_TEXT_CHUNK_BYTES)));
                }
                if let Some(usage) = obj
                    .get("_meta")
                    .and_then(Value::as_object)
                    .and_then(|meta| meta.get("usage"))
                    .and_then(normalize_usage_totals)
                {
                    events.push(Event::Usage(usage));
                }
            }
        }
        "agent_thought_chunk" => {
            if !suppress_transcript
                && let Some(text) = extract_chunk_text(obj)
                && !text.is_empty()
            {
                events.push(Event::Reasoning(truncate_utf8(text, MAX_TEXT_CHUNK_BYTES)));
            }
        }
        "tool_call" | "tool_call_update" => {
            if !suppress_transcript && let Some(ev) = map_tool_update(obj, tools) {
                events.push(ev);
            }
        }
        "usage_update" => {
            if !suppress_transcript && let Some(usage) = normalize_usage_update(obj) {
                events.push(Event::Usage(usage));
            }
        }
        "config_option_update" => {
            if let Some(items) = obj.get("configOptions").and_then(Value::as_array) {
                config.merge_from_array(items);
            }
        }
        "current_mode_update" => {
            if let Some(mode_id) = obj.get("currentModeId").and_then(Value::as_str) {
                config.set_mode_value(mode_id);
            }
        }
        "state_update" => {
            if let Some(state_obj) = obj.get("state").and_then(Value::as_object) {
                match state_obj.get("state").and_then(Value::as_str) {
                    Some("idle") => {
                        if !suppress_transcript
                            && let Some(usage) =
                                state_obj.get("usage").and_then(normalize_usage_totals)
                        {
                            events.push(Event::Usage(usage));
                        }
                        idle_stop = Some(classify_v2_idle(state_obj));
                    }
                    Some("running" | "requires_action") => {
                        idle_stop = Some(IdleStop::Running);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    (events, idle_stop)
}

/// Maps goose's `_goose/unstable/session/update` notification (`message_usage`) if present.
pub(super) fn map_goose_usage_notification(params: &Value) -> Option<Event> {
    let update = params.as_object()?.get("update")?.as_object()?;
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("message_usage") {
        return None;
    }
    let usage = update.get("usage").and_then(normalize_usage_totals)?;
    Some(Event::Usage(usage))
}

/// Extracts normalized usage from a `session/prompt` response (`usage` or `_meta.quota.model_usage`).
pub(super) fn extract_prompt_response_usage(result: &Value) -> Option<Value> {
    let obj = result.as_object()?;
    if let Some(usage) = obj.get("usage").and_then(normalize_usage_totals) {
        return Some(usage);
    }
    let list = obj
        .get("_meta")
        .and_then(Value::as_object)
        .and_then(|m| m.get("quota"))
        .and_then(Value::as_object)
        .and_then(|q| q.get("model_usage"))
        .and_then(Value::as_array)?;
    let mut models = Vec::new();
    for item in list.iter().take(32) {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(model) = rec.get("model").and_then(Value::as_str) else {
            continue;
        };
        let Some(tc) = rec.get("token_count").and_then(Value::as_object) else {
            continue;
        };
        let Some(input) = tc.get("inputTokens").and_then(Value::as_u64) else {
            continue;
        };
        let Some(output) = tc.get("outputTokens").and_then(Value::as_u64) else {
            continue;
        };
        let cache_read = tc.get("cachedInputTokens").and_then(Value::as_u64);
        let cache_write = tc
            .get("cachedWriteTokens")
            .or_else(|| tc.get("cacheWriteInputTokens"))
            .and_then(Value::as_u64);
        let thought = tc.get("reasoningOutputTokens").and_then(Value::as_u64);
        let total = tc.get("totalTokens").and_then(Value::as_u64);
        let held = cached_in_input(total, input, output, thought, cache_read, cache_write);
        let effective_total =
            total.unwrap_or(input + output + cache_read.unwrap_or(0) + cache_write.unwrap_or(0));
        let mut tokens = Map::new();
        tokens.insert("total".to_string(), json!(effective_total));
        tokens.insert("input".to_string(), json!(input.saturating_sub(held)));
        tokens.insert("output".to_string(), json!(output));
        if let Some(t) = thought {
            tokens.insert("thought".to_string(), json!(t));
        }
        if let Some(r) = cache_read {
            tokens.insert("cacheRead".to_string(), json!(r));
        }
        if let Some(w) = cache_write {
            tokens.insert("cacheWrite".to_string(), json!(w));
        }
        models.push(json!({
            "model": truncate_utf8(model, MAX_ID_BYTES),
            "tokens": Value::Object(tokens),
        }));
    }
    if models.is_empty() {
        None
    } else {
        Some(json!({ "models": models }))
    }
}

fn classify_v2_idle(state_obj: &Map<String, Value>) -> IdleStop {
    match state_obj.get("stopReason").and_then(Value::as_str) {
        Some("end_turn" | "max_tokens" | "max_turn_requests" | "refusal") => IdleStop::Completed,
        Some("cancelled") => IdleStop::Cancelled,
        Some("error") => {
            if let Some(err) = state_obj.get("error")
                && classify_rpc_error(err) == "auth_required"
            {
                return IdleStop::AuthRequired;
            }
            IdleStop::Error
        }
        _ => IdleStop::Invalid,
    }
}

fn extract_chunk_text(obj: &Map<String, Value>) -> Option<&str> {
    let content = obj.get("content")?.as_object()?;
    if content.get("type").and_then(Value::as_str) != Some("text") {
        return None;
    }
    content.get("text").and_then(Value::as_str)
}

fn map_tool_update(
    obj: &Map<String, Value>,
    tools: &mut HashMap<String, ToolSnapshot>,
) -> Option<Event> {
    let id = obj
        .get("toolCallId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES)?;

    let prev = tools.get(id).cloned();
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(|s| truncate_utf8(s.trim(), MAX_TITLE_BYTES))
        .filter(|s| !s.is_empty())
        .or_else(|| prev.as_ref().map(|p| p.title.clone()))
        .unwrap_or_else(|| "Tool call".to_string());

    let status = match obj.get("status").and_then(Value::as_str) {
        Some("pending") => "pending".to_string(),
        Some("in_progress" | "paused") => "in_progress".to_string(),
        Some("completed") => "completed".to_string(),
        Some("failed") => "failed".to_string(),
        Some("cancelled") => "cancelled".to_string(),
        _ => prev
            .as_ref()
            .map(|p| p.status.clone())
            .unwrap_or_else(|| "pending".to_string()),
    };

    let next_body = render_tool_body(obj);
    let body = if !next_body.is_empty() {
        next_body
    } else {
        prev.as_ref().map(|p| p.body.clone()).unwrap_or_default()
    };

    if tools.contains_key(id) || tools.len() < MAX_TRACKED_TOOLS {
        tools.insert(
            id.to_string(),
            ToolSnapshot {
                title: title.clone(),
                body: body.clone(),
                status: status.clone(),
            },
        );
    }

    Some(Event::Tool {
        id: id.to_string(),
        title,
        body,
        status,
    })
}

fn render_tool_body(obj: &Map<String, Value>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(items) = obj.get("content").and_then(Value::as_array) {
        for item in items.iter().take(16) {
            let Some(iobj) = item.as_object() else {
                continue;
            };
            match iobj.get("type").and_then(Value::as_str) {
                Some("content") => {
                    if let Some(text) = iobj
                        .get("content")
                        .and_then(Value::as_object)
                        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
                        .and_then(|c| c.get("text"))
                        .and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        parts.push(truncate_utf8(text, MAX_TOOL_BODY_BYTES));
                    }
                }
                Some("diff") => {
                    if let Some(path) = iobj.get("path").and_then(Value::as_str) {
                        parts.push(format!("Diff: {}", truncate_utf8(path, MAX_TITLE_BYTES)));
                    } else if let Some(patch_text) = iobj
                        .get("patch")
                        .and_then(Value::as_object)
                        .and_then(|p| p.get("text"))
                        .and_then(Value::as_str)
                    {
                        parts.push(truncate_utf8(patch_text, MAX_TOOL_BODY_BYTES));
                    }
                }
                _ => {}
            }
        }
    }

    if parts.is_empty()
        && let Some(detail) = render_raw_value(obj.get("rawOutput"))
    {
        parts.push(detail);
    }
    if parts.is_empty() {
        let summary = summarize_tool_detail(obj);
        if !summary.is_empty() {
            parts.push(summary);
        }
    }

    truncate_utf8(&parts.join("\n"), MAX_TOOL_BODY_BYTES)
}

fn summarize_tool_detail(obj: &Map<String, Value>) -> String {
    if let Some(raw_input) = obj.get("rawInput") {
        if let Some(cmd) = raw_input
            .as_object()
            .and_then(|m| m.get("command").or_else(|| m.get("cmd")))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return truncate_utf8(cmd.trim(), MAX_DETAIL_BYTES);
        }
        if let Some(path) = raw_input
            .as_object()
            .and_then(|m| {
                m.get("path")
                    .or_else(|| m.get("file_path"))
                    .or_else(|| m.get("TargetFile"))
            })
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return truncate_utf8(path.trim(), MAX_DETAIL_BYTES);
        }
        if let Some(rendered) = render_raw_value(Some(raw_input)) {
            return truncate_utf8(&rendered, MAX_DETAIL_BYTES);
        }
    }
    if let Some(locations) = obj.get("locations").and_then(Value::as_array) {
        let paths: Vec<&str> = locations
            .iter()
            .take(8)
            .filter_map(|loc| loc.as_object()?.get("path")?.as_str())
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !paths.is_empty() {
            return truncate_utf8(&paths.join(", "), MAX_DETAIL_BYTES);
        }
    }
    String::new()
}

fn render_raw_value(val: Option<&Value>) -> Option<String> {
    let val = val?;
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_utf8(trimmed, MAX_TOOL_BODY_BYTES))
            }
        }
        Value::Object(map) => {
            // Never serialize sensitive credential-like keys into user-visible tool details.
            let mut safe = Map::new();
            for (k, v) in map.iter().take(16) {
                let lower = k.to_ascii_lowercase();
                if lower.contains("token")
                    || lower.contains("secret")
                    || lower.contains("password")
                    || lower.contains("api_key")
                    || lower.contains("apikey")
                    || lower.contains("authorization")
                    || lower.contains("credential")
                    || lower.contains("private_key")
                    || lower.contains("cookie")
                {
                    safe.insert(k.clone(), Value::String("[redacted]".to_string()));
                } else {
                    safe.insert(k.clone(), v.clone());
                }
            }
            if safe.is_empty() {
                None
            } else {
                serde_json::to_string(&Value::Object(safe))
                    .ok()
                    .map(|s| truncate_utf8(&s, MAX_DETAIL_BYTES))
            }
        }
        _ => None,
    }
}

fn normalize_usage_update(obj: &Map<String, Value>) -> Option<Value> {
    let mut out = Map::new();
    let meta = obj.get("_meta").and_then(Value::as_object);
    let omitted_used = meta
        .and_then(|m| m.get("sh.kettu/omittedUsed"))
        .and_then(Value::as_bool)
        == Some(true);
    let omitted_size = meta
        .and_then(|m| m.get("sh.kettu/omittedSize"))
        .and_then(Value::as_bool)
        == Some(true);

    if !omitted_used && let Some(used) = obj.get("used").and_then(Value::as_u64) {
        out.insert("used".to_string(), json!(used));
    }
    if !omitted_size && let Some(size) = obj.get("size").and_then(Value::as_u64) {
        out.insert("size".to_string(), json!(size));
    }
    if let Some(cost) = obj.get("cost").and_then(Value::as_object)
        && let Some(amount) = cost.get("amount").and_then(Value::as_f64)
        && amount.is_finite()
        && let Some(currency) = cost
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 16)
    {
        out.insert(
            "cost".to_string(),
            json!({ "amount": amount, "currency": currency }),
        );
    }

    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

/// Normalizes ACP `Usage` totals, matching `mapTokenTotals` and `cachedInInput` in `mapper.ts`.
pub(super) fn normalize_usage_totals(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let input = obj.get("inputTokens").and_then(Value::as_u64)?;
    let output = obj.get("outputTokens").and_then(Value::as_u64)?;
    let total = obj.get("totalTokens").and_then(Value::as_u64);
    let thought = obj.get("thoughtTokens").and_then(Value::as_u64);
    let cache_read = obj.get("cachedReadTokens").and_then(Value::as_u64);
    let cache_write = obj.get("cachedWriteTokens").and_then(Value::as_u64);

    let held = cached_in_input(total, input, output, thought, cache_read, cache_write);
    let effective_total =
        total.unwrap_or(input + output + cache_read.unwrap_or(0) + cache_write.unwrap_or(0));

    let mut out = Map::new();
    out.insert("total".to_string(), json!(effective_total));
    out.insert("input".to_string(), json!(input.saturating_sub(held)));
    out.insert("output".to_string(), json!(output));
    if let Some(t) = thought {
        out.insert("thought".to_string(), json!(t));
    }
    if let Some(r) = cache_read {
        out.insert("cacheRead".to_string(), json!(r));
    }
    if let Some(w) = cache_write {
        out.insert("cacheWrite".to_string(), json!(w));
    }
    Some(Value::Object(out))
}

fn cached_in_input(
    total: Option<u64>,
    input: u64,
    output: u64,
    thought: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
) -> u64 {
    let read = cache_read.unwrap_or(0);
    let write = cache_write.unwrap_or(0);
    let Some(total) = total else {
        return 0;
    };
    if read + write == 0 {
        return 0;
    }
    let thought = thought.unwrap_or(0);
    for held in [0u64, read.saturating_add(write), read, write] {
        if held > input {
            continue;
        }
        let sum = input
            .saturating_add(output)
            .saturating_add(read)
            .saturating_add(write)
            .saturating_sub(held);
        if total == sum || total == sum.saturating_add(thought) {
            return held;
        }
    }
    0
}

pub(super) fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_string()
}

pub(super) fn rpc_id_key(id: &Value) -> Option<String> {
    match id {
        Value::String(s) if !s.is_empty() && s.len() <= MAX_ID_BYTES => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}
