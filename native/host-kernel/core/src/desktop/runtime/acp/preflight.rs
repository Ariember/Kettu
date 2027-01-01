//! Strict preflight validation, ACP harness catalog, launch-argument verification,
//! and MCP server normalization for the pure-Rust ACP runtime driver.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::super::{DriverResult, Turn};

/// Minimum verified Google Antigravity (`agy acp`) CLI version (`AGY_CLI.oldest`).
pub(super) const AGY_MIN_VERSION: &str = "1.5.9";

/// Antigravity full-access mode id (`ANTIGRAVITY_FULL_ACCESS` in `src/shared/agents.ts`).
pub(super) const AGY_FULL_ACCESS_MODE: &str = "dangerously-skip-permissions";

/// Antigravity underlying mode kept when full access is active (`HELD_MODE` in `agy-access.ts`).
pub(super) const AGY_HELD_MODE: &str = "default";

/// Flag required in `Turn.args` for Antigravity full access (`antigravity.ts`).
pub(super) const AGY_FULL_ACCESS_FLAG: &str = "--dangerously-skip-permissions";

const MAX_MCP_SERVERS: usize = 64;
const MAX_ARG_LEN: usize = 4_096;
const MAX_ARGS_COUNT: usize = 256;
const MAX_ID_LEN: usize = 256;
const MAX_SLUG_LEN: usize = 40;

#[derive(Clone, Copy, Debug)]
struct AcpHarness {
    id: &'static str,
    expected_args: &'static [&'static str],
    multi_agent: bool,
}

/// Built-in ACP-compatible harnesses derived from `src/agent-host/agents/*.ts` and
/// `src/agent-host/drivers.ts`. Excludes non-ACP protocols (`claude-code`, `codex`,
/// `deepseek`, `pi`, `zcode`, `external`) and retired harnesses (`agoragentic`, `harn`).
const ACP_HARNESSES: &[AcpHarness] = &[
    AcpHarness {
        id: "amp",
        expected_args: &[],
        multi_agent: false,
    },
    AcpHarness {
        id: "antigravity",
        expected_args: &["acp"],
        multi_agent: true,
    },
    AcpHarness {
        id: "auggie",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "autohand",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "bob",
        expected_args: &["acp"],
        multi_agent: false,
    },
    // Cline prefers cline-sdk; ACP fallback is explicitly selected via `--acp`.
    AcpHarness {
        id: "cline",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "codebuddy",
        expected_args: &["--acp"],
        multi_agent: true,
    },
    AcpHarness {
        id: "codewhale",
        expected_args: &["serve", "--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "copilot",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "cortex-code",
        expected_args: &["acp", "serve"],
        multi_agent: false,
    },
    AcpHarness {
        id: "corust-agent",
        expected_args: &[],
        multi_agent: false,
    },
    AcpHarness {
        id: "crow-cli",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "cursor",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "deepagents",
        expected_args: &[],
        multi_agent: false,
    },
    AcpHarness {
        id: "deveco",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "devin",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "dimcode",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "dirac",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "doubao",
        expected_args: &["acp", "serve"],
        multi_agent: false,
    },
    AcpHarness {
        id: "droid",
        expected_args: &["exec", "--output-format", "acp-daemon"],
        multi_agent: false,
    },
    AcpHarness {
        id: "fake-agent",
        expected_args: &[],
        multi_agent: false,
    },
    AcpHarness {
        id: "fast-agent",
        expected_args: &["-x"],
        multi_agent: false,
    },
    AcpHarness {
        id: "gemini",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "gitlab-duo",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "glm",
        expected_args: &[],
        multi_agent: false,
    },
    AcpHarness {
        id: "goose",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "grok",
        expected_args: &["agent", "stdio"],
        multi_agent: false,
    },
    AcpHarness {
        id: "hermes",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "junie",
        expected_args: &["--acp=true"],
        multi_agent: false,
    },
    AcpHarness {
        id: "kilo",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "kimchi",
        expected_args: &["--mode", "acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "kimi",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "kiro",
        expected_args: &["acp"],
        multi_agent: true,
    },
    AcpHarness {
        id: "minimax",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "minion",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "mistral-vibe",
        expected_args: &[],
        multi_agent: false,
    },
    AcpHarness {
        id: "muse",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "nova",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "omp",
        expected_args: &["acp"],
        multi_agent: false,
    },
    // OpenCode prefers opencode-server; ACP fallback is explicitly selected via `acp`.
    AcpHarness {
        id: "opencode",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "poolside",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "qoder",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "qoder-cn",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "qwen",
        expected_args: &["--acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "sigit",
        expected_args: &[],
        multi_agent: false,
    },
    AcpHarness {
        id: "stakpak",
        expected_args: &["acp"],
        multi_agent: false,
    },
    AcpHarness {
        id: "trae",
        expected_args: &["acp", "serve"],
        multi_agent: true,
    },
    AcpHarness {
        id: "vtcode",
        expected_args: &["acp"],
        multi_agent: false,
    },
];

pub(super) fn harness_of(agent_id: &str) -> &str {
    match agent_id.split_once('~') {
        Some((harness, _)) => harness,
        None => agent_id,
    }
}

fn find_acp_harness(agent_id: &str) -> Option<&'static AcpHarness> {
    if agent_id.is_empty() || agent_id.len() > MAX_ID_LEN {
        return None;
    }
    match agent_id.split_once('~') {
        Some((prefix, slug)) => {
            if !is_valid_added_slug(slug) {
                return None;
            }
            ACP_HARNESSES
                .iter()
                .find(|entry| entry.id == prefix && entry.multi_agent)
        }
        None => ACP_HARNESSES.iter().find(|entry| entry.id == agent_id),
    }
}

fn is_valid_added_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SLUG_LEN {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(super) fn is_full_access_mode(mode: &str, agent_id: &str) -> bool {
    if harness_of(agent_id) == "kimi" {
        if mode == "auto" {
            return true;
        }
        if mode == "yolo" {
            return false;
        }
    }
    matches!(
        mode,
        "bypassPermissions"
            | "fullAccess"
            | "agent-full-access"
            | "danger-full-access"
            | "dangerously-skip-permissions"
            | "yolo"
            | "full-access"
    )
}

pub(super) fn has_control_chars(value: &str) -> bool {
    value
        .chars()
        .any(|c| c == '\0' || (c.is_control() && c != '\n' && c != '\r' && c != '\t'))
}

pub(super) fn has_any_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn has_valid_path(path: &Path) -> bool {
    let Some(text) = path.to_str() else {
        return false;
    };
    !text.trim().is_empty() && !has_any_control_chars(text)
}

fn contains_arg_sequence(args: &[String], expected: &[&str]) -> bool {
    if expected.is_empty() {
        return true;
    }
    let mut cursor = 0usize;
    for arg in args {
        if arg == expected[cursor] {
            cursor += 1;
            if cursor == expected.len() {
                return true;
            }
        }
    }
    false
}

/// Detects permission-bypass CLI flags in `args` that must never be active unless the
/// requested permission mode explicitly asks for full access.
fn find_bypass_flag(args: &[String]) -> Option<&str> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let lower = arg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "--dangerously-skip-permissions"
                | "--dangerously-bypass-approvals-and-sandbox"
                | "--yolo"
                | "--auto-approve"
                | "--trust-all-tools"
        ) {
            return Some(arg.as_str());
        }
        if lower.starts_with("--approval-mode=") {
            let value = &lower["--approval-mode=".len()..];
            if matches!(value, "yolo" | "auto_edit_all" | "full-access" | "bypass") {
                return Some(arg.as_str());
            }
        }
        if lower == "--approval-mode"
            && let Some(next) = iter.next()
        {
            let next_lower = next.to_ascii_lowercase();
            if matches!(
                next_lower.as_str(),
                "yolo" | "auto_edit_all" | "full-access" | "bypass"
            ) {
                return Some(next.as_str());
            }
        }
    }
    None
}

pub(super) fn has_agy_full_access_flag(args: &[String]) -> bool {
    args.iter().any(|arg| arg == AGY_FULL_ACCESS_FLAG)
}

/// Strict preflight determining whether this pure-Rust ACP protocol driver may handle `turn`.
/// Returns `false` for non-ACP harnesses, missing ACP launch args, permission-widening
/// mismatches, or Antigravity full-access requests without the required process flag.
pub(super) fn supports(turn: &Turn) -> bool {
    let Some(harness) = find_acp_harness(&turn.agent) else {
        return false;
    };
    if !has_valid_path(&turn.program) || !has_valid_path(&turn.cwd) {
        return false;
    }
    if turn.args.len() > MAX_ARGS_COUNT {
        return false;
    }
    for arg in &turn.args {
        if arg.len() > MAX_ARG_LEN || has_any_control_chars(arg) {
            return false;
        }
    }
    if !contains_arg_sequence(&turn.args, harness.expected_args) {
        return false;
    }

    let requested_mode = turn.mode.as_deref().map(str::trim);
    if let Some(mode) = requested_mode
        && (mode.is_empty() || mode.len() > MAX_ID_LEN || has_any_control_chars(mode))
    {
        return false;
    }

    // Never allow a process launched with permission-bypass flags unless the turn explicitly
    // requested full access.
    if let Some(flag) = find_bypass_flag(&turn.args) {
        let Some(mode) = requested_mode else {
            return false;
        };
        if !is_full_access_mode(mode, &turn.agent) {
            return false;
        }
        if harness.id == "antigravity"
            && (flag != AGY_FULL_ACCESS_FLAG || mode != AGY_FULL_ACCESS_MODE)
        {
            return false;
        }
    }

    // Antigravity full access requires `--dangerously-skip-permissions` at process spawn;
    // never pretend full access is active without it.
    if harness.id == "antigravity"
        && let Some(mode) = requested_mode
        && is_full_access_mode(mode, &turn.agent)
        && !has_agy_full_access_flag(&turn.args)
    {
        return false;
    }

    true
}

/// Validates requested turn inputs strictly before any RPC is transmitted.
pub(super) fn validate_turn_preflight(turn: &Turn) -> DriverResult<()> {
    let Some(harness) = find_acp_harness(&turn.agent) else {
        return Err("unsupported_agent");
    };
    if !has_valid_path(&turn.program) || !has_valid_path(&turn.cwd) {
        return Err("invalid_turn");
    }
    if turn.args.len() > MAX_ARGS_COUNT
        || turn
            .args
            .iter()
            .any(|arg| arg.len() > MAX_ARG_LEN || has_any_control_chars(arg))
    {
        return Err("invalid_turn");
    }
    if !contains_arg_sequence(&turn.args, harness.expected_args) {
        return Err("unsupported_agent_args");
    }

    if let Some(mode) = turn.mode.as_deref() {
        let trimmed = mode.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN || has_any_control_chars(trimmed) {
            return Err("invalid_mode");
        }
    }

    if let Some(flag) = find_bypass_flag(&turn.args) {
        let Some(mode) = turn.mode.as_deref().map(str::trim) else {
            return Err("permission_widening_rejected");
        };
        if !is_full_access_mode(mode, &turn.agent) {
            return Err("permission_widening_rejected");
        }
        if harness_of(&turn.agent) == "antigravity"
            && (flag != AGY_FULL_ACCESS_FLAG || mode != AGY_FULL_ACCESS_MODE)
        {
            return Err("permission_widening_rejected");
        }
    }

    if harness_of(&turn.agent) == "antigravity"
        && let Some(mode) = turn.mode.as_deref().map(str::trim)
        && is_full_access_mode(mode, &turn.agent)
        && !has_agy_full_access_flag(&turn.args)
    {
        return Err("permission_mode_flag_required");
    }

    if let Some(resume) = turn.resume.as_deref() {
        let trimmed = resume.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN || has_any_control_chars(trimmed) {
            return Err("invalid_session_id");
        }
    }

    if let Some(model) = turn.model.as_deref() {
        let trimmed = model.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN || has_any_control_chars(trimmed) {
            return Err("invalid_model");
        }
        if harness_of(&turn.agent) == "antigravity" && !is_valid_agy_model_id(trimmed) {
            return Err("invalid_model");
        }
    }

    if let Some(effort) = turn.effort.as_deref() {
        let trimmed = effort.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_ID_LEN || has_any_control_chars(trimmed) {
            return Err("invalid_effort");
        }
    }

    if turn.text.trim().is_empty() && turn.images.is_empty() && turn.files.is_empty() {
        return Err("empty_prompt");
    }

    if turn.mcp_servers.len() > MAX_MCP_SERVERS {
        return Err("invalid_mcp_server");
    }

    Ok(())
}

/// Validates an Antigravity `plan model` id matching `isValidAgyModelId` in `agy-model.ts`.
pub(super) fn is_valid_agy_model_id(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || has_any_control_chars(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "none" | "null" | "undefined" | "unspecified" | "model_unspecified"
    ) {
        return false;
    }
    if lower.starts_with("model_placeholder_") || lower.starts_with("model_unspecified") {
        return false;
    }
    true
}

/// Compares dotted numeric version strings (`major.minor.patch`, ignoring pre-release suffixes
/// after `-` or `+`) matching `compareVersions` in `src/agent-host/versions.ts`.
pub(super) fn version_at_least(actual: &str, minimum: &str) -> bool {
    let Some(a) = parse_version_tuple(actual) else {
        return false;
    };
    let Some(b) = parse_version_tuple(minimum) else {
        return false;
    };
    a >= b
}

fn parse_version_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

#[derive(Clone, Copy, Debug)]
pub(super) struct McpSupport {
    pub(super) stdio: bool,
    pub(super) http: bool,
    pub(super) sse: bool,
}

/// Normalizes caller-provided MCP server declarations into ACP v1 or v2 wire format without
/// inventing servers or leaking credentials into errors. Fails closed before session open if
/// an explicit server definition is malformed or uses a transport the peer does not support.
pub(super) fn normalize_mcp_servers(
    servers: &[Value],
    protocol_version: u8,
    support: McpSupport,
) -> DriverResult<Vec<Value>> {
    if servers.len() > MAX_MCP_SERVERS {
        return Err("invalid_mcp_server");
    }
    let mut out = Vec::with_capacity(servers.len());
    let mut seen_names = HashSet::with_capacity(servers.len());

    for raw in servers {
        let Some(obj) = raw.as_object() else {
            return Err("invalid_mcp_server");
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_ID_LEN && !has_any_control_chars(s))
        else {
            return Err("invalid_mcp_server");
        };
        if !seen_names.insert(name.to_string()) {
            return Err("invalid_mcp_server");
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
            "stdio" => {
                if !support.stdio {
                    return Err("unsupported_mcp_transport");
                }
                let Some(command) = obj
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty() && !has_any_control_chars(s))
                else {
                    return Err("invalid_mcp_server");
                };
                if protocol_version == 2 && !is_absolute_command_path(command) {
                    return Err("invalid_mcp_server");
                }
                let args = parse_string_array(obj.get("args"))?;
                let env = parse_kv_pairs(obj.get("env"))?;

                let mut entry = Map::new();
                if protocol_version == 2 {
                    entry.insert("type".to_string(), Value::String("stdio".to_string()));
                }
                entry.insert("name".to_string(), Value::String(name.to_string()));
                entry.insert("command".to_string(), Value::String(command.to_string()));
                if protocol_version == 1 || !args.is_empty() {
                    entry.insert(
                        "args".to_string(),
                        Value::Array(args.into_iter().map(Value::String).collect()),
                    );
                }
                if protocol_version == 1 || !env.is_empty() {
                    entry.insert("env".to_string(), Value::Array(env));
                }
                out.push(Value::Object(entry));
            }
            "http" => {
                if !support.http {
                    return Err("unsupported_mcp_transport");
                }
                let url = parse_http_url(obj.get("url"))?;
                let headers = parse_kv_pairs(obj.get("headers"))?;
                let mut entry = Map::new();
                entry.insert("type".to_string(), Value::String("http".to_string()));
                entry.insert("name".to_string(), Value::String(name.to_string()));
                entry.insert("url".to_string(), Value::String(url));
                if protocol_version == 1 || !headers.is_empty() {
                    entry.insert("headers".to_string(), Value::Array(headers));
                }
                out.push(Value::Object(entry));
            }
            "sse" => {
                if protocol_version == 2 || !support.sse {
                    return Err("unsupported_mcp_transport");
                }
                let url = parse_http_url(obj.get("url"))?;
                let headers = parse_kv_pairs(obj.get("headers"))?;
                out.push(json!({
                    "type": "sse",
                    "name": name,
                    "url": url,
                    "headers": headers,
                }));
            }
            _ => return Err("invalid_mcp_server"),
        }
    }

    Ok(out)
}

fn is_absolute_command_path(command: &str) -> bool {
    let bytes = command.as_bytes();
    if bytes.starts_with(b"/") || bytes.starts_with(b"\\\\") {
        return true;
    }
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn parse_http_url(raw: Option<&Value>) -> DriverResult<String> {
    let Some(url) = raw.and_then(Value::as_str).map(str::trim) else {
        return Err("invalid_mcp_server");
    };
    if url.is_empty() || url.len() > MAX_ARG_LEN || has_any_control_chars(url) {
        return Err("invalid_mcp_server");
    }
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("invalid_mcp_server");
    }
    Ok(url.to_string())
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
        if text.len() > MAX_ARG_LEN || has_any_control_chars(text) {
            return Err("invalid_mcp_server");
        }
        out.push(text.to_string());
    }
    Ok(out)
}

fn parse_kv_pairs(raw: Option<&Value>) -> DriverResult<Vec<Value>> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    match val {
        Value::Array(items) => {
            if items.len() > MAX_ARGS_COUNT {
                return Err("invalid_mcp_server");
            }
            let mut out = Vec::with_capacity(items.len());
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
                out.push(json!({ "name": k, "value": v }));
            }
            Ok(out)
        }
        Value::Object(map) => {
            if map.len() > MAX_ARGS_COUNT {
                return Err("invalid_mcp_server");
            }
            let mut out = Vec::with_capacity(map.len());
            for (k, v) in map {
                if k.is_empty() || has_any_control_chars(k) {
                    return Err("invalid_mcp_server");
                }
                let Some(val_str) = v.as_str().filter(|s| !has_any_control_chars(s)) else {
                    return Err("invalid_mcp_server");
                };
                out.push(json!({ "name": k, "value": val_str }));
            }
            Ok(out)
        }
        _ => Err("invalid_mcp_server"),
    }
}
