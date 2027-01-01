//! Launch environment validation and construction for native local CLI agents.
//!
//! Mirrors TypeScript proxy resolution (`src/shared/settings.ts`, `src/agent-host/shell-env.ts`),
//! added-agent and custom `configDir` isolation (`src/shared/settings.ts`,
//! `src/agent-host/catalog.ts`, `src/agent-host/agents.ts`, `src/agent-host/antigravity-token.ts`),
//! and per-harness static environment flags (`src/agent-host/agents/*.ts`).
//!
//! Returns a `BTreeMap<String, Option<String>>` where `Some(value)` sets the variable on the
//! spawned `Command` and `None` removes it from the inherited process environment.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde_json::Value;

use super::super::catalog::{
    HarnessSpec, find_harness, harness_of, is_agent_id, is_default_agent, is_retired_harness,
};
use super::super::detect::{is_strict_windows_absolute_path, is_windows_device_path};
use super::super::{ParsedSettings, RegisteredAgent, parse_settings, registered_agents};

const MAX_PATH_CHARS: usize = 32_767;
const MAX_PROXY_URL_CHARS: usize = 4_096;

const PROXY_UPPER_NAMES: &[&str] = &["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];
const PROXY_LOWER_NAMES: &[&str] = &["http_proxy", "https_proxy", "all_proxy", "no_proxy"];
const LOOPBACK_NO_PROXY: &[&str] = &["localhost", "127.0.0.1", "::1"];

const UNSUPPORTED_AGENT_KEYS: &[&str] = &[
    "provider",
    "providers",
    "customProvider",
    "baseUrl",
    "apiBase",
    "endpoint",
    "env",
    "args",
    "extraArgs",
    "command",
];

/// Ambient auth and gateway variables stripped for isolated added Antigravity accounts,
/// matching `AGY_CONFLICTING_ENV_KEYS` in `src/agent-host/antigravity-token.ts`.
const AGY_CONFLICTING_ENV_KEYS: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GOOGLE_CLOUD_PROJECT",
    "GOOGLE_CLOUD_LOCATION",
    "GOOGLE_CLOUD_QUOTA_PROJECT",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GCLOUD_PROJECT",
    "CLOUDSDK_CORE_PROJECT",
    "AGY_ACP_CCPA_PROJECT",
    "AGY_ADC_AUTH",
    "AGY_LLM_GATEWAY_URL",
    "AGY_LLM_GATEWAY_API_KEY",
    "AGY_LLM_GATEWAY_ENABLED",
    "CLOUD_CODE_URL",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
];

#[derive(Clone, Debug, PartialEq, Eq)]
enum EffectiveProxy {
    Environment,
    Direct,
    Custom { url: String, no_proxy: String },
}

pub(super) struct ValidatedLaunchContext {
    pub(super) settings: ParsedSettings,
    pub(super) spec: &'static HarnessSpec,
    pub(super) is_added: bool,
    pub(super) config_dir: Option<String>,
    pub(super) env_map: BTreeMap<String, Option<String>>,
}

/// Computes the exact environment delta (`Some(v)` to set, `None` to remove) for spawning
/// `agent` according to `settings`, validating proxy, provider, account, and `configDir`
/// isolation rules without reading credentials or performing network/filesystem mutations.
pub(super) fn environment(
    settings: &Value,
    agent: &str,
) -> Result<BTreeMap<String, Option<String>>, &'static str> {
    let process_env = collect_process_env();
    let ctx = resolve_launch_context(settings, agent, cfg!(windows), Some(&process_env))?;
    Ok(ctx.env_map)
}

/// Validates settings, agent registration, provider/agent config gates, `configDir` isolation,
/// and proxy policy, returning the validated context and computed environment delta.
pub(super) fn resolve_launch_context(
    settings_val: &Value,
    agent: &str,
    is_windows: bool,
    process_env: Option<&BTreeMap<String, String>>,
) -> Result<ValidatedLaunchContext, &'static str> {
    let Some(root) = settings_val.as_object() else {
        return Err("invalid_settings");
    };
    if root.get("unread").and_then(Value::as_bool).unwrap_or(false) {
        return Err("invalid_settings");
    }
    if let Some(ver) = root.get("version")
        && ver.as_u64() != Some(1)
    {
        return Err("unsupported_settings_version");
    }
    if let Some(reg_ver) = root.get("agentRegistrationVersion")
        && reg_ver.as_u64() != Some(1)
    {
        return Err("unsupported_settings_version");
    }

    let settings = parse_settings(settings_val)?;

    if !is_agent_id(agent) {
        return Err("invalid_request");
    }
    let harness_id = harness_of(agent);
    if harness_id == "external" {
        return Err("unsupported_agent");
    }
    if harness_id == "fake-agent" || is_retired_harness(agent) {
        return Err("agent_unavailable");
    }

    let is_added = !is_default_agent(agent);
    if is_added {
        validate_raw_added_agent_entry(root, agent)?;
    }

    let reg = registered_agents(&settings);
    let Some(info) = reg.get(agent) else {
        return Err("agent_unavailable");
    };
    if settings.disabled_agents.contains(agent) {
        return Err("agent_unavailable");
    }
    let Some(spec) = find_harness(info.harness_id) else {
        return Err("agent_unavailable");
    };

    if super::launch_target(spec.id).is_none() {
        return Err("unsupported_protocol");
    }

    check_provider_and_agent_config(root, agent, spec.id)?;
    let proxy = resolve_effective_proxy(root, agent)?;
    let config_dir = resolve_and_validate_config_dir(root, info, spec.id, is_added, is_windows)?;

    let mut env_map = BTreeMap::new();
    apply_runtime_hygiene(&mut env_map, is_windows, process_env);
    apply_proxy_env(&mut env_map, &proxy, is_windows, process_env);
    apply_harness_static_env(&mut env_map, spec.id, is_windows);
    apply_isolation_env(
        &mut env_map,
        spec.id,
        is_added,
        config_dir.as_deref(),
        is_windows,
        process_env,
    );

    Ok(ValidatedLaunchContext {
        settings,
        spec,
        is_added,
        config_dir,
        env_map,
    })
}

pub(super) fn join_platform_path(base: &str, parts: &[&str], is_windows: bool) -> String {
    if is_windows {
        let mut out = base.trim_end_matches(['\\', '/']).replace('/', "\\");
        for part in parts {
            out.push('\\');
            out.push_str(part);
        }
        out
    } else {
        let mut out = base.trim_end_matches('/').to_string();
        for part in parts {
            out.push('/');
            out.push_str(part);
        }
        out
    }
}

fn collect_process_env() -> BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

fn set_env_var(
    map: &mut BTreeMap<String, Option<String>>,
    key: &str,
    value: String,
    is_windows: bool,
) {
    if is_windows {
        remove_case_duplicates(map, key);
    }
    map.insert(key.to_string(), Some(value));
}

fn remove_env_var(map: &mut BTreeMap<String, Option<String>>, key: &str, is_windows: bool) {
    if is_windows {
        remove_case_duplicates(map, key);
    }
    map.insert(key.to_string(), None);
}

fn remove_case_duplicates(map: &mut BTreeMap<String, Option<String>>, key: &str) {
    let dupes: Vec<String> = map
        .keys()
        .filter(|existing| existing.eq_ignore_ascii_case(key) && existing.as_str() != key)
        .cloned()
        .collect();
    for dupe in dupes {
        map.remove(&dupe);
    }
}

fn apply_runtime_hygiene(
    map: &mut BTreeMap<String, Option<String>>,
    is_windows: bool,
    process_env: Option<&BTreeMap<String, String>>,
) {
    if let Some(env) = process_env {
        for key in env.keys() {
            let is_electron = if is_windows {
                key.get(..9)
                    .is_some_and(|s| s.eq_ignore_ascii_case("ELECTRON_"))
            } else {
                key.starts_with("ELECTRON_")
            };
            if is_electron {
                remove_env_var(map, key, is_windows);
            }
        }
    }
}

fn apply_harness_static_env(
    map: &mut BTreeMap<String, Option<String>>,
    harness_id: &str,
    is_windows: bool,
) {
    let pairs: &[(&str, &str)] = match harness_id {
        "auggie" => &[("AUGMENT_DISABLE_AUTO_UPDATE", "1")],
        "cline" => &[("CLINE_NO_AUTO_UPDATE", "1")],
        "deveco" => &[("DEVECO_DISABLE_AUTOUPDATE", "1")],
        "doubao" => &[("DOUBAO_CLI_NO_UPDATE_CHECK", "1")],
        "droid" => &[
            ("DROID_DISABLE_AUTO_UPDATE", "true"),
            ("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false"),
        ],
        "fast-agent" => &[("FAST_AGENT_MODEL", "codexplan")],
        "gitlab-duo" => &[("GITLAB_DUO_UPDATE_CHECK", "false")],
        "muse" => &[("MUSE_EXPERIMENTAL_ACP", "on")],
        "vtcode" => &[("VT_ACP_ENABLED", "1")],
        _ => &[],
    };
    for &(k, v) in pairs {
        set_env_var(map, k, v.to_string(), is_windows);
    }
}

fn apply_isolation_env(
    map: &mut BTreeMap<String, Option<String>>,
    harness_id: &str,
    is_added: bool,
    config_dir: Option<&str>,
    is_windows: bool,
    process_env: Option<&BTreeMap<String, String>>,
) {
    match harness_id {
        "claude-code" => {
            remove_env_var(map, "CLAUDECODE", is_windows);
            if let Some(dir) = config_dir {
                set_env_var(map, "CLAUDE_CONFIG_DIR", dir.to_string(), is_windows);
                for key in [
                    "ANTHROPIC_API_KEY",
                    "ANTHROPIC_AUTH_TOKEN",
                    "ANTHROPIC_BASE_URL",
                    "ANTHROPIC_CUSTOM_HEADERS",
                    "CLAUDE_CODE_OAUTH_TOKEN",
                    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
                    "CLAUDE_CODE_USE_BEDROCK",
                    "CLAUDE_CODE_USE_VERTEX",
                    "CLAUDE_CODE_USE_FOUNDRY",
                ] {
                    remove_env_var(map, key, is_windows);
                }
            }
        }
        "codex" => {
            if let Some(dir) = config_dir {
                set_env_var(map, "CODEX_HOME", dir.to_string(), is_windows);
                for variable in ["OPENAI_API_KEY", "OPENAI_BASE_URL", "CODEX_API_KEY"] {
                    remove_env_var(map, variable, is_windows);
                }
            }
        }
        "antigravity" => {
            if is_added {
                for &key in AGY_CONFLICTING_ENV_KEYS {
                    remove_env_var(map, key, is_windows);
                }
                set_env_var(
                    map,
                    "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
                    "1".to_string(),
                    is_windows,
                );
            } else if let Some(env) = process_env {
                let has_file_token_var = env.keys().any(|key| {
                    if is_windows {
                        key.eq_ignore_ascii_case("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                    } else {
                        key == "AGY_CLI_FORCE_FILE_TOKEN_STORAGE"
                    }
                });
                if has_file_token_var {
                    remove_env_var(map, "AGY_CLI_FORCE_FILE_TOKEN_STORAGE", is_windows);
                }
            }
        }
        "codebuddy" => {
            if let Some(dir) = config_dir {
                set_env_var(map, "CODEBUDDY_CONFIG_DIR", dir.to_string(), is_windows);
            }
            if is_added {
                set_env_var(
                    map,
                    "CODEBUDDY_CREDENTIALS_IN_MEMORY",
                    "1".to_string(),
                    is_windows,
                );
            }
        }
        "kiro" => {
            if let Some(dir) = config_dir {
                set_env_var(map, "KIRO_HOME", dir.to_string(), is_windows);
                let db = join_platform_path(dir, &["data", "data.sqlite3"], is_windows);
                set_env_var(map, "KIRO_TEST_DB_PATH", db, is_windows);
            }
        }
        "trae" => {
            if let Some(dir) = config_dir {
                set_env_var(map, "TRAE_HOME", dir.to_string(), is_windows);
                let cli_dir = join_platform_path(dir, &["cli"], is_windows);
                set_env_var(map, "TRAECLI_HOME", cli_dir, is_windows);
            }
        }
        _ => {}
    }
}

fn validate_raw_added_agent_entry(
    root: &serde_json::Map<String, Value>,
    agent: &str,
) -> Result<(), &'static str> {
    let Some(items) = root.get("addedAgents").and_then(Value::as_array) else {
        return Ok(());
    };
    let Some(entry) = items.iter().find_map(|item| {
        let obj = item.as_object()?;
        (obj.get("id").and_then(Value::as_str) == Some(agent)).then_some(obj)
    }) else {
        return Ok(());
    };

    for &unsupported_key in UNSUPPORTED_AGENT_KEYS {
        if entry.get(unsupported_key).is_some_and(|v| !v.is_null()) {
            return Err("unsupported_agent_config");
        }
    }

    match entry.get("configDir") {
        Some(Value::String(raw)) if !raw.trim().is_empty() => Ok(()),
        _ => Err("invalid_config_dir"),
    }
}

fn resolve_and_validate_config_dir(
    root: &serde_json::Map<String, Value>,
    info: &RegisteredAgent,
    harness_id: &str,
    is_added: bool,
    is_windows: bool,
) -> Result<Option<String>, &'static str> {
    if harness_id == "antigravity" && is_added && info.shared_config {
        // Shared-config isolated Antigravity agents rely on symlink/config sync before launch.
        return Err("unsupported_shared_config");
    }

    let raw_dir: Option<&str> = if is_added {
        let raw = info.config_dir.as_deref().ok_or("invalid_config_dir")?;
        Some(raw)
    } else {
        let raw_entry = root
            .get("agents")
            .and_then(Value::as_object)
            .and_then(|agents| agents.get(harness_id))
            .and_then(Value::as_object)
            .and_then(|entry| entry.get("configDir"));
        match raw_entry {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                if s.chars().any(char::is_control) {
                    return Err("invalid_config_dir");
                }
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            }
            Some(_) => return Err("invalid_config_dir"),
        }
    };

    let Some(dir) = raw_dir else {
        return Ok(None);
    };

    let supports_config_dir = if is_added {
        matches!(
            harness_id,
            "claude-code" | "codex" | "antigravity" | "codebuddy" | "kiro" | "trae"
        )
    } else {
        // Default Antigravity has no configVariable; only added instances use --gemini-dir.
        matches!(
            harness_id,
            "claude-code" | "codex" | "codebuddy" | "kiro" | "trae"
        )
    };
    if !supports_config_dir {
        return Err("unsupported_config_dir");
    }

    validate_config_dir_path(dir, is_windows)?;
    Ok(Some(dir.to_string()))
}

fn validate_config_dir_path(raw: &str, is_windows: bool) -> Result<(), &'static str> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_CHARS
        || raw.chars().any(char::is_control)
        || raw.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err("invalid_config_dir");
    }

    if is_windows {
        if is_windows_device_path(raw) || !is_strict_windows_absolute_path(raw) {
            return Err("invalid_config_dir");
        }
    } else if !raw.starts_with('/') {
        return Err("invalid_config_dir");
    }

    if is_windows == cfg!(windows) {
        let path = Path::new(raw);
        if !path.is_absolute() || !path.is_dir() {
            return Err("invalid_config_dir");
        }
    }
    Ok(())
}

fn check_provider_and_agent_config(
    root: &serde_json::Map<String, Value>,
    agent: &str,
    harness_id: &str,
) -> Result<(), &'static str> {
    if let Some(raw_agent_providers) = root.get("agentProviders").filter(|v| !v.is_null()) {
        let map = raw_agent_providers.as_object().ok_or("invalid_settings")?;
        let entry = map.get(agent).or_else(|| map.get(harness_id));
        if let Some(raw_entry) = entry.filter(|v| !v.is_null()) {
            let obj = raw_entry.as_object().ok_or("invalid_settings")?;
            let has_bindings = match obj.get("bindings") {
                None | Some(Value::Null) => false,
                Some(Value::Array(items)) => !items.is_empty(),
                Some(_) => return Err("invalid_settings"),
            };
            let official_disabled = obj
                .get("officialDisabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if has_bindings {
                return Err("unsupported_provider");
            }
            if official_disabled {
                return Err("agent_unavailable");
            }
        }
    }

    for key in ["modelProviders", "providers"] {
        if let Some(val) = root.get(key).filter(|v| !v.is_null()) {
            let non_empty = match val {
                Value::Array(items) => !items.is_empty(),
                Value::Object(map) => !map.is_empty(),
                _ => true,
            };
            if non_empty {
                return Err("unsupported_provider");
            }
        }
    }

    if let Some(entry) = root
        .get("agents")
        .and_then(Value::as_object)
        .and_then(|agents| agents.get(harness_id))
        .and_then(Value::as_object)
    {
        for &unsupported_key in UNSUPPORTED_AGENT_KEYS {
            if entry.get(unsupported_key).is_some_and(|v| !v.is_null()) {
                return Err("unsupported_agent_config");
            }
        }
    }

    Ok(())
}

fn resolve_effective_proxy(
    root: &serde_json::Map<String, Value>,
    agent: &str,
) -> Result<EffectiveProxy, &'static str> {
    // Settings persist per-instance proxies separately from the public
    // projection, whose URLs deliberately omit credentials.
    if let Some(networks) = root.get("agentNetworks").filter(|v| !v.is_null()) {
        let entries = networks.as_object().ok_or("invalid_proxy_config")?;
        if let Some(entry) = entries.get(agent) {
            if entry["mode"] == "direct" && entry.as_object().is_some_and(|obj| obj.len() == 1) {
                return Ok(EffectiveProxy::Direct);
            }
            return stored_proxy(entry, false);
        }
    }
    if let Some(raw_map) = root.get("agentProxies").filter(|v| !v.is_null()) {
        let map = raw_map.as_object().ok_or("invalid_proxy_config")?;
        if let Some(raw_agent_proxy) = map.get(agent).filter(|v| !v.is_null()) {
            match parse_agent_proxy_entry(raw_agent_proxy)? {
                Some(effective) => return Ok(effective),
                None => {} // "follow": fall through to global proxy
            }
        }
    }

    if let Some(global) = root.get("networkProxy").filter(|v| !v.is_null()) {
        return stored_proxy(global, true);
    }
    let Some(raw_global) = root.get("proxy").filter(|v| !v.is_null()) else {
        return Ok(EffectiveProxy::Environment);
    };
    parse_global_proxy_entry(raw_global)
}

fn stored_proxy(entry: &Value, global: bool) -> Result<EffectiveProxy, &'static str> {
    let (url, no_proxy) = crate::desktop::settings::agent_paths::proxy_for_launch(entry, global)?;
    let url = url.as_str().map_err(|_| "invalid_proxy_config")?.to_owned();
    Ok(EffectiveProxy::Custom { url, no_proxy })
}

fn parse_agent_proxy_entry(raw: &Value) -> Result<Option<EffectiveProxy>, &'static str> {
    let obj = raw.as_object().ok_or("invalid_proxy_config")?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("invalid_proxy_config")?;
    match mode {
        "follow" => Ok(None),
        "direct" | "off" => Ok(Some(EffectiveProxy::Direct)),
        "environment" => Ok(Some(EffectiveProxy::Environment)),
        "custom" => {
            let (url, no_proxy) = parse_custom_proxy_fields(obj)?;
            Ok(Some(EffectiveProxy::Custom { url, no_proxy }))
        }
        _ => Err("invalid_proxy_config"),
    }
}

fn parse_global_proxy_entry(raw: &Value) -> Result<EffectiveProxy, &'static str> {
    let obj = raw.as_object().ok_or("invalid_proxy_config")?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("invalid_proxy_config")?;
    match mode {
        "environment" => Ok(EffectiveProxy::Environment),
        "off" | "direct" => Ok(EffectiveProxy::Direct),
        "custom" => {
            let (url, no_proxy) = parse_custom_proxy_fields(obj)?;
            Ok(EffectiveProxy::Custom { url, no_proxy })
        }
        _ => Err("invalid_proxy_config"),
    }
}

fn parse_custom_proxy_fields(
    obj: &serde_json::Map<String, Value>,
) -> Result<(String, String), &'static str> {
    let raw_url = obj
        .get("url")
        .and_then(Value::as_str)
        .ok_or("invalid_proxy_config")?;
    let normalized_url = validate_and_normalize_proxy_url(raw_url)?;

    let raw_no_proxy = match obj.get("noProxy") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("invalid_proxy_config"),
    };
    if raw_no_proxy.len() > MAX_PROXY_URL_CHARS || raw_no_proxy.chars().any(char::is_control) {
        return Err("invalid_proxy_config");
    }

    Ok((normalized_url, raw_no_proxy.trim().to_string()))
}

/// Validates and normalizes a custom proxy URL matching `checkCustomProxyUrl` and
/// `normalizeCustomProxyUrl` in `src/shared/settings.ts`. Never echoes the URL in errors.
fn validate_and_normalize_proxy_url(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PROXY_URL_CHARS
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid_proxy_config");
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("invalid_proxy_config");
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if !matches!(
        scheme_lower.as_str(),
        "http" | "https" | "socks" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) {
        return Err("invalid_proxy_config");
    }

    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() || authority.contains(['/', '\\', '?', '#']) {
        return Err("invalid_proxy_config");
    }

    let host_port = match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            if userinfo.is_empty() || host.is_empty() {
                return Err("invalid_proxy_config");
            }
            if scheme_lower.starts_with("socks") {
                return Err("invalid_proxy_config");
            }
            host
        }
        None => authority,
    };

    if host_port.is_empty() || host_port.contains('@') {
        return Err("invalid_proxy_config");
    }
    validate_host_port(host_port)?;

    // Preserve raw authority (including optional HTTP/HTTPS credentials for the spawned process
    // env) while normalizing the scheme case and stripping at most one trailing slash.
    Ok(format!("{scheme_lower}://{authority}"))
}

fn validate_host_port(host_port: &str) -> Result<(), &'static str> {
    if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((ipv6, rest)) = after_open.split_once(']') else {
            return Err("invalid_proxy_config");
        };
        if ipv6.is_empty() || !ipv6.contains(':') {
            return Err("invalid_proxy_config");
        }
        if rest.is_empty() {
            return Ok(());
        }
        let Some(port_str) = rest.strip_prefix(':') else {
            return Err("invalid_proxy_config");
        };
        return validate_port_str(port_str);
    }

    match host_port.rsplit_once(':') {
        Some((host, port_str)) => {
            if host.is_empty() || host.contains(':') {
                return Err("invalid_proxy_config");
            }
            validate_port_str(port_str)
        }
        None => {
            if host_port.is_empty() {
                Err("invalid_proxy_config")
            } else {
                Ok(())
            }
        }
    }
}

fn validate_port_str(port_str: &str) -> Result<(), &'static str> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid_proxy_config");
    }
    let port: u16 = port_str.parse().map_err(|_| "invalid_proxy_config")?;
    if port == 0 {
        return Err("invalid_proxy_config");
    }
    Ok(())
}

fn is_proxy_var_name(name: &str) -> bool {
    PROXY_UPPER_NAMES
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
}

fn is_proxy_target_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("HTTP_PROXY")
        || name.eq_ignore_ascii_case("HTTPS_PROXY")
        || name.eq_ignore_ascii_case("ALL_PROXY")
}

fn merge_loopback_no_proxy(inputs: &[&str]) -> String {
    let mut entries: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        if !seen.insert(lower.clone()) {
            return;
        }
        if lower == "<local>" || LOOPBACK_NO_PROXY.contains(&lower.as_str()) {
            entries.push(lower);
        } else {
            entries.push(trimmed.to_string());
        }
    };

    for raw in inputs {
        for item in raw.split([',', ';', '\r', '\n']) {
            add(item);
        }
    }
    for &loopback in LOOPBACK_NO_PROXY {
        add(loopback);
    }
    entries.join(",")
}

fn apply_proxy_env(
    map: &mut BTreeMap<String, Option<String>>,
    proxy: &EffectiveProxy,
    is_windows: bool,
    process_env: Option<&BTreeMap<String, String>>,
) {
    match proxy {
        EffectiveProxy::Direct => {
            if let Some(env) = process_env
                && !is_windows
            {
                for key in env.keys() {
                    if is_proxy_var_name(key) {
                        remove_env_var(map, key, false);
                    }
                }
            }
            for &key in PROXY_UPPER_NAMES {
                remove_env_var(map, key, is_windows);
            }
            if !is_windows {
                for &key in PROXY_LOWER_NAMES {
                    remove_env_var(map, key, false);
                }
            }
        }
        EffectiveProxy::Custom { url, no_proxy } => {
            if let Some(env) = process_env
                && !is_windows
            {
                for key in env.keys() {
                    if is_proxy_var_name(key) {
                        remove_env_var(map, key, false);
                    }
                }
            }

            let merged_no_proxy = if no_proxy.is_empty() {
                merge_loopback_no_proxy(&[])
            } else {
                merge_loopback_no_proxy(&[no_proxy.as_str()])
            };
            let is_socks = url
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("socks"));

            set_env_var(map, "HTTP_PROXY", url.clone(), is_windows);
            set_env_var(map, "HTTPS_PROXY", url.clone(), is_windows);
            if is_socks {
                set_env_var(map, "ALL_PROXY", url.clone(), is_windows);
            } else {
                remove_env_var(map, "ALL_PROXY", is_windows);
            }
            set_env_var(map, "NO_PROXY", merged_no_proxy.clone(), is_windows);

            if !is_windows {
                set_env_var(map, "http_proxy", url.clone(), false);
                set_env_var(map, "https_proxy", url.clone(), false);
                if is_socks {
                    set_env_var(map, "all_proxy", url.clone(), false);
                } else {
                    remove_env_var(map, "all_proxy", false);
                }
                set_env_var(map, "no_proxy", merged_no_proxy, false);
            }
        }
        EffectiveProxy::Environment => {
            let Some(env) = process_env else {
                return;
            };
            let has_active_proxy = env
                .iter()
                .any(|(k, v)| is_proxy_target_name(k) && !v.trim().is_empty());

            if !is_windows {
                // Mirror HTTP/HTTPS proxy between upper and lower case, matching withBothProxyCases.
                for (upper, lower) in [("HTTPS_PROXY", "https_proxy"), ("HTTP_PROXY", "http_proxy")]
                {
                    let upper_val = env.get(upper).map(String::as_str);
                    let lower_val = env.get(lower).map(String::as_str);
                    let value = upper_val.or(lower_val);
                    if let Some(val) = value {
                        let trimmed = val.trim();
                        let is_socks = trimmed
                            .get(..5)
                            .is_some_and(|p| p.eq_ignore_ascii_case("socks"));
                        if !trimmed.is_empty() && !is_socks {
                            if upper_val.is_none() {
                                set_env_var(map, upper, val.to_string(), false);
                            }
                            if lower_val.is_none() {
                                set_env_var(map, lower, val.to_string(), false);
                            }
                        }
                    }
                }
            }

            if !has_active_proxy {
                return;
            }

            let mut existing_no_proxy: Vec<&str> = Vec::new();
            if let Some(v) = env.get("NO_PROXY").map(String::as_str)
                && !v.trim().is_empty()
            {
                existing_no_proxy.push(v);
            }
            if let Some(v) = env.get("no_proxy").map(String::as_str)
                && !v.trim().is_empty()
            {
                existing_no_proxy.push(v);
            }
            for (k, v) in env {
                if k != "NO_PROXY"
                    && k != "no_proxy"
                    && k.eq_ignore_ascii_case("NO_PROXY")
                    && !v.trim().is_empty()
                {
                    existing_no_proxy.push(v.as_str());
                }
            }

            let merged = merge_loopback_no_proxy(&existing_no_proxy);
            if !is_windows {
                for key in env.keys() {
                    if key.eq_ignore_ascii_case("NO_PROXY") {
                        remove_env_var(map, key, false);
                    }
                }
                set_env_var(map, "NO_PROXY", merged.clone(), false);
                set_env_var(map, "no_proxy", merged, false);
            } else {
                set_env_var(map, "NO_PROXY", merged, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-desktop-launch-env-test-{}-{}-{}",
                std::process::id(),
                label,
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn claude_config_isolated_from_the_inherited_account() {
        let dir = TempDir::new("claude");
        let raw = json!({"version":1,"agentRegistrationVersion":1,
            "agents":{"claude-code":{"enabled":true,"configDir":dir.path}}});
        let ctx = resolve_launch_context(&raw, "claude-code", cfg!(windows), None).unwrap();
        assert_eq!(
            ctx.env_map["CLAUDE_CONFIG_DIR"].as_deref(),
            dir.path.to_str()
        );
        for name in [
            "CLAUDECODE",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ] {
            assert_eq!(ctx.env_map[name], None);
        }
    }

    #[test]
    fn persisted_proxy_applies_per_instance_before_environment_or_global_defaults() {
        let mut raw = json!({
            "version":1, "agentRegistrationVersion":1,
            "agents":{"codex":{"enabled":true}},
            "networkProxy":{"url":"http://global.example:8123","noProxy":"","applyToBrowser":true},
            "agentNetworks":{"codex":{"url":"http://agent.example:8080","noProxy":"corp.test"}},
            "agentProxies":{"codex":{"mode":"environment"}}
        });
        let ctx = resolve_launch_context(&raw, "codex", true, None).unwrap();
        assert_eq!(
            ctx.env_map["HTTPS_PROXY"].as_deref(),
            Some("http://agent.example:8080")
        );
        assert!(
            ctx.env_map["NO_PROXY"]
                .as_deref()
                .unwrap()
                .contains("corp.test")
        );
        assert!(matches!(
            resolve_effective_proxy(raw.as_object().unwrap(), "codex~other"),
            Ok(EffectiveProxy::Custom { url, .. }) if url == "http://global.example:8123"
        ));
        raw["agentNetworks"]["codex"] = json!({"mode":"direct"});
        let ctx = resolve_launch_context(&raw, "codex", false, None).unwrap();
        for key in ["HTTP_PROXY", "https_proxy", "ALL_PROXY", "no_proxy"] {
            assert_eq!(ctx.env_map.get(key), Some(&None));
        }
        raw["agentNetworks"]["codex"] = json!({"sealedUrl":"invalid!","noProxy":""});
        assert!(resolve_launch_context(&raw, "codex", true, None).is_err());
        raw["agentNetworks"]["codex"] = json!({"url":"http://a:b@agent.test","noProxy":""});
        assert!(resolve_launch_context(&raw, "codex", true, None).is_err());
    }

    #[test]
    fn custom_and_direct_proxy_env_matches_ts_on_windows_and_posix() {
        let settings_custom = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "proxy": {
                "mode": "custom",
                "url": "HTTP://proxy.example.test:8080/",
                "noProxy": "corp.internal;10.0.0.1"
            },
            "agents": { "codex": { "enabled": true } }
        });

        let win = resolve_launch_context(&settings_custom, "codex", true, None)
            .expect("windows custom proxy ok")
            .env_map;
        assert_eq!(
            win.get("HTTP_PROXY"),
            Some(&Some("http://proxy.example.test:8080".to_string()))
        );
        assert_eq!(
            win.get("HTTPS_PROXY"),
            Some(&Some("http://proxy.example.test:8080".to_string()))
        );
        assert_eq!(win.get("ALL_PROXY"), Some(&None));
        assert_eq!(
            win.get("NO_PROXY"),
            Some(&Some(
                "corp.internal,10.0.0.1,localhost,127.0.0.1,::1".to_string()
            ))
        );
        // Never emit lowercase proxy keys alongside uppercase on Windows.
        assert!(!win.contains_key("http_proxy"));
        assert!(!win.contains_key("https_proxy"));
        assert!(!win.contains_key("all_proxy"));
        assert!(!win.contains_key("no_proxy"));

        let posix = resolve_launch_context(&settings_custom, "codex", false, None)
            .expect("posix custom proxy ok")
            .env_map;
        assert_eq!(
            posix.get("http_proxy"),
            Some(&Some("http://proxy.example.test:8080".to_string()))
        );
        assert_eq!(
            posix.get("https_proxy"),
            Some(&Some("http://proxy.example.test:8080".to_string()))
        );
        assert_eq!(posix.get("all_proxy"), Some(&None));
        assert_eq!(
            posix.get("no_proxy"),
            Some(&Some(
                "corp.internal,10.0.0.1,localhost,127.0.0.1,::1".to_string()
            ))
        );

        // SOCKS custom proxy sets ALL_PROXY as well.
        let settings_socks = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agentProxies": {
                "codex": {
                    "mode": "custom",
                    "url": "socks5://127.0.0.1:1080",
                    "noProxy": ""
                }
            },
            "agents": { "codex": { "enabled": true } }
        });
        let socks_win = resolve_launch_context(&settings_socks, "codex", true, None)
            .expect("socks custom proxy ok")
            .env_map;
        assert_eq!(
            socks_win.get("ALL_PROXY"),
            Some(&Some("socks5://127.0.0.1:1080".to_string()))
        );

        // Per-agent direct proxy overrides global custom proxy and strips all proxy vars.
        let settings_direct = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "proxy": {
                "mode": "custom",
                "url": "http://proxy.example.test:8080",
                "noProxy": ""
            },
            "agentProxies": {
                "codex": { "mode": "direct" }
            },
            "agents": { "codex": { "enabled": true } }
        });
        let mut proc_env = BTreeMap::new();
        proc_env.insert("Http_Proxy".to_string(), "http://ambient:3128".to_string());
        proc_env.insert("ELECTRON_RUN_AS_NODE".to_string(), "1".to_string());
        let direct_posix =
            resolve_launch_context(&settings_direct, "codex", false, Some(&proc_env))
                .expect("direct proxy ok")
                .env_map;
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "Http_Proxy",
            "ELECTRON_RUN_AS_NODE",
        ] {
            assert_eq!(direct_posix.get(key), Some(&None), "{key} must be removed");
        }

        // Global proxy mode "off" behaves as direct.
        let settings_off = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "proxy": { "mode": "off" },
            "agents": { "codex": { "enabled": true } }
        });
        let off_win = resolve_launch_context(&settings_off, "codex", true, None)
            .expect("global proxy off ok")
            .env_map;
        for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
            assert_eq!(off_win.get(key), Some(&None));
        }
    }

    #[test]
    fn environment_proxy_mode_merges_loopback_and_mirrors_posix_case() {
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "proxy": { "mode": "environment" },
            "agents": { "codex": { "enabled": true } }
        });
        let mut proc_env = BTreeMap::new();
        proc_env.insert(
            "https_proxy".to_string(),
            "http://127.0.0.1:7890".to_string(),
        );
        proc_env.insert("no_proxy".to_string(), "internal.test".to_string());

        let posix = resolve_launch_context(&settings, "codex", false, Some(&proc_env))
            .expect("posix env proxy ok")
            .env_map;
        assert_eq!(
            posix.get("HTTPS_PROXY"),
            Some(&Some("http://127.0.0.1:7890".to_string()))
        );
        assert_eq!(
            posix.get("NO_PROXY"),
            Some(&Some("internal.test,localhost,127.0.0.1,::1".to_string()))
        );
        assert_eq!(
            posix.get("no_proxy"),
            Some(&Some("internal.test,localhost,127.0.0.1,::1".to_string()))
        );
    }

    #[test]
    fn rejects_invalid_proxy_urls_and_socks_credentials() {
        for bad_proxy in [
            json!({ "mode": "unknown" }),
            json!({ "mode": "custom", "url": "", "noProxy": "" }),
            json!({ "mode": "custom", "url": "ftp://proxy:21", "noProxy": "" }),
            json!({ "mode": "custom", "url": "http://proxy:0", "noProxy": "" }),
            json!({ "mode": "custom", "url": "http://proxy:65536", "noProxy": "" }),
            json!({ "mode": "custom", "url": "http://proxy:8080/path", "noProxy": "" }),
            json!({ "mode": "custom", "url": "http://proxy:8080?x=1", "noProxy": "" }),
            json!({ "mode": "custom", "url": "socks5://alice:secret@127.0.0.1:1080", "noProxy": "" }),
            json!({ "mode": "custom", "url": "http://proxy:8080", "noProxy": "bad\nline" }),
        ] {
            let settings = json!({
                "version": 1,
                "agentRegistrationVersion": 1,
                "proxy": bad_proxy,
                "agents": { "codex": { "enabled": true } }
            });
            assert_eq!(
                environment(&settings, "codex"),
                Err("invalid_proxy_config"),
                "proxy {bad_proxy} must fail closed"
            );
        }
    }

    #[test]
    fn builds_isolation_env_for_added_agents_and_custom_config_dirs() {
        let tmp = TempDir::new("isolation");
        let dir_str = tmp.path.to_string_lossy().to_string();

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "codex": { "enabled": true, "configDir": dir_str },
                "antigravity": { "enabled": true },
                "codebuddy": { "enabled": true },
                "kiro": { "enabled": true },
                "trae": { "enabled": true },
                "muse": { "enabled": true },
                "vtcode": { "enabled": true }
            },
            "addedAgents": [
                { "id": "codex~work", "name": "Work Codex", "configDir": dir_str },
                { "id": "antigravity~work", "name": "Work Agy", "configDir": dir_str },
                { "id": "antigravity~shared", "name": "Shared Agy", "configDir": dir_str, "sharedConfig": true },
                { "id": "codebuddy~work", "name": "Work CB", "configDir": dir_str },
                { "id": "kiro~work", "name": "Work Kiro", "configDir": dir_str },
                { "id": "trae~work", "name": "Work Trae", "configDir": dir_str }
            ]
        });

        let codex_env = environment(&settings, "codex~work").expect("codex~work env ok");
        assert_eq!(codex_env.get("CODEX_HOME"), Some(&Some(dir_str.clone())));

        let empty_proc_env = BTreeMap::new();
        let agy_default_clean = resolve_launch_context(
            &settings,
            "antigravity",
            cfg!(windows),
            Some(&empty_proc_env),
        )
        .expect("agy default clean env ok")
        .env_map;
        assert!(agy_default_clean.is_empty());

        let mut dirty_agy_proc_env = BTreeMap::new();
        dirty_agy_proc_env.insert(
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(),
            "1".to_string(),
        );
        let agy_default_stripped = resolve_launch_context(
            &settings,
            "antigravity",
            cfg!(windows),
            Some(&dirty_agy_proc_env),
        )
        .expect("agy default strips ambient file token var")
        .env_map;
        assert_eq!(
            agy_default_stripped.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"),
            Some(&None)
        );

        let agy_added_env = environment(&settings, "antigravity~work").expect("agy~work env ok");
        assert_eq!(
            agy_added_env.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"),
            Some(&Some("1".to_string()))
        );
        assert_eq!(agy_added_env.get("GEMINI_API_KEY"), Some(&None));
        assert_eq!(agy_added_env.get("AGY_LLM_GATEWAY_URL"), Some(&None));

        assert_eq!(
            environment(&settings, "antigravity~shared"),
            Err("unsupported_shared_config")
        );

        let cb_env = environment(&settings, "codebuddy~work").expect("codebuddy~work env ok");
        assert_eq!(
            cb_env.get("CODEBUDDY_CONFIG_DIR"),
            Some(&Some(dir_str.clone()))
        );
        assert_eq!(
            cb_env.get("CODEBUDDY_CREDENTIALS_IN_MEMORY"),
            Some(&Some("1".to_string()))
        );

        let kiro_env = environment(&settings, "kiro~work").expect("kiro~work env ok");
        assert_eq!(kiro_env.get("KIRO_HOME"), Some(&Some(dir_str.clone())));
        assert_eq!(
            kiro_env.get("KIRO_TEST_DB_PATH"),
            Some(&Some(join_platform_path(
                &dir_str,
                &["data", "data.sqlite3"],
                cfg!(windows)
            )))
        );

        let trae_env = environment(&settings, "trae~work").expect("trae~work env ok");
        assert_eq!(trae_env.get("TRAE_HOME"), Some(&Some(dir_str.clone())));
        assert_eq!(
            trae_env.get("TRAECLI_HOME"),
            Some(&Some(join_platform_path(&dir_str, &["cli"], cfg!(windows))))
        );

        let muse_env = environment(&settings, "muse").expect("muse env ok");
        assert_eq!(
            muse_env.get("MUSE_EXPERIMENTAL_ACP"),
            Some(&Some("on".to_string()))
        );

        let vt_env = environment(&settings, "vtcode").expect("vtcode env ok");
        assert_eq!(vt_env.get("VT_ACP_ENABLED"), Some(&Some("1".to_string())));

        // Default antigravity rejects configDir; invalid/non-existent configDir fails closed.
        let bad_agy_dir = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "antigravity": { "enabled": true, "configDir": dir_str } }
        });
        assert_eq!(
            environment(&bad_agy_dir, "antigravity"),
            Err("unsupported_config_dir")
        );

        let missing_dir = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "addedAgents": [
                {
                    "id": "codex~missing",
                    "name": "Missing",
                    "configDir": tmp.path.join("does-not-exist").to_string_lossy()
                }
            ]
        });
        assert_eq!(
            environment(&missing_dir, "codex~missing"),
            Err("invalid_config_dir")
        );
    }
}
