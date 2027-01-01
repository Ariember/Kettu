//! Codex app-server preflight validation, mode/sandbox mapping, version floor
//! checks, `UserInput` encoding, and strict MCP server config translation.
//!
//! Mirrors `src/agent-host/codex/config.ts`, `commands.ts`, `turn-helpers.ts`,
//! and `resume-mcp.ts` without touching disk or spawning subprocesses.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::super::Turn;

/// Minimum Codex CLI version required for app-server protocol features
/// (`mcp_tool_list_changed`, `thread/resume`, granular approvals).
pub(super) const CODEX_MIN_VERSION: &str = "0.166.0";

/// Expected argv passed to the `codex` binary by the process supervisor.
pub(super) const EXPECTED_ARGS: &[&str] = &["app-server"];

const MAX_PROMPT_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMAGES: usize = 32;
const MAX_FILES: usize = 64;
const MAX_MCP_SERVERS: usize = 32;
const MAX_ID_CHARS: usize = 256;
const MAX_EFFORT_CHARS: usize = 32;
const MAX_AGENT_SUFFIX_CHARS: usize = 64;

/// Codex slash commands that `src/agent-host/codex/commands.ts` intercepts and
/// routes to dedicated app-server RPCs rather than sending as model prompt text.
const CODEX_SLASH_COMMANDS: &[&str] = &[
    "plan",
    "fast",
    "ultrafast",
    "mcp",
    "skills",
    "status",
    "review",
    "review-branch",
    "review-commit",
    "compact",
    "goal",
    "rename",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CodexMode {
    pub(super) approval_policy: &'static str,
    pub(super) approvals_reviewer: &'static str,
    pub(super) sandbox_mode: &'static str,
}

impl CodexMode {
    pub(super) fn is_full_access(self) -> bool {
        self.approval_policy == "never" && self.sandbox_mode == "danger-full-access"
    }

    pub(super) fn sandbox_policy(self) -> Value {
        match self.sandbox_mode {
            "read-only" => json!({
                "type": "readOnly",
                "networkAccess": false,
            }),
            "danger-full-access" => json!({
                "type": "dangerFullAccess",
            }),
            _ => json!({
                "type": "workspaceWrite",
                "writableRoots": [],
                "networkAccess": false,
                "excludeTmpdirEnvVar": false,
                "excludeSlashTmp": false,
            }),
        }
    }
}

pub(super) fn mode_of(id: &str) -> Option<CodexMode> {
    match id {
        "read-only" => Some(CodexMode {
            approval_policy: "on-request",
            approvals_reviewer: "user",
            sandbox_mode: "read-only",
        }),
        "workspace-write" => Some(CodexMode {
            approval_policy: "on-request",
            approvals_reviewer: "user",
            sandbox_mode: "workspace-write",
        }),
        "agent" => Some(CodexMode {
            approval_policy: "on-request",
            approvals_reviewer: "auto_review",
            sandbox_mode: "workspace-write",
        }),
        "danger-full-access-ask" => Some(CodexMode {
            approval_policy: "on-request",
            approvals_reviewer: "user",
            sandbox_mode: "danger-full-access",
        }),
        "agent-full-access" => Some(CodexMode {
            approval_policy: "never",
            approvals_reviewer: "user",
            sandbox_mode: "danger-full-access",
        }),
        _ => None,
    }
}

/// Strict preflight check determining whether the native Codex app-server
/// driver can handle `turn` safely without delegating to the Node.js host.
pub(super) fn supports_turn(turn: &Turn) -> bool {
    if !is_codex_agent_id(&turn.agent) {
        return false;
    }
    if !is_safe_program(&turn.program) {
        return false;
    }
    if turn.args.len() != EXPECTED_ARGS.len()
        || !turn
            .args
            .iter()
            .zip(EXPECTED_ARGS.iter())
            .all(|(a, b)| a.as_str() == *b)
    {
        return false;
    }
    if !is_safe_path(&turn.cwd, true) {
        return false;
    }
    if let Some(resume) = turn.resume.as_deref()
        && !is_safe_token(resume, MAX_ID_CHARS, false)
    {
        return false;
    }
    if let Some(model) = turn.model.as_deref()
        && !is_safe_token(model, MAX_ID_CHARS, true)
    {
        return false;
    }
    if let Some(mode) = turn.mode.as_deref()
        && mode_of(mode).is_none()
    {
        return false;
    }
    if let Some(effort) = turn.effort.as_deref()
        && !is_safe_effort(effort)
    {
        return false;
    }
    if turn.text.len() > MAX_PROMPT_BYTES || turn.text.contains('\0') {
        return false;
    }
    if is_codex_slash_command(&turn.text) {
        return false;
    }
    if turn.images.len() > MAX_IMAGES || turn.files.len() > MAX_FILES {
        return false;
    }
    if !turn.images.iter().all(|p| is_safe_path(p, false)) {
        return false;
    }
    if !turn.files.iter().all(|p| is_safe_path(p, false)) {
        return false;
    }
    if turn.text.trim().is_empty() && turn.images.is_empty() && turn.files.is_empty() {
        return false;
    }
    if build_mcp_servers(&turn.mcp_servers).is_none() {
        return false;
    }
    true
}

pub(super) fn is_codex_agent_id(agent: &str) -> bool {
    if agent == "codex" {
        return true;
    }
    let Some(suffix) = agent.strip_prefix("codex~") else {
        return false;
    };
    !suffix.is_empty()
        && suffix.len() <= MAX_AGENT_SUFFIX_CHARS
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_safe_program(program: &Path) -> bool {
    let Some(raw) = program.to_str() else {
        return false;
    };
    let trimmed = raw.trim();
    !trimmed.is_empty() && !raw.chars().any(char::is_control)
}

fn is_safe_path(path: &Path, require_absolute: bool) -> bool {
    let Some(raw) = path.to_str() else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || raw.chars().any(char::is_control) {
        return false;
    }
    if require_absolute && !is_absolute_any(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with(r"\\.\")
        || lower.starts_with(r"\??\")
        || lower.starts_with(r"\\?\pipe\")
        || lower.starts_with("//./")
    {
        return false;
    }
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return false;
    }
    true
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
    if path.starts_with(r"\\") && path.len() > 2 {
        return true;
    }
    false
}

fn is_safe_token(value: &str, max_chars: usize, allow_spaces: bool) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars {
        return false;
    }
    if trimmed.chars().any(char::is_control) {
        return false;
    }
    if !allow_spaces && trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    true
}

fn is_safe_effort(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed.len() <= MAX_EFFORT_CHARS
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn is_codex_slash_command(text: &str) -> bool {
    let trimmed = text.trim_start();
    let Some(rest) = trimmed.strip_prefix('/') else {
        return false;
    };
    let word = rest.trim_start().split_whitespace().next().unwrap_or("");
    if word.is_empty() {
        return false;
    }
    let lower = word.to_ascii_lowercase();
    CODEX_SLASH_COMMANDS.contains(&lower.as_str())
}

/// Translated per-thread MCP server entries for `config.mcp_servers` and their
/// dynamic server names (used to restrict `allow_always` persistence).
pub(super) struct TranslatedMcp {
    pub(super) entries: Map<String, Value>,
    pub(super) dynamic_names: HashSet<String>,
}

/// Validates and converts `Turn.mcp_servers` into Codex `config.mcp_servers`.
/// Allows the injected built-in `kettu` HTTP MCP server. Returns `None` if any entry is unsupported (e.g.
/// `sse`, `replaces`, `prompt`, `kettu` over stdio, or malformed) so preflight
/// delegates before mutation.
pub(super) fn build_mcp_servers(servers: &[Value]) -> Option<TranslatedMcp> {
    if servers.len() > MAX_MCP_SERVERS {
        return None;
    }
    let mut entries = Map::new();
    let mut dynamic_names = HashSet::new();

    for server in servers {
        let obj = server.as_object()?;
        // Host-managed workflow/replacement/prompt features require the
        // Node.js host (`ensureResumedKettuMcp`, `developerInstructions`, etc.).
        if obj.get("replaces").is_some_and(|v| !v.is_null())
            || obj.get("autoAllow").is_some_and(|v| !v.is_null())
            || obj.get("prompt").is_some_and(|v| !v.is_null())
        {
            return None;
        }

        let raw_name = obj.get("name").and_then(Value::as_str)?.trim();
        if raw_name.is_empty() || raw_name.len() > 128 || raw_name.chars().any(char::is_control) {
            return None;
        }
        let name = normalize_mcp_server_name(raw_name);
        if name.is_empty() || entries.contains_key(&name) {
            return None;
        }

        let kind = obj.get("type").and_then(Value::as_str)?;
        let translated = match kind {
            "stdio" => {
                if raw_name == "kettu" {
                    return None;
                }
                let command = obj.get("command").and_then(Value::as_str)?.trim();
                if command.is_empty() || command.chars().any(char::is_control) {
                    return None;
                }
                let args = match obj.get("args") {
                    None | Some(Value::Null) => Vec::new(),
                    Some(Value::Array(items)) => {
                        let mut out = Vec::with_capacity(items.len());
                        for item in items {
                            let s = item.as_str()?;
                            if s.contains('\0') {
                                return None;
                            }
                            out.push(Value::String(s.to_owned()));
                        }
                        out
                    }
                    _ => return None,
                };
                let mut entry = Map::new();
                entry.insert("command".to_owned(), Value::String(command.to_owned()));
                entry.insert("args".to_owned(), Value::Array(args));
                if let Some(env_val) = obj.get("env")
                    && !env_val.is_null()
                {
                    let env_map = parse_kv_pairs(env_val)?;
                    if !env_map.is_empty() {
                        entry.insert("env".to_owned(), Value::Object(env_map));
                    }
                }
                Value::Object(entry)
            }
            "http" | "streamable_http" | "streamableHttp" => {
                let url = obj.get("url").and_then(Value::as_str)?.trim();
                if !is_web_url(url) {
                    return None;
                }
                let mut entry = Map::new();
                entry.insert("url".to_owned(), Value::String(url.to_owned()));
                let headers = match obj.get("headers").or_else(|| obj.get("http_headers")) {
                    None | Some(Value::Null) => Map::new(),
                    Some(val) => parse_kv_pairs(val)?,
                };
                entry.insert("http_headers".to_owned(), Value::Object(headers));
                Value::Object(entry)
            }
            // Codex has no SSE client; unknown transports also delegate.
            _ => return None,
        };

        dynamic_names.insert(name.clone());
        entries.insert(name, translated);
    }

    Some(TranslatedMcp {
        entries,
        dynamic_names,
    })
}

fn normalize_mcp_server_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push('_');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn parse_kv_pairs(val: &Value) -> Option<Map<String, Value>> {
    let mut map = Map::new();
    match val {
        Value::Array(items) => {
            for item in items {
                let obj = item.as_object()?;
                let k = obj.get("name").and_then(Value::as_str)?;
                let v = obj.get("value").and_then(Value::as_str)?;
                if k.is_empty() || k.contains('\0') || v.contains('\0') {
                    return None;
                }
                map.insert(k.to_owned(), Value::String(v.to_owned()));
            }
        }
        Value::Object(obj) => {
            for (k, v) in obj {
                let s = v.as_str()?;
                if k.is_empty() || k.contains('\0') || s.contains('\0') {
                    return None;
                }
                map.insert(k.clone(), Value::String(s.to_owned()));
            }
        }
        _ => return None,
    }
    Some(map)
}

pub(super) fn is_web_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
}

/// Builds per-thread `config` matching `sessionConfig` in
/// `src/agent-host/codex/resume-mcp.ts`. Always fails closed to `untrusted`
/// for the workspace so repo-local `.codex` files cannot escalate permissions.
pub(super) fn build_thread_config(cwd: &str, mcp: &TranslatedMcp) -> Value {
    let mut projects = Map::new();
    projects.insert(cwd.to_owned(), json!({ "trust_level": "untrusted" }));

    let mut config = Map::new();
    config.insert("projects".to_owned(), Value::Object(projects));
    config.insert(
        "features".to_owned(),
        json!({
            "default_mode_request_user_input": true,
            "mcp_tool_list_changed": true,
        }),
    );
    config.insert("suppress_unstable_features_warning".to_owned(), json!(true));
    config.insert("thread_unload_delay_secs".to_owned(), json!(0));
    if !mcp.entries.is_empty() {
        config.insert("mcp_servers".to_owned(), Value::Object(mcp.entries.clone()));
    }
    Value::Object(config)
}

/// Builds `TurnStartParams.input` (`UserInput[]`) from `Turn`'s text, images,
/// and files using Codex's native `text`, `localImage`, and `mention` items.
pub(super) fn build_user_inputs(turn: &Turn) -> Vec<Value> {
    user_inputs(&turn.text, &turn.images, &turn.files)
}

pub(super) fn user_inputs(text: &str, images: &[PathBuf], files: &[PathBuf]) -> Vec<Value> {
    let mut inputs = Vec::with_capacity(1 + images.len() + files.len());
    if !text.is_empty() {
        inputs.push(json!({
            "type": "text",
            "text": text,
            "text_elements": [],
        }));
    }
    for image in images {
        if let Some(path) = image.to_str() {
            inputs.push(json!({
                "type": "localImage",
                "path": path,
            }));
        }
    }
    for file in files {
        if let Some(path) = file.to_str() {
            let name = file
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(path);
            inputs.push(json!({
                "type": "mention",
                "name": name,
                "path": path,
            }));
        }
    }
    inputs
}

/// Extracts the Codex version from `initialize.userAgent` (`<client>/<version> (...)`).
pub(super) fn parse_user_agent_version(user_agent: &str) -> Option<String> {
    let trimmed = user_agent.trim();
    let (_, after_slash) = trimmed.split_once('/')?;
    let token = after_slash.split_whitespace().next()?;
    let clean = token
        .trim_start_matches('v')
        .trim_start_matches('V')
        .split(['-', '+'])
        .next()?;
    let mut parts = clean.split('.');
    let major = parts.next()?;
    let minor = parts.next()?;
    if major.is_empty()
        || minor.is_empty()
        || !major.bytes().all(|b| b.is_ascii_digit())
        || !minor.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let patch = parts.next().unwrap_or("0");
    if patch.is_empty() || !patch.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("{major}.{minor}.{patch}"))
}

pub(super) fn version_meets_floor(version: &str, floor: &str) -> bool {
    compare_dotted_versions(version, floor) != Ordering::Less
}

fn compare_dotted_versions(a: &str, b: &str) -> Ordering {
    let parse = |s: &str| -> Vec<u64> {
        s.split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let va = parse(a);
    let vb = parse(b);
    let len = va.len().max(vb.len());
    for i in 0..len {
        let lhs = va.get(i).copied().unwrap_or(0);
        let rhs = vb.get(i).copied().unwrap_or(0);
        match lhs.cmp(&rhs) {
            Ordering::Equal => continue,
            ord => return ord,
        }
    }
    Ordering::Equal
}
