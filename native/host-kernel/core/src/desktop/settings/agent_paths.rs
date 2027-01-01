//! Native Rust handlers for desktop agent proxy, local inventory check,
//! environment reload, and unsupported external runtime actions.
//!
//! Mirrors `handleAgentAction` in `native/desktop/preview/live-settings.ts` and
//! `AgentProxyProfiles` in `native/desktop/preview/live-network-preferences.ts`.
//! All operations stay local and non-blocking on the broker thread: no external
//! network requests or child processes are spawned here, credentials are sealed
//! before persistence and never returned in wire payloads, and actions that
//! require a live external agent runtime or remote API reject precisely.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use regex::Regex;
use reqwest::Url;
use serde_json::{Map, Value, json};

use crate::desktop::account::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, zero_bytes,
};
use crate::desktop::agents;
use crate::desktop::agents::catalog::{find_harness, harness_of, is_agent_id, is_retired_harness};

use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use super::{has_control_char, utf16_len};

const MAX_PROXY_URL_CHARS: usize = 4_096;
const MAX_NO_PROXY_CHARS: usize = 4_096;
const MAX_SEALED_ENVELOPE_BYTES: usize = 128 * 1024;
const DEFAULT_WIN_PATHEXT: &[&str] = &[".COM", ".EXE", ".BAT", ".CMD"];

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "agentSetProxy"
            | "agentReloadEnvironment"
            | "agentCheck"
            | "agentRetry"
            | "agentRefreshAccount"
            | "agentRefreshLimits"
    )
}

pub(super) fn service(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    service_with(profile, raw, snapshot, data, &SystemCredentialCipher)
}

fn service_with(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "agentSetProxy" => handle_agent_set_proxy(profile, raw, snapshot, obj, cipher),
        "agentCheck" => handle_agent_check(profile, raw, obj, cipher),
        "agentReloadEnvironment" => handle_agent_reload_environment(profile, raw, obj, cipher),
        "agentRetry" | "agentRefreshAccount" | "agentRefreshLimits" => {
            handle_external_agent_action(profile, raw, obj)
        }
        _ => Err("unsupported_op"),
    }
}

fn parse_target_agent_id(data: &Map<String, Value>) -> Result<&str, &'static str> {
    let agent_id = data
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
        return Err("invalid_request");
    }
    Ok(agent_id)
}

fn handle_agent_set_proxy(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = parse_target_agent_id(data)?;
    if data.len() != 3 || !data.contains_key("proxy") {
        return Err("invalid_request");
    }

    let mut overview_input = build_registered_agents_input(raw)?;
    // The supplied cipher already projected these entries below. Do not
    // decrypt them a second time using the process credential store.
    overview_input
        .as_object_mut()
        .ok_or(REQUEST_FAILED)?
        .remove("agentNetworks");
    let parsed_settings = agents::parse_settings(&overview_input).map_err(|_| REQUEST_FAILED)?;
    let registered = agents::registered_agents(&parsed_settings);
    if !registered.contains_key(agent_id) {
        return Err("agent_unavailable");
    }

    let proxy_obj = data
        .get("proxy")
        .and_then(Value::as_object)
        .ok_or("invalid_request")?;
    if proxy_obj.contains_key("action") {
        return Err("invalid_request");
    }

    let existing_networks = match raw.get("agentNetworks") {
        None => None,
        Some(Value::Object(map)) => Some(map),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let existing_entry = existing_networks.and_then(|map| map.get(agent_id));

    let next_entry = build_next_agent_proxy_entry(proxy_obj, existing_entry, cipher)?;
    let unchanged = match (existing_entry, &next_entry) {
        (None, None) => true,
        (Some(prev), Some(next)) => prev == next,
        _ => false,
    };

    if unchanged {
        let overview = build_overview_with_cipher(profile, raw, cipher, REQUEST_FAILED)?;
        return Ok((overview, None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let mut networks = match next_raw.get("agentNetworks") {
        None => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return Err(REQUEST_FAILED),
    };
    match next_entry {
        Some(entry) => {
            networks.insert(agent_id.to_owned(), entry);
        }
        None => {
            networks.remove(agent_id);
        }
    }
    if networks.is_empty() {
        next_raw.remove("agentNetworks");
    } else {
        next_raw.insert("agentNetworks".into(), Value::Object(networks));
    }

    let next_rev = next_snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_snap.insert("revision".into(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    let overview = build_overview_with_cipher(profile, &next_raw_val, cipher, REQUEST_FAILED)?;
    write_settings_json(profile, &next_raw_val)?;

    Ok((overview, Some((next_raw_val, Value::Object(next_snap)))))
}

fn build_next_agent_proxy_entry(
    proxy: &Map<String, Value>,
    existing_entry: Option<&Value>,
    cipher: &dyn CredentialCipher,
) -> Result<Option<Value>, &'static str> {
    let mode = proxy.get("mode").and_then(Value::as_str);

    if mode != Some("custom") {
        if !matches!(mode, Some("follow" | "direct")) {
            return Err("invalid_request");
        }
        if proxy.len() != 1 {
            return Err("unexpected_field");
        }
        return if mode == Some("direct") {
            Ok(Some(json!({ "mode": "direct" })))
        } else {
            Ok(None)
        };
    }

    for k in proxy.keys() {
        if !matches!(k.as_str(), "mode" | "url" | "noProxy" | "keepUrl") {
            return Err("unexpected_field");
        }
    }

    let no_proxy = proxy
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !check_no_proxy(no_proxy) {
        return Err("invalid_request");
    }

    let keep_url = match proxy.get("keepUrl") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err("invalid_request"),
    };

    let requested_url = proxy
        .get("url")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    enum StoredUrlField {
        Plain(String),
        Sealed(String),
    }

    let stored_field = if keep_url {
        let Some(stored) = existing_entry.and_then(Value::as_object) else {
            return Err("invalid_request");
        };
        if let Some(sealed_val) = stored.get("sealedUrl") {
            let sealed = sealed_val.as_str().ok_or(REQUEST_FAILED)?;
            let secret = unseal_proxy_url(sealed, cipher)?;
            let url_str = secret.as_str().map_err(|_| REQUEST_FAILED)?;
            let parsed = parse_proxy_url(url_str).ok_or(REQUEST_FAILED)?;
            if !parsed.authenticated || requested_url != parsed.endpoint {
                return Err("invalid_request");
            }
            StoredUrlField::Sealed(sealed.to_owned())
        } else {
            let Some(stored_url) = stored.get("url").and_then(Value::as_str) else {
                return Err("invalid_request");
            };
            let parsed = parse_proxy_url(stored_url).ok_or("invalid_request")?;
            if parsed.authenticated || requested_url != parsed.endpoint {
                return Err("invalid_request");
            }
            StoredUrlField::Plain(parsed.normalized_url)
        }
    } else {
        let parsed = parse_proxy_url(requested_url).ok_or("invalid_request")?;
        if parsed.authenticated {
            let sealed = seal_proxy_url(&parsed.normalized_url, cipher)?;
            StoredUrlField::Sealed(sealed)
        } else {
            StoredUrlField::Plain(parsed.normalized_url)
        }
    };

    let mut stored_obj = Map::new();
    match stored_field {
        StoredUrlField::Plain(url) => {
            stored_obj.insert("url".into(), Value::String(url));
        }
        StoredUrlField::Sealed(sealed) => {
            stored_obj.insert("sealedUrl".into(), Value::String(sealed));
        }
    }
    stored_obj.insert("noProxy".into(), Value::String(no_proxy.trim().to_owned()));
    Ok(Some(Value::Object(stored_obj)))
}

fn handle_agent_check(
    profile: &Path,
    raw: &Value,
    data: &Map<String, Value>,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() == 2 && data.contains_key("agentId") {
        let agent_id = parse_target_agent_id(data)?;
        let harness_id = harness_of(agent_id);
        if is_retired_harness(agent_id) || find_harness(harness_id).is_none() {
            return Err("invalid_request");
        }
        if agent_id.contains('~') {
            let overview_input = build_registered_agents_input(raw)?;
            let parsed =
                agents::parse_settings(&overview_input).map_err(|_| "agent_check_failed")?;
            if !parsed.added_agents.iter().any(|entry| entry.id == agent_id) {
                return Err("invalid_request");
            }
        }
    } else if data.len() != 1 {
        return Err("unexpected_field");
    }

    let overview = build_overview_with_cipher(profile, raw, cipher, "agent_check_failed")?;
    Ok((overview, None))
}

fn handle_agent_reload_environment(
    profile: &Path,
    raw: &Value,
    data: &Map<String, Value>,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }

    let mut overview = build_overview_with_cipher(profile, raw, cipher, "agent_check_failed")?;
    let env_info = build_environment_info();
    if let Some(obj) = overview.as_object_mut() {
        obj.insert("environment".into(), env_info);
    }
    Ok((overview, None))
}

fn handle_external_agent_action(
    profile: &Path,
    raw: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = parse_target_agent_id(data)?;
    if data.len() != 2 {
        return Err("unexpected_field");
    }

    let overview_input = build_registered_agents_input(raw)?;
    let parsed = agents::parse_settings(&overview_input).map_err(|_| REQUEST_FAILED)?;
    let registered = agents::registered_agents(&parsed);
    if !registered.contains_key(agent_id) || parsed.disabled_agents.contains(agent_id) {
        return Err("agent_unavailable");
    }

    let overview = agents::overview(profile, &overview_input).ok_or(REQUEST_FAILED)?;
    let agent_row = overview
        .get("agents")
        .and_then(Value::as_array)
        .and_then(|list| {
            list.iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(agent_id))
        })
        .ok_or("agent_unavailable")?;
    if agent_row.get("state").and_then(Value::as_str) == Some("missing") {
        return Err("agent_unavailable");
    }

    // Retrying a failed runtime process or probing live account/plan quota
    // requires spawning external CLIs or calling vendor APIs, which cannot run
    // synchronously on the settings broker path.
    Err("unsupported_op")
}

fn build_registered_agents_input(raw: &Value) -> Result<Value, &'static str> {
    let root = raw.as_object().ok_or(REQUEST_FAILED)?;
    let mut input = root.clone();
    input.remove("agentProxies");

    let mut entries = Map::new();
    entries.insert("codex".into(), json!({ "enabled": true }));
    entries.insert("antigravity".into(), json!({ "enabled": true }));

    if let Some(ids) = root.get("detected").and_then(Value::as_array) {
        for id in ids.iter().filter_map(Value::as_str) {
            if find_harness(id).is_some() {
                entries.insert(id.to_owned(), json!({ "enabled": true }));
            }
        }
    }

    if let Some(existing_agents) = root.get("agents").and_then(Value::as_object) {
        merge_agent_entries(&mut entries, existing_agents);
    }
    if let Some(overrides) = root.get("agentOverrides").and_then(Value::as_object) {
        merge_agent_entries(&mut entries, overrides);
    }
    if let Some(binaries) = root.get("agentBinaries").and_then(Value::as_object) {
        for (id, path) in binaries {
            let target = entries
                .entry(id.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(tmap) = target.as_object_mut() {
                tmap.insert("binaryPath".into(), path.clone());
            }
        }
    }

    input.insert("agents".into(), Value::Object(entries));
    Ok(Value::Object(input))
}

fn merge_agent_entries(target_map: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (id, entry) in source {
        let Some(fields) = entry.as_object() else {
            continue;
        };
        let target = target_map
            .entry(id.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(tmap) = target.as_object_mut() {
            for (k, v) in fields {
                tmap.insert(k.clone(), v.clone());
            }
        }
    }
}

fn build_overview_with_cipher(
    profile: &Path,
    raw: &Value,
    cipher: &dyn CredentialCipher,
    overview_err: &'static str,
) -> Result<Value, &'static str> {
    let projected_proxies = project_agent_networks(raw, cipher)?;
    let mut overview_input = build_registered_agents_input(raw)?;
    // The caller's cipher already projected these entries. Do not unseal
    // them again with the system cipher while building the base catalog.
    overview_input
        .as_object_mut()
        .ok_or(overview_err)?
        .remove("agentNetworks");
    let mut overview = agents::overview(profile, &overview_input).ok_or(overview_err)?;

    if let Some(list) = overview.get_mut("agents").and_then(Value::as_array_mut) {
        for entry in list {
            let Some(obj) = entry.as_object_mut() else {
                continue;
            };
            let proxy = obj
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| projected_proxies.get(id))
                .cloned()
                .unwrap_or_else(|| json!({ "mode": "follow" }));
            obj.insert("proxy".into(), proxy);
        }
    }

    Ok(overview)
}

fn project_agent_networks(
    raw: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<HashMap<String, Value>, &'static str> {
    let Some(stored_map) = raw.get("agentNetworks") else {
        return Ok(HashMap::new());
    };
    let obj = stored_map.as_object().ok_or(REQUEST_FAILED)?;
    let mut out = HashMap::with_capacity(obj.len());
    for (agent_id, entry) in obj {
        if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
            return Err(REQUEST_FAILED);
        }
        out.insert(agent_id.clone(), project_stored_agent_proxy(entry, cipher)?);
    }
    Ok(out)
}

pub(crate) fn agent_proxy_for_overview(stored: &Value) -> Result<Value, &'static str> {
    project_stored_agent_proxy(stored, &SystemCredentialCipher)
}

/// Private process settings only. Public overview payloads must use the
/// credential-free projection above, never the resolved endpoint.
pub(crate) fn proxy_for_launch(
    stored: &Value,
    global: bool,
) -> Result<(SecretBytes, String), &'static str> {
    resolve_stored_proxy(stored, global, &SystemCredentialCipher)
}

fn resolve_stored_proxy(
    stored: &Value,
    global: bool,
    cipher: &dyn CredentialCipher,
) -> Result<(SecretBytes, String), &'static str> {
    let obj = stored.as_object().ok_or("invalid_proxy_config")?;
    if obj.contains_key("url") == obj.contains_key("sealedUrl")
        || obj.keys().any(|k| match k.as_str() {
            "url" | "sealedUrl" | "noProxy" => false,
            "applyToBrowser" if global => !stored[k].is_boolean(),
            _ => true,
        })
    {
        return Err("invalid_proxy_config");
    }
    super::proxy::resolve_network_proxy_env_with(&json!({"networkProxy":stored}), cipher)?
        .ok_or("invalid_proxy_config")
}

fn project_stored_agent_proxy(
    stored: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<Value, &'static str> {
    let obj = stored.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("mode").and_then(Value::as_str) == Some("direct") && obj.len() == 1 {
        return Ok(json!({ "mode": "direct" }));
    }
    for k in obj.keys() {
        if !matches!(k.as_str(), "url" | "sealedUrl" | "noProxy") {
            return Err(REQUEST_FAILED);
        }
    }
    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    if !check_no_proxy(no_proxy) {
        return Err(REQUEST_FAILED);
    }

    let (endpoint, authenticated) = if let Some(sealed_val) = obj.get("sealedUrl") {
        if obj.contains_key("url") {
            return Err(REQUEST_FAILED);
        }
        let sealed = sealed_val.as_str().ok_or(REQUEST_FAILED)?;
        let secret = unseal_proxy_url(sealed, cipher)?;
        let url_str = secret.as_str().map_err(|_| REQUEST_FAILED)?;
        let parsed = parse_proxy_url(url_str).ok_or(REQUEST_FAILED)?;
        if !parsed.authenticated {
            return Err(REQUEST_FAILED);
        }
        (parsed.endpoint, true)
    } else {
        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        let parsed = parse_proxy_url(url).ok_or(REQUEST_FAILED)?;
        if parsed.authenticated {
            return Err(REQUEST_FAILED);
        }
        (parsed.endpoint, false)
    };

    Ok(json!({
        "mode": "custom",
        "url": endpoint,
        "noProxy": no_proxy.trim(),
        "authenticated": authenticated,
    }))
}

fn ensure_protected(cipher: &dyn CredentialCipher) -> Result<(), &'static str> {
    if cipher.plain_text() || !cipher.available() {
        return Err("operation_restricted");
    }
    Ok(())
}

fn seal_proxy_url(url: &str, cipher: &dyn CredentialCipher) -> Result<String, &'static str> {
    ensure_protected(cipher)?;
    let mut raw_bytes = url.as_bytes().to_vec();
    let encrypted = cipher.encrypt(&raw_bytes);
    zero_bytes(&mut raw_bytes);
    let protected = encrypted?;
    if protected.is_empty() || protected.len() > MAX_SEALED_ENVELOPE_BYTES {
        return Err(REQUEST_FAILED);
    }
    Ok(B64.encode(protected))
}

fn unseal_proxy_url(
    sealed: &str,
    cipher: &dyn CredentialCipher,
) -> Result<SecretBytes, &'static str> {
    if sealed.is_empty() || sealed.len() > MAX_SEALED_ENVELOPE_BYTES * 2 {
        return Err(REQUEST_FAILED);
    }
    let bytes = B64.decode(sealed).map_err(|_| REQUEST_FAILED)?;
    if bytes.is_empty() || bytes.len() > MAX_SEALED_ENVELOPE_BYTES || B64.encode(&bytes) != sealed {
        return Err(REQUEST_FAILED);
    }
    ensure_protected(cipher)?;
    let plain = cipher.decrypt(&bytes).map_err(|_| REQUEST_FAILED)?;
    Ok(SecretBytes::new(plain))
}

fn check_no_proxy(raw: &str) -> bool {
    if utf16_len(raw) > MAX_NO_PROXY_CHARS || has_control_char(raw) {
        return false;
    }
    static NO_PROXY_RE: OnceLock<Regex> = OnceLock::new();
    let re = NO_PROXY_RE.get_or_init(|| {
        Regex::new(r"^[\p{L}\p{M}\p{N}*._,\[\]: /%-]*$").expect("valid no_proxy regex")
    });
    re.is_match(raw)
}

struct ParsedProxyUrl {
    normalized_url: String,
    endpoint: String,
    authenticated: bool,
}

fn parse_proxy_url(raw: &str) -> Option<ParsedProxyUrl> {
    if utf16_len(raw) > MAX_PROXY_URL_CHARS || has_control_char(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains(['?', '#', '\\'])
    {
        return None;
    }
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    if scheme_raw.is_empty()
        || !scheme_raw.as_bytes()[0].is_ascii_alphabetic()
        || !scheme_raw.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "http" | "https" | "socks" | "socks4" | "socks5"
    ) {
        return None;
    }
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() || authority.contains('/') {
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str().filter(|h| !h.is_empty())?;
    if parsed.query().is_some()
        || parsed.fragment().is_some()
        || !(parsed.path().is_empty() || parsed.path() == "/")
    {
        return None;
    }
    if parsed.port() == Some(0) {
        return None;
    }
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let explicit_port = if let Some(after) = host_port.strip_prefix('[') {
        after.split_once("]:").map(|(_, p)| p)
    } else {
        host_port.rsplit_once(':').map(|(_, p)| p)
    };
    if let Some(p) = explicit_port
        && (p.is_empty()
            || !p.bytes().all(|b| b.is_ascii_digit())
            || p.parse::<u16>().ok() == Some(0))
    {
        return None;
    }

    let authenticated = !parsed.username().is_empty() || parsed.password().is_some();
    if authenticated && matches!(scheme.as_str(), "socks" | "socks4" | "socks5") {
        return None;
    }

    let default_port = match scheme.as_str() {
        "http" => Some(80u16),
        "https" => Some(443u16),
        _ => None,
    };
    let port_opt = parsed.port().filter(|p| default_port != Some(*p));
    let endpoint = match port_opt {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    let normalized_url = trimmed.strip_suffix('/').unwrap_or(trimmed).to_owned();
    Some(ParsedProxyUrl {
        normalized_url,
        endpoint,
        authenticated,
    })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn build_environment_info() -> Value {
    let path_var = std::env::var_os("PATH")
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pathext_var = std::env::var_os("PATHEXT").map(|v| v.to_string_lossy().into_owned());
    let npm_available = has_npm_in_env(&path_var, pathext_var.as_deref(), cfg!(windows));

    json!({
        "source": "inherited",
        "resolvedAt": now_ms(),
        "nodeVersion": Value::Null,
        "npmAvailable": npm_available,
        "warning": Value::Null,
    })
}

fn has_npm_in_env(path_var: &str, pathext_var: Option<&str>, is_windows: bool) -> bool {
    let sep = if is_windows { ';' } else { ':' };
    let exts: Vec<String> = if is_windows {
        let mut parsed: Vec<String> = pathext_var
            .unwrap_or("")
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.starts_with('.') {
                    s.to_ascii_lowercase()
                } else {
                    format!(".{}", s.to_ascii_lowercase())
                }
            })
            .collect();
        if parsed.is_empty() {
            parsed = DEFAULT_WIN_PATHEXT
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect();
        }
        parsed
    } else {
        Vec::new()
    };

    for raw_dir in path_var.split(sep) {
        let dir = raw_dir.trim().trim_matches('"');
        if dir.is_empty() {
            continue;
        }
        let base = PathBuf::from(dir);
        if is_windows {
            for ext in &exts {
                let candidate = base.join(format!("npm{ext}"));
                if fs::metadata(&candidate).is_ok_and(|meta| meta.is_file()) {
                    return true;
                }
            }
        } else {
            let candidate = base.join("npm");
            if is_executable_file(&candidate) {
                return true;
            }
        }
    }
    false
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
