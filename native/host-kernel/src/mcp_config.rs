//! Bounded MCP configuration discovery, JSONC parsing, watch-target resolution, and paste parsing.
//!
//! File I/O and large JSONC document parsing (such as multi-megabyte `.claude.json` files) run on
//! libuv worker threads via N-API `AsyncTask` without blocking the host event loop or leaking
//! configuration contents and secrets in error messages. Non-empty TOML (`codex`) and YAML
//! (`yaml`) files are read with the same bounded non-blocking checks and returned to JavaScript
//! for `@decimalturn/toml-patch` and `yaml` parsing so their exact diagnostics and custom tags
//! are preserved without duplicate parsers.

mod jsonc;
mod paste;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use napi::bindgen_prelude::{AsyncTask, Env, Result, Task};
use napi_derive::napi;

use crate::host_paths::{dirname_for_platform, open_nonblocking_readonly};
use crate::js_text::trim_js;

use jsonc::{JsonObject, JsonValue, ParseOptions, RootFilter, parse_document};
use paste::{PasteOutcome, parse_mcp_paste_input};

const DEFAULT_MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const MCP_BRIDGE_NAME: &str = "kettu-mcp-bridge";

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeMcpConfigFileInput {
    pub path: String,
    pub layout: String,
    pub projects: Option<Vec<String>>,
    pub respect_project_disabled: Option<bool>,
    pub first_of: Option<String>,
}

#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct NativeMcpScanOptions {
    pub max_bytes: Option<u32>,
    pub include_secrets: Option<bool>,
    pub exclude_bridge: Option<bool>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpValue {
    pub name: String,
    /// Fixed literal or shell reference when `Some`; unset/stored secret input when `None`.
    pub value: Option<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpSecretPair {
    pub name: String,
    pub value: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpParsedServer {
    pub name: String,
    pub spec_type: String,
    pub url: Option<String>,
    pub transport: Option<String>,
    pub headers: Option<Vec<NativeMcpValue>>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<Vec<NativeMcpValue>>,
    pub secrets: Option<Vec<NativeMcpSecretPair>>,
    pub project: Option<String>,
    /// Set only for HTTP entries disabled in `claude` `disabledMcpServers` so JavaScript can still
    /// run WHATWG URL validation (recording `invalid-server` if malformed) before dropping them.
    pub disabled_by_project: Option<bool>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpConfigErrorInfo {
    pub reason: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpScannedFile {
    pub index: u32,
    /// `"parsed"`, `"raw"`, or `"error"`.
    pub kind: String,
    pub servers: Option<Vec<NativeMcpParsedServer>>,
    pub error: Option<NativeMcpConfigErrorInfo>,
    pub raw_text: Option<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpNamesFile {
    pub index: u32,
    /// `"names"` or `"raw"`.
    pub kind: String,
    pub names: Option<Vec<String>>,
    pub raw_text: Option<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpWatchTarget {
    pub folder: String,
    pub names: Vec<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpJsoncParseResult {
    pub servers: Vec<NativeMcpParsedServer>,
    pub error: Option<NativeMcpConfigErrorInfo>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeMcpPasteResult {
    /// `"servers"`, `"url"`, `"invalid-paste"`, or `"invalid-server"`.
    pub kind: String,
    pub servers: Option<Vec<NativeMcpParsedServer>>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsoncLayout {
    Standard,
    Claude,
    Opencode,
    Vscode,
    Zed,
}

impl JsoncLayout {
    fn parse(layout: &str) -> Option<Self> {
        match layout {
            "standard" => Some(Self::Standard),
            "claude" => Some(Self::Claude),
            "opencode" => Some(Self::Opencode),
            "vscode" => Some(Self::Vscode),
            "zed" => Some(Self::Zed),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum BoundedRead {
    Missing,
    Ok(String),
    Error(&'static str),
}

fn is_permission_error(err: &io::Error) -> bool {
    #[cfg(unix)]
    if matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM)) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(5 | 1314 | 1920)) {
        return true;
    }
    err.kind() == io::ErrorKind::PermissionDenied
}

fn read_bounded_config_file(path: &str, max_bytes: u64) -> BoundedRead {
    if path.is_empty() {
        return BoundedRead::Missing;
    }
    if path.contains('\0') {
        return BoundedRead::Error("unreadable");
    }
    let target = Path::new(path);
    let mut file = match open_nonblocking_readonly(target) {
        Ok(file) => file,
        Err(err) => {
            if err.kind() == io::ErrorKind::NotFound {
                // Distinguish a genuinely absent path from a dangling symlink.
                return match fs::symlink_metadata(target) {
                    Ok(_) => BoundedRead::Error("unreadable"),
                    Err(_) => BoundedRead::Missing,
                };
            }
            #[cfg(windows)]
            if err.raw_os_error() == Some(5) && fs::metadata(target).is_ok_and(|meta| meta.is_dir())
            {
                return BoundedRead::Error("not-file");
            }
            return if is_permission_error(&err) {
                BoundedRead::Error("permission")
            } else {
                BoundedRead::Error("unreadable")
            };
        }
    };

    let meta = match file.metadata() {
        Ok(meta) => meta,
        Err(err) => {
            return if is_permission_error(&err) {
                BoundedRead::Error("permission")
            } else {
                BoundedRead::Error("unreadable")
            };
        }
    };
    if !meta.is_file() {
        return BoundedRead::Error("not-file");
    }
    let size = meta.len();
    if size > max_bytes {
        return BoundedRead::Error("too-large");
    }
    let Ok(expected) = usize::try_from(size) else {
        return BoundedRead::Error("too-large");
    };
    let Some(alloc_len) = expected.checked_add(1) else {
        return BoundedRead::Error("too-large");
    };

    // Read up to `size + 1` bytes so a file growing past its statted length is rejected.
    let mut buffer = vec![0u8; alloc_len];
    let mut total = 0usize;
    while total < buffer.len() {
        match file.read(&mut buffer[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                return if is_permission_error(&err) {
                    BoundedRead::Error("permission")
                } else {
                    BoundedRead::Error("unreadable")
                };
            }
        }
    }
    if total > expected {
        return BoundedRead::Error("unreadable");
    }
    buffer.truncate(total);
    let text = match String::from_utf8(buffer) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    };
    BoundedRead::Ok(text)
}

fn is_empty_config_text(text: &str) -> bool {
    let content = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    trim_js(content).is_empty()
}

fn is_env_ident(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_shell_reference(value: &str) -> bool {
    let rest = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("Basic "))
        .unwrap_or(value);
    rest.strip_prefix("${")
        .and_then(|inner| inner.strip_suffix('}'))
        .is_some_and(is_env_ident)
}

/// Fast, conservative pre-check matching WHATWG URL rules for `http:`/`https:` without credentials.
///
/// Rejects non-http(s) schemes and any non-empty `user`/`pass` before `@` in the authority right
/// in Rust so credentialed URLs never cross FFI; JS still performs full WHATWG `new URL()` host
/// and port validation on accepted candidates.
fn passes_http_url_precheck(raw: &str) -> bool {
    let trimmed = raw.trim_matches(|ch: char| ch <= '\u{0020}');
    let cleaned: String = trimmed
        .chars()
        .filter(|&ch| !matches!(ch, '\t' | '\n' | '\r'))
        .collect();
    let bytes = cleaned.as_bytes();
    let rest = if bytes.len() >= 5 && bytes[..5].eq_ignore_ascii_case(b"http:") {
        &cleaned[5..]
    } else if bytes.len() >= 6 && bytes[..6].eq_ignore_ascii_case(b"https:") {
        &cleaned[6..]
    } else {
        return false;
    };
    let after_slashes = rest.trim_start_matches(['/', '\\']);
    let authority_end = after_slashes
        .find(['/', '\\', '?', '#'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..authority_end];
    if let Some(at) = authority.rfind('@') {
        let userinfo = &authority[..at];
        let (user, pass) = match userinfo.find(':') {
            Some(colon) => (&userinfo[..colon], &userinfo[colon + 1..]),
            None => (userinfo, ""),
        };
        if !user.is_empty() || !pass.is_empty() {
            return false;
        }
    }
    true
}

fn extract_string_map(value: Option<&JsonValue>) -> std::result::Result<Vec<(String, String)>, ()> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let Some(table) = value.as_object() else {
        return Err(());
    };
    let ordered = table.entries_js_order();
    let mut out = Vec::with_capacity(ordered.len());
    for (name, item) in ordered {
        let Some(text) = item.as_str() else {
            return Err(());
        };
        out.push((name.to_string(), text.to_string()));
    }
    Ok(out)
}

fn extract_inputs(
    values: Vec<(String, String)>,
    secrets: &mut Vec<NativeMcpSecretPair>,
    case_insensitive: bool,
    empty_as_literal: bool,
    include_secrets: bool,
) -> Vec<NativeMcpValue> {
    // Match JS `Map` overwrite semantics in O(n): keep first-seen slot while updating name & value.
    let mut unique: Vec<(String, String)> = Vec::with_capacity(values.len());
    let mut index: HashMap<String, usize> = HashMap::with_capacity(values.len());
    for (name, value) in values {
        let key = if case_insensitive {
            name.to_lowercase()
        } else {
            name.clone()
        };
        if let Some(&slot) = index.get(&key) {
            unique[slot] = (name, value);
        } else {
            let slot = unique.len();
            index.insert(key, slot);
            unique.push((name, value));
        }
    }

    let mut out = Vec::with_capacity(unique.len());
    for (name, value) in unique {
        if is_shell_reference(&value) {
            out.push(NativeMcpValue {
                name,
                value: Some(value),
            });
            continue;
        }
        if value.is_empty() {
            out.push(NativeMcpValue {
                name,
                value: if empty_as_literal {
                    Some(String::new())
                } else {
                    None
                },
            });
            continue;
        }
        if include_secrets {
            secrets.push(NativeMcpSecretPair {
                name: name.clone(),
                value,
            });
        }
        out.push(NativeMcpValue { name, value: None });
    }
    out
}

fn coalesce<'a>(a: Option<&'a JsonValue>, b: Option<&'a JsonValue>) -> Option<&'a JsonValue> {
    match a {
        Some(value) if !value.is_null() => Some(value),
        _ => b,
    }
}

fn is_bridge_stdio(command: &str, args: &[String]) -> bool {
    if args.first().map(String::as_str) != Some("mcp")
        || args.get(1).map(String::as_str) != Some("connect")
    {
        return false;
    }
    let Some(base) = command.rsplit(['\\', '/']).next() else {
        return false;
    };
    let stem = if base.len() >= 4 && base.as_bytes()[base.len() - 4..].eq_ignore_ascii_case(b".exe")
    {
        &base[..base.len() - 4]
    } else {
        base
    };
    stem == MCP_BRIDGE_NAME || stem == "kettu"
}

pub(crate) fn extract_configured_mcp(
    name: &str,
    raw: &JsonValue,
    project_override: Option<String>,
    empty_as_literal: bool,
    include_secrets: bool,
) -> std::result::Result<Option<NativeMcpParsedServer>, ()> {
    let Some(server) = raw.as_object() else {
        return Err(());
    };
    if server.get("enabled").and_then(JsonValue::as_bool) == Some(false)
        || server.get("disabled").and_then(JsonValue::as_bool) == Some(true)
    {
        return Ok(None);
    }

    let url_val = coalesce(
        coalesce(server.get("url"), server.get("httpUrl")),
        server.get("serverUrl"),
    );
    if let Some(url) = url_val.and_then(JsonValue::as_str) {
        if !passes_http_url_precheck(url) {
            return Err(());
        }
        let mut references = Vec::new();
        for (header, variable) in extract_string_map(server.get("env_http_headers"))? {
            if !is_env_ident(&variable) {
                return Err(());
            }
            references.push((header, format!("${{{variable}}}")));
        }
        if let Some(bearer_val) = server.get("bearer_token_env_var") {
            let Some(bearer) = bearer_val.as_str() else {
                return Err(());
            };
            if !is_env_ident(bearer) {
                return Err(());
            }
            references.push(("Authorization".to_string(), format!("Bearer ${{{bearer}}}")));
        }
        let mut combined = extract_string_map(server.get("headers"))?;
        combined.extend(extract_string_map(server.get("http_headers"))?);
        combined.extend(references);

        let mut secrets = Vec::new();
        let headers = extract_inputs(
            combined,
            &mut secrets,
            true,
            empty_as_literal,
            include_secrets,
        );
        let is_sse = server.get("type").and_then(JsonValue::as_str) == Some("sse")
            || server.get("transport").and_then(JsonValue::as_str) == Some("sse");
        return Ok(Some(NativeMcpParsedServer {
            name: name.to_string(),
            spec_type: "http".to_string(),
            url: Some(url.to_string()),
            transport: Some(if is_sse { "sse" } else { "streamable-http" }.to_string()),
            headers: Some(headers),
            command: None,
            args: None,
            env: None,
            secrets: if include_secrets { Some(secrets) } else { None },
            project: project_override,
            disabled_by_project: None,
        }));
    }

    let command_field = server.get("command");
    let command_obj = command_field.and_then(JsonValue::as_object);
    let command_words = command_field.and_then(JsonValue::as_array);

    let command_val = coalesce(
        coalesce(
            command_obj.and_then(|obj| obj.get("path")),
            command_words.and_then(|words| words.first()),
        ),
        command_field,
    );
    let Some(command) = command_val.and_then(JsonValue::as_str) else {
        return Err(());
    };
    if trim_js(command).is_empty() {
        return Err(());
    }

    let args = if let Some(words) = command_words {
        let mut out = Vec::with_capacity(words.len().saturating_sub(1));
        for arg in words.iter().skip(1) {
            let Some(text) = arg.as_str() else {
                return Err(());
            };
            out.push(text.to_string());
        }
        out
    } else {
        let args_val = coalesce(
            command_obj.and_then(|obj| obj.get("args")),
            server.get("args"),
        );
        match args_val {
            None | Some(JsonValue::Null) => Vec::new(),
            Some(JsonValue::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(());
                    };
                    out.push(text.to_string());
                }
                out
            }
            Some(_) => return Err(()),
        }
    };

    let env_val = coalesce(
        coalesce(
            command_obj.and_then(|obj| obj.get("env")),
            server.get("env"),
        ),
        server.get("environment"),
    );
    let env_pairs = extract_string_map(env_val)?;
    let mut secrets = Vec::new();
    let env = extract_inputs(
        env_pairs,
        &mut secrets,
        false,
        empty_as_literal,
        include_secrets,
    );
    Ok(Some(NativeMcpParsedServer {
        name: name.to_string(),
        spec_type: "stdio".to_string(),
        url: None,
        transport: None,
        headers: None,
        command: Some(command.to_string()),
        args: Some(args),
        env: Some(env),
        secrets: if include_secrets { Some(secrets) } else { None },
        project: project_override,
        disabled_by_project: None,
    }))
}

fn transform_zed_entry(raw: &JsonValue) -> Option<JsonValue> {
    let server = raw.as_object()?;
    if server.get("source").and_then(JsonValue::as_str) == Some("extension")
        && !server.get("command").is_some_and(JsonValue::is_truthy)
        && !server.get("url").is_some_and(JsonValue::is_truthy)
    {
        let mut disabled = JsonObject::with_capacity(1);
        disabled.insert("enabled".to_string(), JsonValue::Bool(false));
        return Some(JsonValue::Object(disabled));
    }
    let settings = server.get("settings").and_then(JsonValue::as_object)?;
    let mut merged = JsonObject::with_capacity(settings.len() + server.len());
    for (key, value) in settings.entries() {
        merged.insert(key.clone(), value.clone());
    }
    for (key, value) in server.entries() {
        merged.insert(key.clone(), value.clone());
    }
    Some(JsonValue::Object(merged))
}

fn collect_claude_disabled<'a>(
    projects_obj: Option<&'a JsonObject>,
    projects: &[String],
    respect_project_disabled: bool,
) -> HashSet<&'a str> {
    let mut disabled = HashSet::new();
    if respect_project_disabled && let Some(projects_obj) = projects_obj {
        for project_path in projects {
            if let Some(list) = projects_obj
                .get(project_path)
                .and_then(JsonValue::as_object)
                .and_then(|proj| proj.get("disabledMcpServers"))
                .and_then(JsonValue::as_array)
            {
                for item in list {
                    if let Some(name) = item.as_str() {
                        disabled.insert(name);
                    }
                }
            }
        }
    }
    disabled
}

fn parse_jsonc_for_layout(
    text: &str,
    layout: JsoncLayout,
    projects: &[String],
) -> std::result::Result<Option<JsonObject>, NativeMcpConfigErrorInfo> {
    let wanted_projects: HashSet<&str> = if layout == JsoncLayout::Claude {
        projects.iter().map(String::as_str).collect()
    } else {
        HashSet::new()
    };
    let filter = match layout {
        JsoncLayout::Standard | JsoncLayout::Vscode => {
            RootFilter::TopLevel(&["mcpServers", "servers"])
        }
        JsoncLayout::Opencode => RootFilter::TopLevel(&["mcp"]),
        JsoncLayout::Zed => RootFilter::TopLevel(&["context_servers"]),
        JsoncLayout::Claude => RootFilter::Claude {
            projects: &wanted_projects,
        },
    };
    match parse_document(text, ParseOptions::JSONC, filter) {
        Ok(None) => Ok(None),
        Ok(Some(JsonValue::Object(obj))) => Ok(Some(obj)),
        Ok(Some(_)) => Err(NativeMcpConfigErrorInfo {
            reason: "invalid-server".to_string(),
            line: None,
            column: None,
        }),
        Err(err) => Err(NativeMcpConfigErrorInfo {
            reason: "invalid-json".to_string(),
            line: Some(err.line),
            column: Some(err.column),
        }),
    }
}

fn parse_jsonc_config_sync(
    text: &str,
    layout: JsoncLayout,
    projects: &[String],
    respect_project_disabled: bool,
    include_secrets: bool,
    exclude_bridge: bool,
) -> NativeMcpJsoncParseResult {
    let config = match parse_jsonc_for_layout(text, layout, projects) {
        Ok(Some(obj)) => obj,
        Ok(None) => {
            return NativeMcpJsoncParseResult {
                servers: Vec::new(),
                error: None,
            };
        }
        Err(error) => {
            return NativeMcpJsoncParseResult {
                servers: Vec::new(),
                error: Some(error),
            };
        }
    };

    let mut servers = Vec::new();
    let mut malformed = false;
    let add_table = |value: Option<&JsonValue>,
                     project_override: Option<&str>,
                     is_zed: bool,
                     out: &mut Vec<NativeMcpParsedServer>,
                     malformed_flag: &mut bool|
     -> std::result::Result<(), ()> {
        let Some(value) = value else {
            return Ok(());
        };
        let Some(table) = value.as_object() else {
            return Err(());
        };
        for (name, raw) in table.entries_js_order() {
            let transformed = if is_zed {
                transform_zed_entry(raw)
            } else {
                None
            };
            let entry = transformed.as_ref().unwrap_or(raw);
            match extract_configured_mcp(
                name,
                entry,
                project_override.map(str::to_string),
                true,
                include_secrets,
            ) {
                Ok(Some(server)) => {
                    if exclude_bridge
                        && server.spec_type == "stdio"
                        && let (Some(cmd), Some(args)) =
                            (server.command.as_deref(), server.args.as_deref())
                        && is_bridge_stdio(cmd, args)
                    {
                        continue;
                    }
                    out.push(server);
                }
                Ok(None) => {}
                Err(()) => *malformed_flag = true,
            }
        }
        Ok(())
    };

    let table_result = match layout {
        JsoncLayout::Claude => {
            let projects_obj = config.get("projects").and_then(JsonValue::as_object);
            let disabled =
                collect_claude_disabled(projects_obj, projects, respect_project_disabled);
            let mut res = add_table(
                config.get("mcpServers"),
                None,
                false,
                &mut servers,
                &mut malformed,
            );
            if res.is_ok() {
                for project_path in projects {
                    let project_servers = projects_obj
                        .and_then(|map| map.get(project_path))
                        .and_then(JsonValue::as_object)
                        .and_then(|proj| proj.get("mcpServers"));
                    res = add_table(
                        project_servers,
                        Some(project_path),
                        false,
                        &mut servers,
                        &mut malformed,
                    );
                    if res.is_err() {
                        break;
                    }
                }
            }
            if res.is_ok() && !disabled.is_empty() {
                let mut filtered = Vec::with_capacity(servers.len());
                for mut server in servers {
                    if disabled.contains(server.name.as_str()) {
                        // Keep only the minimal URL of disabled HTTP entries so JS can perform
                        // WHATWG URL validation (flipping `invalid-server` if malformed) without
                        // exposing headers, transport, project, or secrets across FFI.
                        if server.spec_type == "http" {
                            server.disabled_by_project = Some(true);
                            server.transport = None;
                            server.headers = None;
                            server.secrets = None;
                            server.project = None;
                            filtered.push(server);
                        }
                    } else {
                        filtered.push(server);
                    }
                }
                servers = filtered;
            }
            res
        }
        JsoncLayout::Opencode => {
            let mcp = config.get("mcp");
            let target = match mcp.and_then(JsonValue::as_object) {
                Some(mcp_obj) => coalesce(mcp_obj.get("servers"), mcp),
                None => mcp,
            };
            add_table(target, None, false, &mut servers, &mut malformed)
        }
        JsoncLayout::Vscode => {
            let target = coalesce(config.get("servers"), config.get("mcpServers"));
            add_table(target, None, false, &mut servers, &mut malformed)
        }
        JsoncLayout::Zed => add_table(
            config.get("context_servers"),
            None,
            true,
            &mut servers,
            &mut malformed,
        ),
        JsoncLayout::Standard => {
            let target = coalesce(config.get("mcpServers"), config.get("servers"));
            add_table(target, None, false, &mut servers, &mut malformed)
        }
    };

    if table_result.is_err() {
        return NativeMcpJsoncParseResult {
            servers: Vec::new(),
            error: Some(NativeMcpConfigErrorInfo {
                reason: "invalid-server".to_string(),
                line: None,
                column: None,
            }),
        };
    }

    NativeMcpJsoncParseResult {
        servers,
        error: if malformed {
            Some(NativeMcpConfigErrorInfo {
                reason: "invalid-server".to_string(),
                line: None,
                column: None,
            })
        } else {
            None
        },
    }
}

fn parse_jsonc_names_sync(
    text: &str,
    layout: JsoncLayout,
    projects: &[String],
    respect_project_disabled: bool,
) -> Vec<String> {
    let Ok(Some(config)) = parse_jsonc_for_layout(text, layout, projects) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    let mut add_keys = |value: Option<&JsonValue>| {
        let Some(table) = value.and_then(JsonValue::as_object) else {
            return;
        };
        for (name, _) in table.entries_js_order() {
            if seen.insert(name.to_string()) {
                names.push(name.to_string());
            }
        }
    };

    match layout {
        JsoncLayout::Claude => {
            let projects_obj = config.get("projects").and_then(JsonValue::as_object);
            let disabled =
                collect_claude_disabled(projects_obj, projects, respect_project_disabled);
            add_keys(config.get("mcpServers"));
            for project_path in projects {
                add_keys(
                    projects_obj
                        .and_then(|map| map.get(project_path))
                        .and_then(JsonValue::as_object)
                        .and_then(|proj| proj.get("mcpServers")),
                );
            }
            if !disabled.is_empty() {
                names.retain(|name| !disabled.contains(name.as_str()));
            }
        }
        JsoncLayout::Opencode => {
            let mcp = config.get("mcp");
            let target = match mcp.and_then(JsonValue::as_object) {
                Some(mcp_obj) => coalesce(mcp_obj.get("servers"), mcp),
                None => mcp,
            };
            add_keys(target);
        }
        JsoncLayout::Vscode => {
            add_keys(coalesce(config.get("servers"), config.get("mcpServers")));
        }
        JsoncLayout::Zed => {
            add_keys(config.get("context_servers"));
        }
        JsoncLayout::Standard => {
            add_keys(coalesce(config.get("mcpServers"), config.get("servers")));
        }
    }

    names
}

fn scan_mcp_configs_sync(
    files: &[NativeMcpConfigFileInput],
    options: &NativeMcpScanOptions,
) -> Vec<NativeMcpScannedFile> {
    let max_bytes = options
        .max_bytes
        .map(u64::from)
        .unwrap_or(DEFAULT_MAX_CONFIG_BYTES);
    let include_secrets = options.include_secrets.unwrap_or(true);
    let exclude_bridge = options.exclude_bridge.unwrap_or(false);
    let mut first_found: HashSet<&str> = HashSet::new();
    let mut results = Vec::new();

    for (idx, file) in files.iter().enumerate() {
        let Ok(index) = u32::try_from(idx) else {
            break;
        };
        if let Some(group) = file.first_of.as_deref()
            && !group.is_empty()
            && first_found.contains(group)
        {
            continue;
        }
        let text = match read_bounded_config_file(&file.path, max_bytes) {
            BoundedRead::Missing => continue,
            BoundedRead::Error(reason) => {
                if let Some(group) = file.first_of.as_deref()
                    && !group.is_empty()
                {
                    first_found.insert(group);
                }
                results.push(NativeMcpScannedFile {
                    index,
                    kind: "error".to_string(),
                    servers: None,
                    error: Some(NativeMcpConfigErrorInfo {
                        reason: reason.to_string(),
                        line: None,
                        column: None,
                    }),
                    raw_text: None,
                });
                continue;
            }
            BoundedRead::Ok(text) => text,
        };

        if let Some(group) = file.first_of.as_deref()
            && !group.is_empty()
        {
            first_found.insert(group);
        }

        if is_empty_config_text(&text) {
            results.push(NativeMcpScannedFile {
                index,
                kind: "parsed".to_string(),
                servers: Some(Vec::new()),
                error: None,
                raw_text: None,
            });
            continue;
        }

        if let Some(layout) = JsoncLayout::parse(&file.layout) {
            let projects = file.projects.as_deref().unwrap_or(&[]);
            let respect_disabled = file.respect_project_disabled.unwrap_or(false);
            let parsed = parse_jsonc_config_sync(
                &text,
                layout,
                projects,
                respect_disabled,
                include_secrets,
                exclude_bridge,
            );
            results.push(NativeMcpScannedFile {
                index,
                kind: "parsed".to_string(),
                servers: Some(parsed.servers),
                error: parsed.error,
                raw_text: None,
            });
        } else {
            results.push(NativeMcpScannedFile {
                index,
                kind: "raw".to_string(),
                servers: None,
                error: None,
                raw_text: Some(text),
            });
        }
    }

    results
}

fn read_mcp_config_names_sync(
    files: &[NativeMcpConfigFileInput],
    max_bytes: Option<u32>,
) -> Vec<NativeMcpNamesFile> {
    let limit = max_bytes.map(u64::from).unwrap_or(DEFAULT_MAX_CONFIG_BYTES);
    let mut first_found: HashSet<&str> = HashSet::new();
    let mut results = Vec::new();

    for (idx, file) in files.iter().enumerate() {
        let Ok(index) = u32::try_from(idx) else {
            break;
        };
        if let Some(group) = file.first_of.as_deref()
            && !group.is_empty()
            && first_found.contains(group)
        {
            continue;
        }
        let text = match read_bounded_config_file(&file.path, limit) {
            BoundedRead::Missing => continue,
            BoundedRead::Error(_) => {
                if let Some(group) = file.first_of.as_deref()
                    && !group.is_empty()
                {
                    first_found.insert(group);
                }
                continue;
            }
            BoundedRead::Ok(text) => text,
        };

        if let Some(group) = file.first_of.as_deref()
            && !group.is_empty()
        {
            first_found.insert(group);
        }

        if is_empty_config_text(&text) {
            continue;
        }

        if let Some(layout) = JsoncLayout::parse(&file.layout) {
            let projects = file.projects.as_deref().unwrap_or(&[]);
            let respect_disabled = file.respect_project_disabled.unwrap_or(false);
            let names = parse_jsonc_names_sync(&text, layout, projects, respect_disabled);
            if !names.is_empty() {
                results.push(NativeMcpNamesFile {
                    index,
                    kind: "names".to_string(),
                    names: Some(names),
                    raw_text: None,
                });
            }
        } else {
            results.push(NativeMcpNamesFile {
                index,
                kind: "raw".to_string(),
                names: None,
                raw_text: Some(text),
            });
        }
    }

    results
}

/// Matches Node.js `path.win32.basename` / `path.posix.basename` (without suffix).
fn basename_for_platform(path: &str, is_windows: bool) -> String {
    if path.is_empty() {
        return String::new();
    }
    if !is_windows {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            return String::new();
        }
        return match trimmed.rfind('/') {
            Some(pos) => trimmed[pos + 1..].to_string(),
            None => trimmed.to_string(),
        };
    }

    let bytes = path.as_bytes();
    let start = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        2
    } else {
        0
    };
    let tail = path[start..].trim_end_matches(['\\', '/']);
    if tail.is_empty() {
        return String::new();
    }
    match tail.rfind(['\\', '/']) {
        Some(pos) => tail[pos + 1..].to_string(),
        None => tail.to_string(),
    }
}

fn resolve_watch_targets_sync(paths: &[String]) -> Vec<NativeMcpWatchTarget> {
    let is_windows = cfg!(windows);
    let mut found: HashMap<String, bool> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut entries: HashMap<String, (Vec<String>, HashSet<String>)> = HashMap::new();

    for path in paths {
        let mut entry = path.clone();
        let mut folder = dirname_for_platform(&entry, is_windows);
        loop {
            let exists = *found
                .entry(folder.clone())
                .or_insert_with(|| fs::metadata(&folder).is_ok_and(|meta| meta.is_dir()));
            if exists || folder == entry {
                break;
            }
            entry = folder;
            folder = dirname_for_platform(&entry, is_windows);
        }
        let name = basename_for_platform(&entry, is_windows);
        let bucket = entries.entry(folder.clone()).or_insert_with(|| {
            order.push(folder.clone());
            (Vec::new(), HashSet::new())
        });
        if bucket.1.insert(name.clone()) {
            bucket.0.push(name);
        }
    }

    order
        .into_iter()
        .filter_map(|folder| {
            entries
                .remove(&folder)
                .map(|(names, _)| NativeMcpWatchTarget { folder, names })
        })
        .collect()
}

pub struct ScanMcpConfigsTask {
    files: Vec<NativeMcpConfigFileInput>,
    options: NativeMcpScanOptions,
}

#[napi]
pub fn scan_mcp_configs(
    files: Vec<NativeMcpConfigFileInput>,
    options: Option<NativeMcpScanOptions>,
) -> AsyncTask<ScanMcpConfigsTask> {
    AsyncTask::new(ScanMcpConfigsTask {
        files,
        options: options.unwrap_or_default(),
    })
}

impl Task for ScanMcpConfigsTask {
    type Output = Vec<NativeMcpScannedFile>;
    type JsValue = Vec<NativeMcpScannedFile>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(scan_mcp_configs_sync(&self.files, &self.options))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

pub struct ReadMcpConfigNamesTask {
    files: Vec<NativeMcpConfigFileInput>,
    max_bytes: Option<u32>,
}

#[napi]
pub fn read_mcp_config_names(
    files: Vec<NativeMcpConfigFileInput>,
    max_bytes: Option<u32>,
) -> AsyncTask<ReadMcpConfigNamesTask> {
    AsyncTask::new(ReadMcpConfigNamesTask { files, max_bytes })
}

impl Task for ReadMcpConfigNamesTask {
    type Output = Vec<NativeMcpNamesFile>;
    type JsValue = Vec<NativeMcpNamesFile>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(read_mcp_config_names_sync(&self.files, self.max_bytes))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

pub struct ResolveMcpWatchTargetsTask {
    paths: Vec<String>,
}

#[napi]
pub fn resolve_mcp_watch_targets(paths: Vec<String>) -> AsyncTask<ResolveMcpWatchTargetsTask> {
    AsyncTask::new(ResolveMcpWatchTargetsTask { paths })
}

impl Task for ResolveMcpWatchTargetsTask {
    type Output = Vec<NativeMcpWatchTarget>;
    type JsValue = Vec<NativeMcpWatchTarget>;

    fn compute(&mut self) -> Result<Self::Output> {
        Ok(resolve_watch_targets_sync(&self.paths))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[napi]
pub fn parse_mcp_config_jsonc(
    text: String,
    layout: String,
    projects: Option<Vec<String>>,
    respect_project_disabled: Option<bool>,
) -> NativeMcpJsoncParseResult {
    let Some(parsed_layout) = JsoncLayout::parse(&layout) else {
        return NativeMcpJsoncParseResult {
            servers: Vec::new(),
            error: Some(NativeMcpConfigErrorInfo {
                reason: "unreadable".to_string(),
                line: None,
                column: None,
            }),
        };
    };
    parse_jsonc_config_sync(
        &text,
        parsed_layout,
        projects.as_deref().unwrap_or(&[]),
        respect_project_disabled.unwrap_or(false),
        true,
        false,
    )
}

#[napi]
pub fn parse_mcp_config_names_jsonc(
    text: String,
    layout: String,
    projects: Option<Vec<String>>,
    respect_project_disabled: Option<bool>,
) -> Vec<String> {
    let Some(parsed_layout) = JsoncLayout::parse(&layout) else {
        return Vec::new();
    };
    parse_jsonc_names_sync(
        &text,
        parsed_layout,
        projects.as_deref().unwrap_or(&[]),
        respect_project_disabled.unwrap_or(false),
    )
}

#[napi]
pub fn parse_mcp_paste_native(input: String) -> NativeMcpPasteResult {
    match parse_mcp_paste_input(&input) {
        PasteOutcome::Servers(servers) => NativeMcpPasteResult {
            kind: "servers".to_string(),
            servers: Some(servers),
            url: None,
        },
        PasteOutcome::Url(url) => NativeMcpPasteResult {
            kind: "url".to_string(),
            servers: None,
            url: Some(url),
        },
        PasteOutcome::InvalidPaste => NativeMcpPasteResult {
            kind: "invalid-paste".to_string(),
            servers: None,
            url: None,
        },
        PasteOutcome::InvalidServer => NativeMcpPasteResult {
            kind: "invalid-server".to_string(),
            servers: None,
            url: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-mcp-config-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn file_input(path: PathBuf, layout: &str) -> NativeMcpConfigFileInput {
        NativeMcpConfigFileInput {
            path: path.to_string_lossy().into_owned(),
            layout: layout.to_string(),
            projects: None,
            respect_project_disabled: None,
            first_of: None,
        }
    }

    #[test]
    fn http_url_precheck_rejects_credentials_and_non_http_schemes() {
        assert!(passes_http_url_precheck("https://mcp.example.com/mcp"));
        assert!(passes_http_url_precheck(
            "http://127.0.0.1:8080/path@at?email=a@b.com#c@d"
        ));
        assert!(passes_http_url_precheck("https://@example.com/mcp"));
        assert!(passes_http_url_precheck("https://:@example.com/mcp"));
        assert!(passes_http_url_precheck("  HtTpS://example.com/mcp  "));

        assert!(!passes_http_url_precheck(
            "https://user:TOP_SECRET@example.com/mcp"
        ));
        assert!(!passes_http_url_precheck("https://user@example.com/mcp"));
        assert!(!passes_http_url_precheck(
            "https://:TOP_SECRET@example.com/mcp"
        ));
        assert!(!passes_http_url_precheck("ftp://example.com/mcp"));
        assert!(!passes_http_url_precheck("not-a-url"));
    }

    #[test]
    fn bounded_read_handles_missing_directory_too_large_and_broken_symlink() {
        let dir = TempDir::new("bounded");
        let missing = dir.join("missing.json");
        assert_eq!(
            read_bounded_config_file(missing.to_str().unwrap(), DEFAULT_MAX_CONFIG_BYTES),
            BoundedRead::Missing
        );

        let sub = dir.join("subdir");
        fs::create_dir(&sub).unwrap();
        assert_eq!(
            read_bounded_config_file(sub.to_str().unwrap(), DEFAULT_MAX_CONFIG_BYTES),
            BoundedRead::Error("not-file")
        );

        let large = dir.join("large.json");
        fs::write(&large, vec![b' '; 64]).unwrap();
        assert_eq!(
            read_bounded_config_file(large.to_str().unwrap(), 32),
            BoundedRead::Error("too-large")
        );

        let dangling = dir.join("dangling.json");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("never-existed"), &dangling).unwrap();
            assert_eq!(
                read_bounded_config_file(dangling.to_str().unwrap(), DEFAULT_MAX_CONFIG_BYTES),
                BoundedRead::Error("unreadable")
            );
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(dir.join("never-existed"), &dangling).is_ok() {
                assert_eq!(
                    read_bounded_config_file(dangling.to_str().unwrap(), DEFAULT_MAX_CONFIG_BYTES),
                    BoundedRead::Error("unreadable")
                );
            }
        }
    }

    #[test]
    fn scan_respects_first_of_bridge_filter_and_secret_suppression() {
        let dir = TempDir::new("scan");
        let first = dir.join("first.json");
        let second = dir.join("second.json");
        let toml = dir.join("config.toml");
        fs::write(&first, "").unwrap();
        fs::write(
            &second,
            r#"{"mcpServers":{"fallback":{"command":"npx","args":["-y","fallback"]}}}"#,
        )
        .unwrap();
        fs::write(&toml, "[mcp_servers.a]\ncommand = \"node\"\n").unwrap();

        let mut f1 = file_input(first.clone(), "standard");
        f1.first_of = Some("group".to_string());
        let mut f2 = file_input(second.clone(), "standard");
        f2.first_of = Some("group".to_string());
        let f3 = file_input(toml.clone(), "codex");

        let scanned = scan_mcp_configs_sync(&[f1, f2, f3], &NativeMcpScanOptions::default());
        assert_eq!(scanned.len(), 2);
        assert_eq!(scanned[0].index, 0);
        assert_eq!(scanned[0].kind, "parsed");
        assert!(scanned[0].servers.as_ref().unwrap().is_empty());
        assert_eq!(scanned[1].index, 2);
        assert_eq!(scanned[1].kind, "raw");
        assert!(
            scanned[1]
                .raw_text
                .as_deref()
                .unwrap()
                .contains("[mcp_servers.a]")
        );

        // Bridge filtering and include_secrets = false must never return secret plaintext.
        let mix = dir.join("mix.json");
        fs::write(
            &mix,
            r#"{
                "mcpServers": {
                    "bridge": {"command": "/usr/local/bin/kettu-mcp-bridge.exe", "args": ["mcp", "connect", "docs"], "env": {"BRIDGE_TOK": "BRIDGE_SECRET"}},
                    "real": {"command": "node", "args": ["app.js"], "env": {"API_KEY": "TOP_SECRET_STDIO", "REF": "${KEEP_REF}", "EMPTY": ""}},
                    "remote": {"url": "https://mcp.example.com/v1", "headers": {"Authorization": "Bearer TOP_SECRET_HTTP", "X-Ref": "${HDR_REF}"}},
                    "cred": {"url": "https://user:TOP_SECRET_CRED@mcp.example.com/v1"}
                }
            }"#,
        )
        .unwrap();
        let scanned_filtered = scan_mcp_configs_sync(
            &[file_input(mix, "standard")],
            &NativeMcpScanOptions {
                max_bytes: None,
                include_secrets: Some(false),
                exclude_bridge: Some(true),
            },
        );
        let debug_dump = format!("{:?}", scanned_filtered);
        assert!(!debug_dump.contains("BRIDGE_SECRET"));
        assert!(!debug_dump.contains("TOP_SECRET_STDIO"));
        assert!(!debug_dump.contains("TOP_SECRET_HTTP"));
        assert!(!debug_dump.contains("TOP_SECRET_CRED"));
        assert_eq!(
            scanned_filtered[0]
                .error
                .as_ref()
                .map(|err| err.reason.as_str()),
            Some("invalid-server")
        );
        let servers = scanned_filtered[0].servers.as_ref().unwrap();
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "real");
        assert_eq!(servers[0].secrets, None);
        assert_eq!(servers[1].name, "remote");
        assert_eq!(servers[1].secrets, None);
    }

    #[test]
    fn claude_zed_opencode_and_header_overwrite_semantics() {
        let claude = r#"{
            "mcpServers": {
                "global": {"command": "node", "args": ["a.js"]},
                "muted": {"url": "https://mcp.example.com/muted", "headers": {"X-Muted": "MUTED_SECRET"}},
                "muted_cred": {"url": "https://u:DISABLED_CRED_SECRET@bad.example.com/mcp"}
            },
            "projects": {
                "/repo": {
                    "mcpServers": {
                        "local": {"url": "https://mcp.example.com/mcp", "headers": {"authorization": "Bearer old", "X-Key": "secret"}, "bearer_token_env_var": "TOK"}
                    },
                    "disabledMcpServers": ["muted", "muted_cred"]
                }
            }
        }"#;
        let parsed = parse_jsonc_config_sync(
            claude,
            JsoncLayout::Claude,
            &["/repo".to_string()],
            true,
            true,
            false,
        );
        // `muted_cred` is rejected in Rust without ever returning its credentialed URL;
        // `muted` retains only minimal URL metadata with headers/secrets stripped.
        let dump = format!("{:?}", parsed);
        assert!(!dump.contains("MUTED_SECRET"));
        assert!(!dump.contains("DISABLED_CRED_SECRET"));
        assert_eq!(
            parsed.error.as_ref().map(|e| e.reason.as_str()),
            Some("invalid-server")
        );
        let active: Vec<&NativeMcpParsedServer> = parsed
            .servers
            .iter()
            .filter(|s| s.disabled_by_project != Some(true))
            .collect();
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].name, "global");
        assert_eq!(active[1].name, "local");
        assert_eq!(active[1].project.as_deref(), Some("/repo"));
        let headers = active[1].headers.as_ref().unwrap();
        assert_eq!(headers[0].name, "Authorization");
        assert_eq!(headers[0].value.as_deref(), Some("Bearer ${TOK}"));
        assert_eq!(headers[1].name, "X-Key");
        assert_eq!(headers[1].value, None);
        let secrets = active[1].secrets.as_ref().unwrap();
        assert_eq!(secrets.len(), 1);
        assert_eq!(secrets[0].name, "X-Key");

        let names =
            parse_jsonc_names_sync(claude, JsoncLayout::Claude, &["/repo".to_string()], true);
        assert_eq!(names, vec!["global".to_string(), "local".to_string()]);

        let zed = r#"{
            "context_servers": {
                "ext": {"source": "extension"},
                "custom": {"settings": {"command": "node", "args": ["1"]}, "args": ["2"]}
            }
        }"#;
        let zed_parsed = parse_jsonc_config_sync(zed, JsoncLayout::Zed, &[], false, true, false);
        assert!(zed_parsed.error.is_none());
        assert_eq!(zed_parsed.servers.len(), 1);
        assert_eq!(zed_parsed.servers[0].name, "custom");
        assert_eq!(
            zed_parsed.servers[0].args.as_deref(),
            Some(&["2".to_string()][..])
        );
    }

    #[test]
    fn resolve_watch_targets_walks_up_to_nearest_existing_directory() {
        let dir = TempDir::new("watch");
        let existing_file = dir.join("mcp.json");
        let missing_nested = dir.join("missing-a").join("missing-b").join("config.json");
        let targets = resolve_watch_targets_sync(&[
            existing_file.to_string_lossy().into_owned(),
            missing_nested.to_string_lossy().into_owned(),
        ]);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].folder, dir.path.to_string_lossy());
        assert_eq!(
            targets[0].names,
            vec!["mcp.json".to_string(), "missing-a".to_string()]
        );
    }

    #[test]
    fn tasks_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ScanMcpConfigsTask>();
        assert_send::<ReadMcpConfigNamesTask>();
        assert_send::<ResolveMcpWatchTargetsTask>();
    }
}
