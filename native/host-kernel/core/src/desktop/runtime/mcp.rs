//! Explicit external MCP launch plan resolution for native Rust `runtime::Turn`.
//!
//! Reads existing profile settings (`manualMcp`, plain or sealed `marketServers`,
//! `serverOrder`, and `marketplace.mcp`) as well as user-approved project-local
//! MCP configs (`state/project-mcp.json`) for stdio, SSE and
//! streamable-HTTP MCP servers matching `src/agent-host/marketplace/servers.ts`
//! and `src/agent-host/project-settings.ts`. Represents EXTERNAL configured
//! entries only (Oinas builtin service/grants are handled separately by the
//! caller). Fails closed with specific error codes before any side effects for
//! unreadable stores, inline credentials,
//! tool-change holds, terminal takeovers, unapproved project MCP configs, or
//! malformed configurations.

mod project;
pub mod router;
#[cfg(test)]
mod tests;
mod upstream;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{find_harness, harness_of, is_agent_id, is_retired_harness};

use project::{
    ApprovedProjectServer, INVALID_MCP_CONFIG, INVALID_REQUEST, MAX_SETTINGS_BYTES,
    MCP_CREDENTIALS_REQUIRED, McpProjects, OPERATION_RESTRICTED, ProjectServerSpec,
    UNSUPPORTED_AGENT, UNSUPPORTED_MCP_FEATURE, has_active_terminal_takeover,
    is_symlink_or_reparse, load_held_tool_servers, market_keys_exists, parse_mcp_projects,
    read_checked_json, resolve_project_mcp, served_in_project, validate_profile_dir,
    validate_project_path,
};

const MAX_MARKET_SERVERS: usize = 200;
const MAX_SERVER_ID_CHARS: usize = 200;
const MAX_PROJECT_SERVER_NAME_CHARS: usize = 128;
const MAX_SPEC_ARGS: usize = 200;
const MAX_OPENCODE_STDIO_ARGS: usize = 128;
const MAX_SPEC_VALUES: usize = 64;
const MAX_SPEC_TEXT_CHARS: usize = 4_096;
const MAX_URL_CHARS: usize = 2_048;
const MAX_VALUE_NAME_CHARS: usize = 128;
const MAX_TOOLS_OFF: usize = 2_000;
const MAX_CODEX_MCP_SERVERS: usize = 32;
const MAX_NATIVE_MCP_SERVERS: usize = 64;

const FORBIDDEN_HTTP_HEADERS: &[&str] = &[
    "host",
    "connection",
    "content-length",
    "transfer-encoding",
    "upgrade",
    "te",
    "trailer",
    "keep-alive",
    "expect",
    "proxy-authorization",
    "proxy-connection",
];

const AUTH_HTTP_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "x-api-key",
    "api-key",
    "apikey",
    "x-auth-token",
    "x-access-token",
    "x-secret",
    "x-token",
    "private-token",
];

const SHELL_INTERPRETERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
];

const WINDOWS_SCRIPT_EXTENSIONS: &[&str] = &[".cmd", ".bat", ".ps1", ".vbs", ".js", ".mjs", ".cjs"];

const DANGEROUS_ENV_EXACT: &[&str] = &[
    "PATH",
    "PATHEXT",
    "COMSPEC",
    "SYSTEMROOT",
    "WINDIR",
    "IFS",
    "ENV",
    "BASH_ENV",
    "CDPATH",
    "GLOBIGNORE",
    "SHELL",
    "SHELLOPTS",
    "BASHOPTS",
    "ZDOTDIR",
    "FPATH",
    "GCONV_PATH",
    "GETCONF_DIR",
    "HOSTALIASES",
    "LOCALDOMAIN",
    "NLSPATH",
    "RESOLV_HOST_CONF",
    "RES_OPTIONS",
    "TMPDIR",
    "TEMP",
    "TMP",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PSMODULEPATH",
    "PROMPT",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "NODE_OPTIONS",
    "NODE_PATH",
    "NODE_EXTRA_CA_CERTS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "NODE_REPL_EXTERNAL_MODULE",
    "NODE_V8_COVERAGE",
    "NODE_REDIRECT_WARNINGS",
    "NODE_PRESERVE_SYMLINKS",
    "NODE_ICU_DATA",
    "ELECTRON_RUN_AS_NODE",
    "V8_FLAGS",
    "DENO_DIR",
    "BUN_INSTALL",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "RUBYOPT",
    "RUBYLIB",
    "PERL5OPT",
    "PERL5LIB",
    "PERLLIB",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "CLASSPATH",
    "DOTNET_STARTUP_HOOKS",
    "CORECLR_PROFILER",
    "CORECLR_PROFILER_PATH",
    "COR_PROFILER",
    "COR_PROFILER_PATH",
    "GOPATH",
    "GOBIN",
    "GOFLAGS",
    "GOROOT",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTC_WRAPPER",
    "RUSTFLAGS",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "BROWSER",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_EXEC_PATH",
    "GIT_CONFIG",
    "GIT_EXTERNAL_DIFF",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "ASKPASS",
    "GIT_TEMPLATE_DIR",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "FTP_PROXY",
];

const DANGEROUS_ENV_PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "NPM_CONFIG_",
    "NPX_",
    "YARN_",
    "PNPM_",
    "COREPACK_",
    "PYTHON",
    "PIP_",
    "UV_",
    "POETRY_",
    "PIPENV_",
    "GIT_CONFIG_",
    "KETTU_",
];

const SENSITIVE_NAME_SEGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "pwd",
    "apikey",
    "credential",
    "credentials",
    "auth",
    "bearer",
    "jwt",
    "sig",
    "signature",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerSource {
    Manual,
    Registry,
    Kettu,
}

#[derive(Clone, Debug)]
enum ServedAgents {
    All,
    List(Vec<String>),
}

#[derive(Clone, Debug)]
enum McpValueEntry {
    Literal {
        name: String,
        value: String,
    },
    Input {
        name: String,
        required: bool,
        prefix: String,
    },
}

#[derive(Clone, Debug)]
enum McpSpec {
    Http {
        transport: String,
        url: String,
        headers: Vec<McpValueEntry>,
        has_oauth: bool,
    },
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<McpValueEntry>,
        runtime: Option<String>,
    },
}

#[derive(Clone, Debug)]
struct ConfiguredServer {
    id: String,
    name: String,
    source: ServerSource,
    spec: McpSpec,
    agents: ServedAgents,
    on: bool,
    run_mode: Option<String>,
    idle_minutes: Option<u64>,
    start_seconds: Option<u64>,
    tools_off: Vec<String>,
    projects: Option<McpProjects>,
}

/// Resolves the explicit external MCP server launch plan for a native Rust `runtime::Turn`.
///
/// Plans may describe host-managed routes. Only a resolved agent endpoint can
/// leave the broker. OAuth credentials stay in the upstream transport.
pub fn servers(
    profile: &Path,
    raw: &Value,
    agent: &str,
    project: &Path,
) -> Result<Vec<Value>, &'static str> {
    servers_for_platform(profile, raw, agent, project, cfg!(windows))
}

fn servers_for_platform(
    profile: &Path,
    raw: &Value,
    agent: &str,
    project: &Path,
    is_windows: bool,
) -> Result<Vec<Value>, &'static str> {
    select_servers(profile, raw, agent, project, is_windows, None)
}

/// Background turns may use only dependencies named by the workflow. Check the
/// grant and the project scope before resolving command lines or credentials.
pub fn required_servers(
    profile: &Path,
    raw: &Value,
    agent: &str,
    project: &Path,
    required: &[String],
) -> Result<Vec<Value>, &'static str> {
    select_servers(profile, raw, agent, project, cfg!(windows), Some(required))
}

fn select_servers(
    profile: &Path,
    raw: &Value,
    agent: &str,
    project: &Path,
    is_windows: bool,
    required: Option<&[String]>,
) -> Result<Vec<Value>, &'static str> {
    let harness = validate_agent(agent)?;
    let project_path = validate_project_path(project, is_windows)?;
    let (profile_exists, root) = load_effective_settings(profile, raw)?;

    check_agent_enabled(&root, agent, harness)?;

    let (has_market_keys, held_servers) = if profile_exists {
        if has_active_terminal_takeover(profile, agent, harness)? {
            return Err(UNSUPPORTED_MCP_FEATURE);
        }
        (
            market_keys_exists(profile)?,
            load_held_tool_servers(profile)?,
        )
    } else {
        (false, HashSet::new())
    };

    // Always enforce project-local MCP folder consent before launching a turn,
    // even for background jobs, so unapproved or skipped harness-loaded configs
    // fail closed.
    let approved_project = resolve_project_mcp(
        profile,
        profile_exists,
        project,
        &project_path,
        harness,
        is_windows,
    )?;

    let configured = extract_configured_servers(&root, is_windows)?;
    let mut active = Vec::new();
    for server in configured {
        if !server.on {
            continue;
        }
        if !matches_agent(&server.agents, agent) {
            continue;
        }
        if !served_in_project(server.projects.as_ref(), &project_path, is_windows) {
            continue;
        }
        active.push(server);
    }

    let project_start = active.len();
    if let Some(required) = required {
        let mut ids = HashSet::new();
        for key in required {
            let mut matching = active.iter().filter(|s| &s.id == key || &s.name == key);
            let server = matching.next().ok_or("mcp_unavailable")?;
            if matching.next().is_some() {
                return Err("conflict");
            }
            ids.insert(server.id.clone());
        }
        active.retain(|s| ids.contains(&s.id));
    } else if !approved_project.is_empty() {
        append_approved_project_servers(&mut active, approved_project, harness)?;
    }

    if active.is_empty() {
        return Ok(Vec::new());
    }

    if !harness_supports_native_mcp(harness) {
        return Err(UNSUPPORTED_AGENT);
    }

    let max_servers = if harness == "codex" {
        MAX_CODEX_MCP_SERVERS
    } else {
        MAX_NATIVE_MCP_SERVERS
    };
    if active.len() > max_servers {
        return Err(INVALID_MCP_CONFIG);
    }

    let mut out = Vec::with_capacity(active.len());
    for (index, server) in active.iter().enumerate() {
        let entry = build_turn_entry(
            profile,
            server,
            harness,
            has_market_keys,
            &held_servers,
            is_windows,
        )?;
        if let McpSpec::Http {
            url,
            has_oauth: true,
            ..
        } = &server.spec
        {
            match crate::desktop::market::oauth::require_grant(profile, &server.id, url) {
                // The disconnected server stays visible as "needs-sign-in".
                // Explicit workflow dependencies must never be omitted.
                Err(MCP_CREDENTIALS_REQUIRED) if required.is_none() => continue,
                other => other?,
            }
        }
        out.push(router::plan(entry, server, index >= project_start));
    }
    Ok(out)
}

fn append_approved_project_servers(
    active: &mut Vec<ConfiguredServer>,
    approved: Vec<ApprovedProjectServer>,
    harness: &str,
) -> Result<(), &'static str> {
    let mut taken_names: HashSet<String> =
        HashSet::with_capacity(active.len() + approved.len() + 1);
    taken_names.insert(name_collision_key("kettu", harness));
    for server in active.iter() {
        taken_names.insert(name_collision_key(&server.name, harness));
    }

    for item in approved {
        let raw_name = item.name.trim();
        if raw_name.is_empty()
            || raw_name.len() > MAX_PROJECT_SERVER_NAME_CHARS
            || raw_name.chars().any(char::is_control)
            || raw_name.eq_ignore_ascii_case("kettu")
        {
            return Err(INVALID_MCP_CONFIG);
        }

        let spec = convert_project_server_spec(item.spec)?;
        if active
            .iter()
            .any(|existing| same_endpoint(&existing.spec, &spec))
        {
            continue;
        }

        let mut candidate = raw_name.to_owned();
        let mut suffix = 2usize;
        while !taken_names.insert(name_collision_key(&candidate, harness)) {
            candidate = format!("{raw_name}-{suffix}");
            suffix += 1;
        }
        if candidate.len() > MAX_PROJECT_SERVER_NAME_CHARS {
            return Err(INVALID_MCP_CONFIG);
        }

        active.push(ConfiguredServer {
            id: format!("project:{candidate}"),
            name: candidate,
            source: ServerSource::Manual,
            spec,
            agents: ServedAgents::All,
            on: true,
            run_mode: None,
            idle_minutes: None,
            start_seconds: None,
            tools_off: Vec::new(),
            projects: None,
        });
    }

    Ok(())
}

fn name_collision_key(name: &str, harness: &str) -> String {
    if harness == "pi" {
        name.replace('-', "_").to_ascii_lowercase()
    } else if harness == "codex" {
        let mut out = String::with_capacity(name.len());
        let mut prev_ws = false;
        for ch in name.trim().chars() {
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
    } else {
        name.trim().to_owned()
    }
}

fn same_endpoint(a: &McpSpec, b: &McpSpec) -> bool {
    match (a, b) {
        (
            McpSpec::Http {
                transport: ta,
                url: ua,
                ..
            },
            McpSpec::Http {
                transport: tb,
                url: ub,
                ..
            },
        ) => ta == tb && ua == ub,
        (
            McpSpec::Stdio {
                command: ca,
                args: aa,
                ..
            },
            McpSpec::Stdio {
                command: cb,
                args: ab,
                ..
            },
        ) => ca == cb && aa == ab,
        _ => false,
    }
}

fn convert_project_server_spec(spec: ProjectServerSpec) -> Result<McpSpec, &'static str> {
    match spec {
        ProjectServerSpec::Http {
            transport,
            url,
            headers,
        } => {
            if !matches!(transport.as_str(), "streamable-http" | "sse") {
                return Err(INVALID_MCP_CONFIG);
            }
            if url.is_empty() || url.len() > MAX_URL_CHARS || url.chars().any(char::is_control) {
                return Err(INVALID_MCP_CONFIG);
            }
            if headers.len() > MAX_SPEC_VALUES {
                return Err(INVALID_MCP_CONFIG);
            }
            let mut entries = Vec::with_capacity(headers.len());
            let mut seen = HashSet::with_capacity(headers.len());
            for (name, value) in headers {
                if !is_valid_header_name(&name) || !seen.insert(name.to_ascii_lowercase()) {
                    return Err(INVALID_MCP_CONFIG);
                }
                if value.len() > MAX_SPEC_TEXT_CHARS
                    || value.contains('\0')
                    || value.contains(['\r', '\n'])
                {
                    return Err(INVALID_MCP_CONFIG);
                }
                entries.push(McpValueEntry::Literal { name, value });
            }
            Ok(McpSpec::Http {
                transport,
                url,
                headers: entries,
                has_oauth: false,
            })
        }
        ProjectServerSpec::Stdio { command, args, env } => {
            if command.trim().is_empty()
                || command.len() > MAX_SPEC_TEXT_CHARS
                || command.chars().any(char::is_control)
            {
                return Err(INVALID_MCP_CONFIG);
            }
            if args.len() > MAX_SPEC_ARGS {
                return Err(INVALID_MCP_CONFIG);
            }
            for arg in &args {
                if arg.len() > MAX_SPEC_TEXT_CHARS || arg.contains('\0') {
                    return Err(INVALID_MCP_CONFIG);
                }
            }
            if env.len() > MAX_SPEC_VALUES {
                return Err(INVALID_MCP_CONFIG);
            }
            let mut entries = Vec::with_capacity(env.len());
            let mut seen = HashSet::with_capacity(env.len());
            for (name, value) in env {
                if !is_valid_env_name(&name) || !seen.insert(name.to_ascii_uppercase()) {
                    return Err(INVALID_MCP_CONFIG);
                }
                if value.len() > MAX_SPEC_TEXT_CHARS || value.contains('\0') {
                    return Err(INVALID_MCP_CONFIG);
                }
                entries.push(McpValueEntry::Literal { name, value });
            }
            Ok(McpSpec::Stdio {
                command,
                args,
                env: entries,
                runtime: None,
            })
        }
    }
}

fn validate_agent(agent: &str) -> Result<&'static str, &'static str> {
    if !is_agent_id(agent) {
        return Err(INVALID_REQUEST);
    }
    let harness = harness_of(agent);
    if harness == "external" {
        return Err(UNSUPPORTED_AGENT);
    }
    if harness == "fake-agent" || is_retired_harness(agent) {
        return Err("agent_unavailable");
    }
    let spec = find_harness(harness).ok_or("agent_unavailable")?;
    Ok(spec.id)
}

fn harness_supports_native_mcp(harness: &str) -> bool {
    // These harnesses have no native Rust driver.
    !matches!(harness, "deepseek" | "zcode" | "external" | "fake-agent")
}

fn load_effective_settings(
    profile: &Path,
    caller_raw: &Value,
) -> Result<(bool, Map<String, Value>), &'static str> {
    let profile_exists = validate_profile_dir(profile)?;
    let effective = if profile_exists {
        let disk_path = profile.join("settings.json");
        match read_checked_json(&disk_path, MAX_SETTINGS_BYTES)? {
            Some(disk) => disk,
            None => caller_raw.clone(),
        }
    } else {
        caller_raw.clone()
    };

    let obj = effective.as_object().ok_or(INVALID_MCP_CONFIG)?;
    if obj.get("unread").and_then(Value::as_bool) == Some(true) {
        return Err(INVALID_MCP_CONFIG);
    }
    if !obj.is_empty() && obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(INVALID_MCP_CONFIG);
    }
    Ok((profile_exists, obj.clone()))
}

fn check_agent_enabled(
    root: &Map<String, Value>,
    agent: &str,
    harness: &str,
) -> Result<(), &'static str> {
    if let Some(raw_disabled) = root.get("disabledAgents").filter(|v| !v.is_null()) {
        let arr = raw_disabled.as_array().ok_or(INVALID_MCP_CONFIG)?;
        for entry in arr {
            let id = entry.as_str().ok_or(INVALID_MCP_CONFIG)?;
            if id == agent {
                return Err("agent_unavailable");
            }
        }
    }
    for key in ["agents", "agentOverrides"] {
        if let Some(entry) = root
            .get(key)
            .and_then(Value::as_object)
            .and_then(|map| map.get(harness))
            .and_then(Value::as_object)
        {
            if entry.get("uninstalled").and_then(Value::as_bool) == Some(true) {
                return Err("agent_unavailable");
            }
        }
    }
    Ok(())
}

fn unseal_market_servers(sealed: &str) -> Result<Vec<Value>, &'static str> {
    use crate::desktop::account::{CredentialCipher, SecretBytes, SystemCredentialCipher};
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    // The Windows live host seals the whole list, including disabled servers.
    #[derive(serde::Deserialize)]
    struct SavedServers {
        version: u32,
        servers: Vec<Value>,
    }

    if sealed.is_empty() || sealed.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(MCP_CREDENTIALS_REQUIRED);
    }
    let bytes = STANDARD
        .decode(sealed)
        .map_err(|_| MCP_CREDENTIALS_REQUIRED)?;
    let plain = SecretBytes::new(
        SystemCredentialCipher
            .decrypt(&bytes)
            .map_err(|_| MCP_CREDENTIALS_REQUIRED)?,
    );
    let saved: SavedServers =
        serde_json::from_slice(plain.as_bytes()).map_err(|_| INVALID_MCP_CONFIG)?;
    if saved.version != 1 {
        return Err(INVALID_MCP_CONFIG);
    }
    Ok(saved.servers)
}

fn extract_configured_servers(
    root: &Map<String, Value>,
    is_windows: bool,
) -> Result<Vec<ConfiguredServer>, &'static str> {
    let mut gpui_servers = Vec::new();
    let has_plugin_marketplace = root.contains_key("pluginMarketplace");

    if let Some(raw_manual) = root.get("manualMcp").filter(|v| !v.is_null()) {
        let arr = raw_manual.as_array().ok_or(INVALID_MCP_CONFIG)?;
        if arr.len() > MAX_MARKET_SERVERS {
            return Err(INVALID_MCP_CONFIG);
        }
        for item in arr {
            let server = parse_market_server(item, false, is_windows)?.ok_or(INVALID_MCP_CONFIG)?;
            if server.source != ServerSource::Manual {
                return Err(INVALID_MCP_CONFIG);
            }
            gpui_servers.push(server);
        }
    }

    if let Some(raw_market) = root.get("marketServers").filter(|v| !v.is_null()) {
        let saved;
        let arr = match raw_market {
            Value::Array(items) => items,
            Value::Object(obj) if obj.len() == 1 => {
                let sealed = obj
                    .get("sealed")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_MCP_CONFIG)?;
                saved = unseal_market_servers(sealed)?;
                &saved
            }
            _ => return Err(INVALID_MCP_CONFIG),
        };
        if arr.len() > MAX_MARKET_SERVERS {
            return Err(INVALID_MCP_CONFIG);
        }
        for item in arr {
            let server = parse_market_server(item, false, is_windows)?.ok_or(INVALID_MCP_CONFIG)?;
            gpui_servers.push(server);
        }
    }

    if let Some(raw_order) = root.get("serverOrder").filter(|v| !v.is_null()) {
        let arr = raw_order.as_array().ok_or(INVALID_MCP_CONFIG)?;
        let mut order = Vec::with_capacity(arr.len());
        let mut seen_order = HashSet::with_capacity(arr.len());
        for entry in arr {
            let id = entry.as_str().ok_or(INVALID_MCP_CONFIG)?;
            if has_plugin_marketplace && id.starts_with("plugin:") {
                continue;
            }
            if !seen_order.insert(id) {
                return Err(INVALID_MCP_CONFIG);
            }
            order.push(id);
        }
        if order.len() != gpui_servers.len() {
            return Err(INVALID_MCP_CONFIG);
        }
        let mut by_id: HashMap<String, ConfiguredServer> = gpui_servers
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect();
        let mut ordered = Vec::with_capacity(order.len());
        for id in order {
            let server = by_id.remove(id).ok_or(INVALID_MCP_CONFIG)?;
            ordered.push(server);
        }
        gpui_servers = ordered;
    }

    let mut standard_servers = Vec::new();
    if let Some(raw_mp) = root.get("marketplace").filter(|v| !v.is_null()) {
        let mp = raw_mp.as_object().ok_or(INVALID_MCP_CONFIG)?;
        if let Some(raw_mcp) = mp.get("mcp").filter(|v| !v.is_null()) {
            let arr = raw_mcp.as_array().ok_or(INVALID_MCP_CONFIG)?;
            if arr.len() > MAX_MARKET_SERVERS {
                return Err(INVALID_MCP_CONFIG);
            }
            for item in arr {
                if let Some(server) = parse_market_server(item, true, is_windows)? {
                    standard_servers.push(server);
                }
            }
        }
    }

    let mut combined = Vec::with_capacity(gpui_servers.len() + standard_servers.len());
    combined.extend(gpui_servers);
    combined.extend(standard_servers);

    if combined.len() > MAX_MARKET_SERVERS {
        return Err(INVALID_MCP_CONFIG);
    }

    let mut seen_ids = HashSet::with_capacity(combined.len());
    let mut seen_names = HashSet::with_capacity(combined.len());
    for server in &combined {
        if !seen_ids.insert(server.id.as_str()) || !seen_names.insert(server.name.as_str()) {
            return Err(INVALID_MCP_CONFIG);
        }
    }

    Ok(combined)
}

fn parse_market_server(
    raw: &Value,
    allow_plugin_skip: bool,
    is_windows: bool,
) -> Result<Option<ConfiguredServer>, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_MCP_CONFIG)?;
    let source_str = obj
        .get("source")
        .and_then(Value::as_str)
        .ok_or(INVALID_MCP_CONFIG)?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or(INVALID_MCP_CONFIG)?;

    if source_str == "plugin" || id.starts_with("plugin:") {
        return if allow_plugin_skip {
            Ok(None)
        } else {
            Err(INVALID_MCP_CONFIG)
        };
    }

    let source = match source_str {
        "manual" => ServerSource::Manual,
        "registry" => ServerSource::Registry,
        "kettu" => ServerSource::Kettu,
        _ => return Err(INVALID_MCP_CONFIG),
    };

    if id.is_empty()
        || id.len() > MAX_SERVER_ID_CHARS
        || id.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(INVALID_MCP_CONFIG);
    }
    if source == ServerSource::Manual
        && !id
            .strip_prefix("manual:")
            .is_some_and(|rest| !rest.is_empty())
    {
        return Err(INVALID_MCP_CONFIG);
    }

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .ok_or(INVALID_MCP_CONFIG)?;
    if !is_market_name(name) || name == "kettu" {
        return Err(INVALID_MCP_CONFIG);
    }

    let on = obj
        .get("on")
        .and_then(Value::as_bool)
        .ok_or(INVALID_MCP_CONFIG)?;
    let agents = parse_served_agents(obj.get("agents").ok_or(INVALID_MCP_CONFIG)?)?;
    let spec = parse_mcp_spec(obj.get("spec").ok_or(INVALID_MCP_CONFIG)?)?;
    let run_mode = parse_run_mode(obj.get("run"))?;
    let option = |key: &str, range: std::ops::RangeInclusive<u64>| {
        obj.get("run")
            .and_then(|run| run.get(key))
            .filter(|v| !v.is_null())
            .map(|v| {
                v.as_u64()
                    .filter(|n| range.contains(n))
                    .ok_or(INVALID_MCP_CONFIG)
            })
            .transpose()
    };
    let tools_off = parse_tools_off(obj.get("toolsOff"))?;
    let projects = parse_mcp_projects(obj.get("projects"), is_windows)?;

    Ok(Some(ConfiguredServer {
        id: id.to_owned(),
        name: name.to_owned(),
        source,
        spec,
        agents,
        on,
        run_mode,
        idle_minutes: option("idleMinutes", 1..=1440)?,
        start_seconds: option("startSeconds", 5..=600)?,
        tools_off,
        projects,
    }))
}

fn is_market_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

fn parse_served_agents(val: &Value) -> Result<ServedAgents, &'static str> {
    match val {
        Value::String(s) if s == "all" => Ok(ServedAgents::All),
        Value::Array(items) => {
            let mut list = Vec::with_capacity(items.len());
            for item in items {
                let id = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
                if id.is_empty() || id.chars().any(char::is_control) {
                    return Err(INVALID_MCP_CONFIG);
                }
                list.push(id.to_owned());
            }
            Ok(ServedAgents::List(list))
        }
        _ => Err(INVALID_MCP_CONFIG),
    }
}

fn parse_run_mode(val: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(raw) = val.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let obj = raw.as_object().ok_or(INVALID_MCP_CONFIG)?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "mode" | "idleMinutes" | "startSeconds") {
            return Err(INVALID_MCP_CONFIG);
        }
    }
    match obj.get("mode") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(m)) if matches!(m.as_str(), "session" | "folder" | "all" | "agent") => {
            Ok(Some(m.clone()))
        }
        Some(_) => Err(INVALID_MCP_CONFIG),
    }
}

fn parse_tools_off(val: Option<&Value>) -> Result<Vec<String>, &'static str> {
    let Some(raw) = val.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let arr = raw.as_array().ok_or(INVALID_MCP_CONFIG)?;
    if arr.len() > MAX_TOOLS_OFF {
        return Err(INVALID_MCP_CONFIG);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let name = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(INVALID_MCP_CONFIG);
        }
        out.push(name.to_owned());
    }
    Ok(out)
}

fn parse_mcp_spec(raw: &Value) -> Result<McpSpec, &'static str> {
    let obj = raw.as_object().ok_or(INVALID_MCP_CONFIG)?;
    match obj.get("type").and_then(Value::as_str) {
        Some("http") => {
            let transport = obj
                .get("transport")
                .and_then(Value::as_str)
                .ok_or(INVALID_MCP_CONFIG)?;
            if !matches!(transport, "streamable-http" | "sse") {
                return Err(INVALID_MCP_CONFIG);
            }
            let url = obj
                .get("url")
                .and_then(Value::as_str)
                .ok_or(INVALID_MCP_CONFIG)?;
            if url.is_empty() || url.len() > MAX_URL_CHARS || url.chars().any(char::is_control) {
                return Err(INVALID_MCP_CONFIG);
            }
            let headers = parse_mcp_values(obj.get("headers").ok_or(INVALID_MCP_CONFIG)?, true)?;
            let has_oauth = match obj.get("oauth").filter(|v| !v.is_null()) {
                None => false,
                Some(v) => {
                    let oauth = v.as_object().ok_or(INVALID_MCP_CONFIG)?;
                    if !matches!(
                        oauth.get("flow").and_then(Value::as_str),
                        Some("browser" | "device")
                    ) {
                        return Err(INVALID_MCP_CONFIG);
                    }
                    true
                }
            };
            Ok(McpSpec::Http {
                transport: transport.to_owned(),
                url: url.to_owned(),
                headers,
                has_oauth,
            })
        }
        Some("stdio") => {
            let command = obj
                .get("command")
                .and_then(Value::as_str)
                .ok_or(INVALID_MCP_CONFIG)?;
            if command.trim().is_empty()
                || command.len() > MAX_SPEC_TEXT_CHARS
                || command.chars().any(char::is_control)
            {
                return Err(INVALID_MCP_CONFIG);
            }
            let raw_args = obj
                .get("args")
                .and_then(Value::as_array)
                .ok_or(INVALID_MCP_CONFIG)?;
            if raw_args.len() > MAX_SPEC_ARGS {
                return Err(INVALID_MCP_CONFIG);
            }
            let mut args = Vec::with_capacity(raw_args.len());
            for item in raw_args {
                let s = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
                if s.len() > MAX_SPEC_TEXT_CHARS || s.contains('\0') {
                    return Err(INVALID_MCP_CONFIG);
                }
                args.push(s.to_owned());
            }
            let env = parse_mcp_values(obj.get("env").ok_or(INVALID_MCP_CONFIG)?, false)?;
            let runtime = match obj.get("runtime").filter(|v| !v.is_null()) {
                None => None,
                Some(Value::String(rt)) if rt == "node" => Some(rt.clone()),
                Some(_) => return Err(INVALID_MCP_CONFIG),
            };
            Ok(McpSpec::Stdio {
                command: command.to_owned(),
                args,
                env,
                runtime,
            })
        }
        _ => Err(INVALID_MCP_CONFIG),
    }
}

fn parse_mcp_values(raw: &Value, is_header: bool) -> Result<Vec<McpValueEntry>, &'static str> {
    let arr = raw.as_array().ok_or(INVALID_MCP_CONFIG)?;
    if arr.len() > MAX_SPEC_VALUES {
        return Err(INVALID_MCP_CONFIG);
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or(INVALID_MCP_CONFIG)?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .ok_or(INVALID_MCP_CONFIG)?;
        if is_header {
            if !is_valid_header_name(name) {
                return Err(INVALID_MCP_CONFIG);
            }
            if !seen.insert(name.to_ascii_lowercase()) {
                return Err(INVALID_MCP_CONFIG);
            }
        } else {
            if !is_valid_env_name(name) {
                return Err(INVALID_MCP_CONFIG);
            }
            if !seen.insert(name.to_ascii_uppercase()) {
                return Err(INVALID_MCP_CONFIG);
            }
        }

        if obj.contains_key("input") {
            if obj.get("input").and_then(Value::as_bool) != Some(true)
                || !obj.get("secret").is_some_and(Value::is_boolean)
            {
                return Err(INVALID_MCP_CONFIG);
            }
            let required = obj
                .get("required")
                .and_then(Value::as_bool)
                .ok_or(INVALID_MCP_CONFIG)?;
            let prefix = match obj.get("prefix").filter(|v| !v.is_null()) {
                None => String::new(),
                Some(Value::String(s))
                    if s.len() <= MAX_SPEC_TEXT_CHARS && !s.chars().any(char::is_control) =>
                {
                    s.clone()
                }
                Some(_) => return Err(INVALID_MCP_CONFIG),
            };
            out.push(McpValueEntry::Input {
                name: name.to_owned(),
                required,
                prefix,
            });
            continue;
        }

        let value = obj
            .get("value")
            .and_then(Value::as_str)
            .ok_or(INVALID_MCP_CONFIG)?;
        if value.len() > MAX_SPEC_TEXT_CHARS
            || value.contains('\0')
            || (is_header && value.contains(['\r', '\n']))
        {
            return Err(INVALID_MCP_CONFIG);
        }
        out.push(McpValueEntry::Literal {
            name: name.to_owned(),
            value: value.to_owned(),
        });
    }
    Ok(out)
}

fn matches_agent(agents: &ServedAgents, agent: &str) -> bool {
    match agents {
        ServedAgents::All => true,
        ServedAgents::List(list) => list.iter().any(|id| id == agent),
    }
}

fn build_turn_entry(
    profile: &Path,
    server: &ConfiguredServer,
    harness: &str,
    has_market_keys: bool,
    held_servers: &HashSet<String>,
    is_windows: bool,
) -> Result<Value, &'static str> {
    let is_by_agent_stdio = matches!(server.spec, McpSpec::Stdio { .. })
        && server.run_mode.as_deref() == Some("agent")
        && server.tools_off.is_empty();
    if !is_by_agent_stdio && held_servers.contains(&server.id) {
        return Err(OPERATION_RESTRICTED);
    }

    match &server.spec {
        McpSpec::Http {
            transport,
            url,
            headers,
            has_oauth,
        } => {
            validate_safe_http_url(url)?;
            let resolved_headers =
                resolve_http_headers(Some((profile, &server.id)), headers, *has_oauth)?;
            let mut entry = json!({
                "type": if transport == "sse" { "sse" } else { "http" },
                "name": server.name,
                "url": url,
                "headers": resolved_headers,
            });
            if *has_oauth {
                entry["oauth"] = json!(true);
            }
            Ok(entry)
        }
        McpSpec::Stdio {
            command,
            args,
            env,
            runtime,
        } => {
            // A package-local MCP script belongs to the external server. Its
            // interpreter must never be taken from the desktop installation.
            let command = if runtime.is_some() {
                let script = Path::new(args.first().ok_or(INVALID_MCP_CONFIG)?);
                if !script.is_absolute()
                    || !matches!(
                        script.extension().and_then(|s| s.to_str()),
                        Some("js" | "mjs" | "cjs")
                    )
                    || !matches!(command.as_str(), "node" | "node.exe")
                {
                    return Err(INVALID_MCP_CONFIG);
                }
                let meta = std::fs::symlink_metadata(script).map_err(|_| INVALID_MCP_CONFIG)?;
                if is_symlink_or_reparse(&meta) {
                    return Err(OPERATION_RESTRICTED);
                }
                if !meta.is_file() {
                    return Err(INVALID_MCP_CONFIG);
                }
                "node"
            } else {
                command
            };
            let (resolved_cmd, resolved_args) =
                resolve_stdio_command(command, args, harness, is_windows)?;
            let resolved_env = resolve_stdio_env(env, has_market_keys)?;
            Ok(json!({
                "type": "stdio",
                "name": server.name,
                "command": resolved_cmd,
                "args": resolved_args,
                "env": resolved_env,
            }))
        }
    }
}

fn resolve_http_headers(
    source: Option<(&Path, &str)>,
    headers: &[McpValueEntry],
    oauth: bool,
) -> Result<Vec<Value>, &'static str> {
    let mut out = Vec::with_capacity(headers.len());
    for entry in headers {
        match entry {
            McpValueEntry::Input {
                name,
                required,
                prefix,
            } => {
                let lower = name.to_ascii_lowercase();
                if FORBIDDEN_HTTP_HEADERS.contains(&lower.as_str())
                    || (oauth && lower == "authorization")
                {
                    return Err(OPERATION_RESTRICTED);
                }
                let (profile, id) = source.ok_or(MCP_CREDENTIALS_REQUIRED)?;
                if crate::desktop::market::mcp_header_input(profile, id, name)?.is_some() {
                    // Placeholders only. The host re-reads the key at send time.
                    out.push(json!({"name":name,"input":true,"prefix":prefix}));
                } else if *required {
                    return Err(MCP_CREDENTIALS_REQUIRED);
                }
            }
            McpValueEntry::Literal { name, value } => {
                let lower = name.to_ascii_lowercase();
                if FORBIDDEN_HTTP_HEADERS.contains(&lower.as_str()) {
                    return Err(OPERATION_RESTRICTED);
                }
                if value.chars().any(char::is_control) {
                    return Err(INVALID_MCP_CONFIG);
                }
                if contains_env_ref(value) {
                    return Err(MCP_CREDENTIALS_REQUIRED);
                }
                if !value.is_empty()
                    && (AUTH_HTTP_HEADERS.contains(&lower.as_str())
                        || is_sensitive_identifier(name)
                        || looks_like_secret(value))
                {
                    return Err(MCP_CREDENTIALS_REQUIRED);
                }
                out.push(json!({ "name": name, "value": value }));
            }
        }
    }
    Ok(out)
}

/// Accept the two common header shapes in pasted HTTP/SSE entries without
/// importing secrets or environment substitutions into settings.json.
pub(crate) fn import_http_headers(raw: Option<&Value>) -> Result<Vec<Value>, &'static str> {
    let headers = match raw {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => Value::Array(entries.clone()),
        Some(Value::Object(entries)) => Value::Array(
            entries
                .iter()
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect(),
        ),
        _ => return Err(INVALID_MCP_CONFIG),
    };
    let entries = parse_mcp_values(&headers, true)?;
    resolve_http_headers(None, &entries, false)
}

fn resolve_stdio_env(
    env: &[McpValueEntry],
    has_market_keys: bool,
) -> Result<Vec<Value>, &'static str> {
    let mut out = Vec::with_capacity(env.len());
    for entry in env {
        match entry {
            McpValueEntry::Input { name, required, .. } => {
                if is_dangerous_env_name(name) {
                    return Err(OPERATION_RESTRICTED);
                }
                if *required || has_market_keys {
                    return Err(MCP_CREDENTIALS_REQUIRED);
                }
            }
            McpValueEntry::Literal { name, value } => {
                if is_dangerous_env_name(name) {
                    return Err(OPERATION_RESTRICTED);
                }
                if value.chars().any(char::is_control) {
                    return Err(INVALID_MCP_CONFIG);
                }
                if contains_env_ref(value) {
                    return Err(MCP_CREDENTIALS_REQUIRED);
                }
                if !value.is_empty() && (is_sensitive_identifier(name) || looks_like_secret(value))
                {
                    return Err(MCP_CREDENTIALS_REQUIRED);
                }
                out.push(json!({ "name": name, "value": value }));
            }
        }
    }
    Ok(out)
}

fn resolve_stdio_command(
    command: &str,
    args: &[String],
    harness: &str,
    is_windows: bool,
) -> Result<(String, Vec<String>), &'static str> {
    let cmd = command.trim();
    if cmd.is_empty() || cmd != command || cmd.chars().any(char::is_control) {
        return Err(INVALID_MCP_CONFIG);
    }

    let basename = cmd
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(cmd)
        .to_ascii_lowercase();
    if SHELL_INTERPRETERS.contains(&basename.as_str()) {
        return Err(OPERATION_RESTRICTED);
    }
    if is_windows
        && WINDOWS_SCRIPT_EXTENSIONS
            .iter()
            .any(|ext| basename.ends_with(ext))
    {
        return Err(OPERATION_RESTRICTED);
    }

    for arg in args {
        if arg.chars().any(char::is_control) {
            return Err(INVALID_MCP_CONFIG);
        }
    }

    let max_args = if harness == "opencode" {
        MAX_OPENCODE_STDIO_ARGS
    } else {
        MAX_SPEC_ARGS
    };

    // Match `src/agent-host/marketplace/servers.ts::program` for Windows `npx`,
    // only when args carry zero cmd.exe metacharacters or whitespace so shell
    // interpolation is impossible.
    if is_windows && cmd.eq_ignore_ascii_case("npx") {
        if args.len().saturating_add(2) > max_args {
            return Err(INVALID_MCP_CONFIG);
        }
        for arg in args {
            if arg.is_empty() || has_cmd_metachar_or_space(arg) {
                return Err(OPERATION_RESTRICTED);
            }
        }
        let mut wrapped = Vec::with_capacity(args.len() + 2);
        wrapped.push("/c".to_owned());
        wrapped.push(cmd.to_owned());
        wrapped.extend(args.iter().cloned());
        return Ok(("cmd".to_owned(), wrapped));
    }

    if args.len() > max_args {
        return Err(INVALID_MCP_CONFIG);
    }
    Ok((cmd.to_owned(), args.to_vec()))
}

fn has_cmd_metachar_or_space(text: &str) -> bool {
    text.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '&' | '|'
                    | '<'
                    | '>'
                    | '^'
                    | '%'
                    | '!'
                    | ';'
                    | '`'
                    | '$'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '*'
                    | '?'
                    | '\\'
            )
    })
}

pub(crate) fn validate_safe_http_url(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty()
        || raw.len() > MAX_URL_CHARS
        || raw
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(INVALID_MCP_CONFIG);
    }
    let lower = raw.to_ascii_lowercase();
    let after_scheme = if lower.starts_with("https://") {
        &raw["https://".len()..]
    } else if lower.starts_with("http://") {
        &raw["http://".len()..]
    } else {
        return Err(INVALID_MCP_CONFIG);
    };

    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if authority.is_empty() {
        return Err(INVALID_MCP_CONFIG);
    }
    if authority.contains('@') {
        return Err(MCP_CREDENTIALS_REQUIRED);
    }

    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        let close = bracketed.find(']').ok_or(INVALID_MCP_CONFIG)?;
        let inner = &bracketed[..close];
        if inner.is_empty() {
            return Err(INVALID_MCP_CONFIG);
        }
        let after_bracket = &bracketed[close + 1..];
        if let Some(port) = after_bracket.strip_prefix(':') {
            validate_url_port(port)?;
        } else if !after_bracket.is_empty() {
            return Err(INVALID_MCP_CONFIG);
        }
        inner
    } else {
        match authority.split_once(':') {
            Some((h, port)) => {
                validate_url_port(port)?;
                h
            }
            None => authority,
        }
    };
    if host.is_empty() {
        return Err(INVALID_MCP_CONFIG);
    }

    let rest = &after_scheme[authority_end..];
    if rest.contains('#') {
        return Err(INVALID_MCP_CONFIG);
    }
    if contains_env_ref(raw) || looks_like_secret(raw) {
        return Err(MCP_CREDENTIALS_REQUIRED);
    }

    if let Some((_, query)) = rest.split_once('?') {
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if is_sensitive_identifier(k) || looks_like_secret(v) {
                return Err(MCP_CREDENTIALS_REQUIRED);
            }
        }
    }

    Ok(())
}

fn validate_url_port(port: &str) -> Result<(), &'static str> {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID_MCP_CONFIG);
    }
    let parsed: u16 = port.parse().map_err(|_| INVALID_MCP_CONFIG)?;
    if parsed == 0 {
        return Err(INVALID_MCP_CONFIG);
    }
    Ok(())
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_VALUE_NAME_CHARS
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                        | b'-'
                )
        })
}

fn is_valid_env_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_VALUE_NAME_CHARS {
        return false;
    }
    if !bytes[0].is_ascii_alphabetic() && bytes[0] != b'_' {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn is_dangerous_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    DANGEROUS_ENV_EXACT.contains(&upper.as_str())
        || DANGEROUS_ENV_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
}

fn contains_env_ref(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b'$' && bytes[i + 1] == b'{' {
            let start = i + 2;
            if bytes[start].is_ascii_alphabetic() || bytes[start] == b'_' {
                let mut end = start + 1;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end < bytes.len() && bytes[end] == b'}' {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn is_sensitive_identifier(raw: &str) -> bool {
    let mut segments = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = raw.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                segments.push(std::mem::take(&mut current));
            }
            continue;
        }
        if ch.is_ascii_uppercase() && !current.is_empty() {
            let prev = chars[idx - 1];
            let next_lower = chars.get(idx + 1).is_some_and(|c| c.is_ascii_lowercase());
            if prev.is_ascii_lowercase() || prev.is_ascii_digit() || next_lower {
                segments.push(std::mem::take(&mut current));
            }
        }
        current.push(ch.to_ascii_lowercase());
    }
    if !current.is_empty() {
        segments.push(current);
    }

    if segments
        .iter()
        .any(|seg| SENSITIVE_NAME_SEGMENTS.contains(&seg.as_str()))
    {
        return true;
    }
    for pair in segments.windows(2) {
        if (pair[0] == "api" && pair[1] == "key")
            || (pair[0] == "access" && pair[1] == "key")
            || (pair[0] == "private" && pair[1] == "key")
            || (pair[0] == "client" && pair[1] == "secret")
        {
            return true;
        }
    }
    segments.len() == 1 && segments[0] == "key"
}

fn looks_like_secret(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    for scheme in ["bearer ", "basic ", "token "] {
        if lower.starts_with(scheme) && trimmed.len() > scheme.len() {
            return true;
        }
    }
    for prefix in [
        "sk-",
        "pk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "akia",
        "asia",
        "aiza",
        "eyj",
        "-----begin ",
    ] {
        if lower.starts_with(prefix) && trimmed.len() >= prefix.len() + 8 {
            return true;
        }
    }
    false
}
