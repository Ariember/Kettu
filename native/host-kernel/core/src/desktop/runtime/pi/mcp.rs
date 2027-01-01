//! Native Pi MCP server validation, translation, and ephemeral JS extension
//! launch preparation (`-e <temp.mjs>` + `KETTU_MCP_SERVERS` env var).
//!
//! Mirrors `src/agent-host/pi/extension.ts` and `src/agent-host/pi/mcp-extension.ts`:
//! - Never places secrets or tokens in CLI arguments, logs, or the extension file.
//! - Passes `KETTU_MCP_SERVERS` exclusively via child process environment, which
//!   the extension reads once and immediately deletes from `process.env`.
//! - Writes a secret-free ESM extension file with `create_new(true)` in the OS
//!   temp directory and removes it automatically when `PiMcpLaunch` is dropped.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, Metadata, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::super::{DriverResult, Turn};

pub(super) const SERVERS_VARIABLE: &str = "KETTU_MCP_SERVERS";
pub(super) const MCP_RESUME_WAIT_VARIABLE: &str = "KETTU_MCP_RESUME_WAIT";
pub(super) const SERVICE_NAME: &str = "kettu";

const MAX_MCP_SERVERS: usize = 64;
const MAX_ID_BYTES: usize = 256;
const MAX_ARG_BYTES: usize = 4 * 1024;
const MAX_ARGS_COUNT: usize = 256;
const MAX_SETTINGS_BYTES: u64 = 2 * 1024 * 1024;

/// Default direct tools for Oinas's built-in `kettu` MCP server when the caller
/// does not specify `directTools`, matching `DIRECT_TOOLS` in
/// `src/agent-host/pi/extension.ts`.
const DIRECT_TOOLS: &[&str] = &[
    "set_plan",
    "remember",
    "read_memory",
    "update_memory",
    "forget_memory",
    "create_artifact",
];

/// Tools marked alwaysLoad for other harnesses that Pi keeps deferred.
const PI_DEFERRED_ALWAYS_LOAD: &[&str] = &["browser_navigate"];

/// Minimal, secret-free ESM extension loaded by Pi via `-e <path>`.
/// Reads `KETTU_MCP_SERVERS` (and optional `KETTU_MCP_RESUME_WAIT`) once into
/// `globalThis[Symbol.for('kettu.session')]`, immediately deletes those env vars
/// so child commands never inherit tokens, and registers each server via
/// `pi.registerMcpServer(name, config)`.
pub(super) const PI_MCP_EXTENSION_SOURCE: &str = r#"// Written by Oinas: registers Oinas and configured MCP servers in Pi sessions without leaking tokens.
const HELD = Symbol.for('kettu.session')

function parse(text) {
  const list = JSON.parse(text)
  if (!Array.isArray(list)) throw new Error('Invalid MCP configuration')
  return list
}

function parseWaitMs(value) {
  if (typeof value !== 'string' || value.trim() === '') return 3000
  const parsed = Number(value)
  if (!Number.isFinite(parsed) || parsed < 0) return 3000
  return Math.min(10000, Math.floor(parsed))
}

function thirdPartyMcpPrefixes(servers) {
  if (!Array.isArray(servers)) return []
  const prefixes = new Set()
  for (const server of servers) {
    if (!server || typeof server.name !== 'string' || server.name === '') continue
    if (server.name === 'kettu') continue
    if (server.config && typeof server.config === 'object' && server.config.enabled === false) {
      continue
    }
    prefixes.add('mcp__' + server.name.replace(/[^A-Za-z0-9_]/g, '_') + '__')
  }
  return [...prefixes]
}

function hasPriorSessionHistory(ctx) {
  const manager = ctx?.sessionManager
  if (!manager || typeof manager !== 'object') return false
  let entries = null
  try {
    if (typeof manager.getBranch === 'function') entries = manager.getBranch()
    else if (typeof manager.getEntries === 'function') entries = manager.getEntries()
  } catch {
    return false
  }
  if (!Array.isArray(entries) || entries.length === 0) return false
  for (const entry of entries) {
    if (!entry || typeof entry !== 'object') continue
    if (entry.type === 'branch_summary' || entry.type === 'compaction') return true
    if (entry.type === 'message') {
      const role = entry.message?.role
      if (role === 'assistant' || role === 'toolResult') return true
    }
  }
  return false
}

function allThirdPartyMcpReady(pi, prefixes) {
  const rawTools =
    typeof pi.getAllTools === 'function'
      ? pi.getAllTools()
      : typeof pi.getActiveTools === 'function'
        ? pi.getActiveTools()
        : null
  if (!Array.isArray(rawTools)) return true
  const names = rawTools
    .map((tool) => (typeof tool === 'string' ? tool : tool?.name))
    .filter((name) => typeof name === 'string')
  return prefixes.every((prefix) => names.some((name) => name.startsWith(prefix)))
}

async function waitForThirdPartyMcp(pi, prefixes, maxWaitMs, signal) {
  if (prefixes.length === 0 || maxWaitMs <= 0 || signal?.aborted) return
  if (allThirdPartyMcpReady(pi, prefixes)) return
  const deadline = Date.now() + maxWaitMs
  while (!signal?.aborted) {
    const remaining = deadline - Date.now()
    if (remaining <= 0) return
    const delay = Math.min(50, remaining)
    await new Promise((resolve) => {
      const onAbort = () => {
        clearTimeout(timer)
        resolve()
      }
      const timer = setTimeout(() => {
        signal?.removeEventListener('abort', onAbort)
        resolve()
      }, delay)
      timer.unref?.()
      if (signal) signal.addEventListener('abort', onAbort, { once: true })
    })
    if (allThirdPartyMcpReady(pi, prefixes)) return
  }
}

export default function kettu(pi) {
  const env = process.env
  const mcpResumeWait = env.KETTU_MCP_RESUME_WAIT === '1'
  const held = globalThis[HELD] ?? {
    servers: parse(env.KETTU_MCP_SERVERS),
    mcpResumeWait,
    mcpWaitPending: mcpResumeWait,
    mcpResumeWaitMs: parseWaitMs(env.KETTU_MCP_RESUME_WAIT_MS),
    mcpFirstTurnChecked: false,
  }
  globalThis[HELD] = held
  delete env.KETTU_MCP_SERVERS
  delete env.KETTU_MCP_RESUME_WAIT
  delete env.KETTU_MCP_RESUME_WAIT_MS

  const thirdPartyPrefixes = thirdPartyMcpPrefixes(held.servers)
  if (thirdPartyPrefixes.length > 0 && typeof pi.on === 'function') {
    pi.on('session_start', (event) => {
      if (event?.reason === 'resume' || event?.reason === 'fork') {
        held.mcpWaitPending = true
      }
    })
    pi.on('session_tree', () => {
      held.mcpWaitPending = true
    })
    pi.on('before_agent_start', async (event, ctx) => {
      const shouldWait =
        held.mcpWaitPending === true || (!held.mcpFirstTurnChecked && hasPriorSessionHistory(ctx))
      held.mcpFirstTurnChecked = true
      held.mcpWaitPending = false
      if (!shouldWait) return undefined
      try {
        await waitForThirdPartyMcp(
          pi,
          thirdPartyPrefixes,
          held.mcpResumeWaitMs,
          event?.signal ?? ctx?.signal,
        )
      } catch {}
      return undefined
    })
  }

  if (typeof pi.registerMcpServer !== 'function') throw new Error('Pi MCP support is required')
  for (const server of held.servers) {
    pi.registerMcpServer(server.name, server.config)
  }
}
"#;

/// Prepared Pi MCP launch artifacts owned for the lifetime of the child process.
/// Automatically removes the temporary extension file on drop and redacts env values in `Debug`.
pub(crate) struct PiMcpLaunch {
    pub(crate) extra_args: Vec<String>,
    pub(crate) extra_env: Vec<(&'static str, String)>,
    temp_file: PathBuf,
}

impl fmt::Debug for PiMcpLaunch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_env: Vec<(&str, &str)> = self
            .extra_env
            .iter()
            .map(|(k, _)| (*k, "<redacted>"))
            .collect();
        f.debug_struct("PiMcpLaunch")
            .field("extra_args", &self.extra_args)
            .field("extra_env", &redacted_env)
            .field("temp_file", &self.temp_file)
            .finish()
    }
}

impl Drop for PiMcpLaunch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temp_file);
    }
}

struct TranslatedPiMcp {
    servers: Vec<Value>,
    replaces: Vec<String>,
    has_third_party: bool,
}

/// Validates `Turn.mcp_servers` for Pi before spawning or sending any RPC frames.
/// Fails closed for `sse`, non-empty `prompt`, duplicate names, or malformed entries.
pub(super) fn validate_mcp_servers(servers: &[Value]) -> DriverResult<()> {
    translate_mcp_servers(servers, false).map(|_| ())
}

/// Prepares `-e <temp.mjs>` CLI args, optional `--exclude-tools`, and `KETTU_MCP_SERVERS`
/// env var for a Pi turn with non-empty `Turn.mcp_servers`.
pub(crate) fn prepare_mcp_launch(turn: &Turn) -> DriverResult<PiMcpLaunch> {
    let by_extension = detect_uses_mcp_extension();
    prepare_mcp_launch_with_mode(turn, by_extension)
}

pub(super) fn prepare_mcp_launch_with_mode(
    turn: &Turn,
    by_extension: bool,
) -> DriverResult<PiMcpLaunch> {
    let translated = translate_mcp_servers(&turn.mcp_servers, by_extension)?;
    let servers_json = serde_json::to_string(&translated.servers).map_err(|_| "invalid_request")?;

    let temp_file = write_ephemeral_extension()?;
    let ext_path = temp_file.to_str().ok_or("spawn_failed")?.to_owned();

    let mut extra_args = vec!["-e".to_owned(), ext_path];
    if !translated.replaces.is_empty() {
        let tools: Vec<String> = translated
            .replaces
            .iter()
            .map(|name| format!("mcp__{}__*", sanitize_tool_segment(name)))
            .collect();
        extra_args.push("--exclude-tools".to_owned());
        extra_args.push(tools.join(","));
    }

    let mut extra_env = vec![(SERVERS_VARIABLE, servers_json)];
    if turn.resume.is_some() && translated.has_third_party {
        extra_env.push((MCP_RESUME_WAIT_VARIABLE, "1".to_owned()));
    }

    Ok(PiMcpLaunch {
        extra_args,
        extra_env,
        temp_file,
    })
}

fn translate_mcp_servers(servers: &[Value], by_extension: bool) -> DriverResult<TranslatedPiMcp> {
    if servers.len() > MAX_MCP_SERVERS {
        return Err("invalid_mcp_server");
    }

    let mut out = Vec::with_capacity(servers.len());
    let mut seen_raw = HashSet::with_capacity(servers.len());
    let mut taken_pi = HashSet::with_capacity(servers.len());
    let mut replaces = Vec::new();
    let mut seen_replaces = HashSet::new();
    let mut has_third_party = false;

    for raw in servers {
        let Some(obj) = raw.as_object() else {
            return Err("invalid_mcp_server");
        };
        let Some(raw_name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_any_control_chars(s))
        else {
            return Err("invalid_mcp_server");
        };
        if !seen_raw.insert(raw_name.to_owned()) {
            return Err("invalid_mcp_server");
        }

        // Pi does not inject per-server `prompt` instructions; validate shape and
        // reject non-empty prompts with an explicit unsupported feature error.
        if let Some(prompt_val) = obj.get("prompt").filter(|v| !v.is_null()) {
            match prompt_val {
                Value::String(text) => {
                    if text.len() > MAX_ARG_BYTES || has_disallowed_prompt_control(text) {
                        return Err("invalid_mcp_server");
                    }
                    if !text.trim().is_empty() {
                        return Err("unsupported_mcp_feature");
                    }
                }
                Value::Array(items) => {
                    if items.len() > MAX_ARGS_COUNT {
                        return Err("invalid_mcp_server");
                    }
                    let mut has_non_empty = false;
                    for item in items {
                        let Some(text) = item.as_str() else {
                            return Err("invalid_mcp_server");
                        };
                        if text.len() > MAX_ARG_BYTES || has_disallowed_prompt_control(text) {
                            return Err("invalid_mcp_server");
                        }
                        if !text.trim().is_empty() {
                            has_non_empty = true;
                        }
                    }
                    if has_non_empty {
                        return Err("unsupported_mcp_feature");
                    }
                }
                _ => return Err("invalid_mcp_server"),
            }
        }

        if let Some(raw_replaces) = obj.get("replaces").filter(|v| !v.is_null()) {
            let arr = raw_replaces.as_array().ok_or("invalid_mcp_server")?;
            if arr.len() > MAX_ARGS_COUNT {
                return Err("invalid_mcp_server");
            }
            for item in arr {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_any_control_chars(s)
                    })
                    .ok_or("invalid_mcp_server")?;
                if seen_replaces.insert(s.to_owned()) {
                    replaces.push(s.to_owned());
                }
            }
        }

        // Validate optional `autoAllow` if present (native Pi runs without Kettu's permission gate).
        if let Some(raw_allow) = obj.get("autoAllow").filter(|v| !v.is_null()) {
            let arr = raw_allow.as_array().ok_or("invalid_mcp_server")?;
            if arr.len() > MAX_ARGS_COUNT {
                return Err("invalid_mcp_server");
            }
            for item in arr {
                let s = item.as_str().ok_or("invalid_mcp_server")?;
                if s.len() > MAX_ID_BYTES || has_any_control_chars(s) {
                    return Err("invalid_mcp_server");
                }
            }
        }

        let explicit_direct_tools = match obj.get("directTools").filter(|v| !v.is_null()) {
            None => None,
            Some(val) => {
                let arr = val.as_array().ok_or("invalid_mcp_server")?;
                if arr.len() > MAX_ARGS_COUNT {
                    return Err("invalid_mcp_server");
                }
                let mut tools = Vec::with_capacity(arr.len());
                for item in arr {
                    let s = item.as_str().ok_or("invalid_mcp_server")?;
                    if s.len() > MAX_ID_BYTES || has_any_control_chars(s) {
                        return Err("invalid_mcp_server");
                    }
                    tools.push(s.to_owned());
                }
                Some(tools)
            }
        };

        let transport =
            obj.get("type")
                .and_then(Value::as_str)
                .unwrap_or(if obj.contains_key("command") {
                    "stdio"
                } else {
                    ""
                });

        let registered_name = allocate_pi_server_name(raw_name, &mut taken_pi);
        if registered_name != SERVICE_NAME {
            has_third_party = true;
        }

        match transport {
            "http" | "streamable_http" | "streamableHttp" => {
                let url = parse_http_url(obj.get("url"))?;
                let headers = parse_kv_map(obj.get("headers"))?;
                let mut config = Map::new();
                config.insert("url".to_owned(), Value::String(url));
                if !headers.is_empty() {
                    config.insert("headers".to_owned(), Value::Object(headers));
                }
                if raw_name == SERVICE_NAME && !by_extension {
                    let direct_list: Vec<String> = match explicit_direct_tools {
                        Some(list) => list,
                        None => DIRECT_TOOLS.iter().map(|s| (*s).to_owned()).collect(),
                    };
                    let mut tool_exposure = Map::new();
                    for tool in direct_list {
                        if !tool.is_empty() && !PI_DEFERRED_ALWAYS_LOAD.contains(&tool.as_str()) {
                            tool_exposure.insert(tool, Value::String("direct".to_owned()));
                        }
                    }
                    config.insert("exposure".to_owned(), Value::String("deferred".to_owned()));
                    config.insert("toolExposure".to_owned(), Value::Object(tool_exposure));
                }
                out.push(json!({
                    "name": registered_name,
                    "config": Value::Object(config),
                }));
            }
            "stdio" => {
                if raw_name == SERVICE_NAME {
                    return Err("invalid_mcp_server");
                }
                let Some(command) = obj
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty() && !has_any_control_chars(s))
                else {
                    return Err("invalid_mcp_server");
                };
                let args = parse_string_array(obj.get("args"))?;
                let env = parse_kv_map(obj.get("env"))?;
                let mut config = Map::new();
                config.insert("command".to_owned(), Value::String(command.to_owned()));
                config.insert(
                    "args".to_owned(),
                    Value::Array(args.into_iter().map(Value::String).collect()),
                );
                if !env.is_empty() {
                    config.insert("env".to_owned(), Value::Object(env));
                }
                out.push(json!({
                    "name": registered_name,
                    "config": Value::Object(config),
                }));
            }
            "sse" => return Err("unsupported_mcp_transport"),
            _ => return Err("invalid_mcp_server"),
        }
    }

    Ok(TranslatedPiMcp {
        servers: out,
        replaces,
        has_third_party,
    })
}

/// Checks whether Pi's `settings.json` turns off built-in MCP or loads `pi-mcp-adapter`,
/// matching `mcpByExtension` in `src/agent-host/pi/mcp-extension.ts`.
pub(super) fn mcp_by_extension(settings_json: &str) -> bool {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(settings_json) else {
        return false;
    };
    let listed = |key: &str| -> Vec<String> {
        root.get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        item.as_object()
                            .and_then(|obj| obj.get("source"))
                            .and_then(Value::as_str)
                            .or_else(|| item.as_str())
                            .map(str::to_owned)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let extensions = listed("extensions");
    if extensions
        .iter()
        .any(|item| item == "-builtin:mcp" || item == "!builtin:mcp")
    {
        return true;
    }
    let packages = listed("packages");
    packages
        .iter()
        .chain(extensions.iter())
        .any(|item| mentions_pi_mcp_adapter(item))
}

fn mentions_pi_mcp_adapter(item: &str) -> bool {
    const NEEDLE: &str = "pi-mcp-adapter";
    let bytes = item.as_bytes();
    let mut start = 0;
    while let Some(rel) = item[start..].find(NEEDLE) {
        let idx = start + rel;
        let end = idx + NEEDLE.len();
        let before_ok = idx == 0 || matches!(bytes[idx - 1], b':' | b'/' | b'\\' | b'@');
        let after_ok =
            end == bytes.len() || matches!(bytes[end], b'@' | b'/' | b'\\' | b'#' | b'.');
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn detect_uses_mcp_extension() -> bool {
    let Some(agent_dir) = resolve_pi_agent_dir() else {
        return false;
    };
    let settings_path = agent_dir.join("settings.json");
    let Ok(meta) = fs::symlink_metadata(&settings_path) else {
        return false;
    };
    if !meta.is_file() || is_symlink_or_reparse(&meta) || meta.len() > MAX_SETTINGS_BYTES {
        return false;
    }
    let Ok(text) = fs::read_to_string(&settings_path) else {
        return false;
    };
    mcp_by_extension(&text)
}

fn resolve_pi_agent_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("PI_CODING_AGENT_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| std::env::var("HOME").ok().filter(|s| !s.trim().is_empty()))?;
    Some(Path::new(&home).join(".pi").join("agent"))
}

fn allocate_pi_server_name(raw: &str, taken: &mut HashSet<String>) -> String {
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base = if sanitized.is_empty() {
        "mcp".to_owned()
    } else {
        sanitized
    };
    let key = |value: &str| value.replace('-', "_").to_ascii_lowercase();
    let mut candidate = base.clone();
    let mut suffix = 2usize;
    while !taken.insert(key(&candidate)) {
        candidate = format!("{base}_{suffix}");
        suffix += 1;
    }
    candidate
}

fn sanitize_tool_segment(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn write_ephemeral_extension() -> DriverResult<PathBuf> {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..8 {
        let mut rand_bytes = [0u8; 8];
        getrandom::fill(&mut rand_bytes).map_err(|_| "spawn_failed")?;
        let mut hex = String::with_capacity(16);
        for b in rand_bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        let path = dir.join(format!("oinas-pi-mcp-{pid}-{hex}.mjs"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                if file.write_all(PI_MCP_EXTENSION_SOURCE.as_bytes()).is_err()
                    || file.flush().is_err()
                {
                    let _ = fs::remove_file(&path);
                    return Err("spawn_failed");
                }
                return Ok(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("spawn_failed"),
        }
    }
    Err("spawn_failed")
}

fn parse_http_url(raw: Option<&Value>) -> DriverResult<String> {
    let Some(url) = raw.and_then(Value::as_str).map(str::trim) else {
        return Err("invalid_mcp_server");
    };
    if url.is_empty()
        || url.len() > MAX_ARG_BYTES
        || has_any_control_chars(url)
        || url.chars().any(char::is_whitespace)
    {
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

fn has_any_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn has_disallowed_prompt_control(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_turn(mcp_servers: Vec<Value>, resume: Option<&str>) -> Turn {
        Turn {
            environment: Default::default(),
            agent: "pi".to_owned(),
            program: PathBuf::from("pi"),
            args: vec!["--mode".to_owned(), "rpc".to_owned()],
            cwd: PathBuf::from("/workspace/demo"),
            resume: resume.map(str::to_owned),
            model: None,
            mode: None,
            effort: None,
            text: "hello".to_owned(),
            images: Vec::new(),
            files: Vec::new(),
            provider: None,
            mcp_servers,
        }
    }

    #[test]
    fn rejects_prompt_bearing_and_sse_servers_with_specific_errors() {
        assert_eq!(
            validate_mcp_servers(&[json!({
                "name": "docs",
                "type": "http",
                "url": "https://docs.example/mcp",
                "prompt": "Use docs before coding."
            })]),
            Err("unsupported_mcp_feature")
        );
        assert_eq!(
            validate_mcp_servers(&[json!({
                "name": "docs",
                "type": "http",
                "url": "https://docs.example/mcp",
                "prompt": ["Use docs before coding."]
            })]),
            Err("unsupported_mcp_feature")
        );
        assert_eq!(
            validate_mcp_servers(&[json!({
                "name": "docs",
                "type": "http",
                "url": "https://docs.example/mcp",
                "prompt": 42
            })]),
            Err("invalid_mcp_server")
        );
        assert_eq!(
            validate_mcp_servers(&[json!({
                "name": "docs",
                "type": "http",
                "url": "https://docs.example/mcp",
                "prompt": ["   "]
            })]),
            Ok(())
        );
        assert_eq!(
            validate_mcp_servers(&[json!({
                "name": "stream",
                "type": "sse",
                "url": "https://stream.example/sse"
            })]),
            Err("unsupported_mcp_transport")
        );
    }

    #[test]
    fn prepares_replaces_resume_wait_and_extension_detection_without_leaking_secrets() {
        let turn = sample_turn(
            vec![
                json!({
                    "name": "kettu",
                    "type": "http",
                    "url": "http://127.0.0.1:9000/mcp",
                    "headers": [{ "name": "Authorization", "value": "Bearer ephemeral-token" }],
                    "directTools": ["set_plan", "browser_navigate"]
                }),
                json!({
                    "name": "docs-api",
                    "type": "http",
                    "url": "https://docs.example/mcp",
                    "replaces": ["legacy-docs"]
                }),
            ],
            Some("pi-session-1"),
        );

        let launch = prepare_mcp_launch_with_mode(&turn, false).expect("pi launch");
        assert_eq!(launch.extra_args[0], "-e");
        assert_eq!(launch.extra_args[2], "--exclude-tools");
        assert_eq!(launch.extra_args[3], "mcp__legacy_docs__*");
        assert_eq!(launch.extra_env[0].0, SERVERS_VARIABLE);
        assert_eq!(
            launch.extra_env[1],
            (MCP_RESUME_WAIT_VARIABLE, "1".to_owned())
        );
        assert!(!format!("{launch:?}").contains("ephemeral-token"));

        let parsed: Value = serde_json::from_str(&launch.extra_env[0].1).unwrap();
        assert_eq!(parsed[0]["config"]["exposure"], "deferred");
        assert_eq!(
            parsed[0]["config"]["toolExposure"],
            json!({ "set_plan": "direct" })
        );
        assert_eq!(parsed[1]["name"], "docs-api");

        assert!(mcp_by_extension(r#"{"extensions":["-builtin:mcp"]}"#));
        assert!(mcp_by_extension(
            r#"{"packages":[{"source":"npm:pi-mcp-adapter@1.0.0"}]}"#
        ));
        assert!(!mcp_by_extension(r#"{"packages":["npm:other-pkg"]}"#));
    }
}
