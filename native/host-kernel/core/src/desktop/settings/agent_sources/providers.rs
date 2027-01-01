//! Model provider source listing, compatibility routing, and agent-provider
//! binding persistence for `agentAddSources` and `agentAdd`.

use std::collections::HashSet;
use std::path::Path;

use reqwest::Url;
use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{HARNESS_ORDER, find_harness};
use crate::desktop::agents::contains_secret_pattern;
use crate::desktop::jobs::storage;

use super::super::json_i64;
use super::super::persist::REQUEST_FAILED;

const PROVIDER_MAX_NAME_CHARS: usize = 128;
const MAX_PROVIDERS: usize = 128;
const PROTOCOLS: [&str; 4] = ["anthropic", "chat", "responses", "gemini"];
const PROVIDERS_PARTS: &[&str] = &["state", "providers.json"];
const BINDINGS_PARTS: &[&str] = &["state", "agent-providers.json"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SelectedSource {
    pub(super) id: String,
    pub(super) revision: u64,
}

pub(super) fn is_valid_provider_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'_' | b'-'))
}

pub(super) fn json_u64(value: &Value) -> Option<u64> {
    json_i64(value).and_then(|n| u64::try_from(n).ok())
}

pub(super) fn read_providers_list(profile: &Path) -> Result<Vec<Value>, &'static str> {
    let doc = match storage::read_safe_json(profile, PROVIDERS_PARTS, storage::MAX_JSON_BYTES) {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(Vec::new()),
        Err("operation_restricted") => return Err("operation_restricted"),
        Err(_) => return Err(REQUEST_FAILED),
    };
    let obj = doc.as_object().ok_or(REQUEST_FAILED)?;
    if json_i64(obj.get("version").ok_or(REQUEST_FAILED)?) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    if obj.get("partial") == Some(&Value::Bool(true)) {
        return Err(REQUEST_FAILED);
    }
    let arr = obj
        .get("providers")
        .and_then(Value::as_array)
        .filter(|rows| rows.len() <= MAX_PROVIDERS)
        .ok_or(REQUEST_FAILED)?;
    Ok(arr.clone())
}

pub(super) fn list_source_options(profile: &Path) -> Result<Value, &'static str> {
    let providers = read_providers_list(profile)?;
    let mut out = Vec::with_capacity(providers.len());
    for provider in &providers {
        let Some(id) = provider.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_provider_id(id) {
            continue;
        }
        let name =
            sanitize_provider_name(provider.get("name").and_then(Value::as_str).unwrap_or(""));
        let icon = provider
            .get("icon")
            .and_then(Value::as_str)
            .filter(|s| valid_icon(s))
            .map(|s| Value::String(s.to_owned()))
            .unwrap_or(Value::Null);
        let local = provider
            .get("isLocal")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| is_local_endpoints(&provider["endpoints"]));
        let models_arr = provider
            .get("models")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let enabled_count = models_arr
            .iter()
            .filter(|m| m.get("enabled") == Some(&Value::Bool(true)))
            .count();
        let models = if enabled_count > 0 {
            enabled_count
        } else {
            models_arr.len()
        };
        let problem = matches!(
            provider.pointer("/status/state").and_then(Value::as_str),
            Some("auth_error" | "unreachable")
        );
        let revision = provider.get("updatedAt").and_then(json_u64).unwrap_or(0);

        let mut routes = Map::new();
        for &harness in HARNESS_ORDER {
            if find_harness(harness).is_some_and(|spec| spec.supports_model_providers) {
                routes.insert(
                    harness.to_owned(),
                    Value::String(resolve_provider_route_kind(harness, provider, true).to_owned()),
                );
            }
        }

        out.push(json!({
            "id": id,
            "name": name,
            "icon": icon,
            "local": local,
            "models": models,
            "problem": problem,
            "revision": revision,
            "routes": Value::Object(routes),
        }));
    }
    Ok(Value::Array(out))
}

pub(super) fn validate_setup_sources(
    profile: &Path,
    harness: &str,
    raw_sources: &Value,
) -> Result<Vec<SelectedSource>, &'static str> {
    let items = raw_sources.as_array().ok_or("invalid_request")?;
    if items.is_empty() {
        return Err("invalid_request");
    }
    let providers = read_providers_list(profile)?;
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());

    for item in items {
        let obj = item.as_object().ok_or("invalid_request")?;
        if obj.len() != 2 {
            return Err("invalid_request");
        }
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_valid_provider_id(s))
            .ok_or("invalid_request")?;
        let revision = obj
            .get("revision")
            .and_then(json_u64)
            .ok_or("invalid_request")?;
        if !seen.insert(id.to_owned()) {
            return Err("invalid_request");
        }
        let provider = providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(id))
            .ok_or("conflict")?;
        let current_rev = provider.get("updatedAt").and_then(json_u64).unwrap_or(0);
        if current_rev != revision {
            return Err("conflict");
        }
        let route_kind = resolve_provider_route_kind(harness, provider, true);
        if route_kind == "unavailable" {
            return Err("operation_restricted");
        }
        out.push(SelectedSource {
            id: id.to_owned(),
            revision,
        });
    }
    Ok(out)
}

/// Applies selected model providers and/or `officialDisabled` to
/// `<profile>/state/agent-providers.json`. Returns `Ok(needs_bridge)` on
/// success or `Err("sources")` if provider revisions drifted or disk state
/// cannot be safely written.
pub(super) fn apply_agent_provider_setup(
    profile: &Path,
    agent_id: &str,
    harness: &str,
    sources: &[SelectedSource],
    disable_official: bool,
) -> Result<bool, &'static str> {
    if sources.is_empty() && !disable_official {
        return Ok(false);
    }

    let providers = read_providers_list(profile).map_err(|_| "sources")?;
    let mut needs_bridge = false;
    let mut matched_providers: Vec<&Value> = Vec::with_capacity(sources.len());

    for sel in sources {
        let provider = providers
            .iter()
            .find(|p| {
                p.get("id").and_then(Value::as_str) == Some(sel.id.as_str())
                    && p.get("updatedAt").and_then(json_u64).unwrap_or(0) == sel.revision
            })
            .ok_or("sources")?;
        let kind = resolve_provider_route_kind(harness, provider, true);
        if kind == "unavailable" {
            return Err("sources");
        }
        if kind == "convert" {
            needs_bridge = true;
        }
        matched_providers.push(provider);
    }

    let mut assignments =
        match storage::read_safe_json(profile, BINDINGS_PARTS, storage::MAX_JSON_BYTES) {
            Ok(Some(v)) => v,
            Ok(None) => json!({ "version": 1, "agents": {}, "legacyMigrated": true }),
            Err(_) => return Err("sources"),
        };
    if json_i64(&assignments["version"]) != Some(1) || !assignments["agents"].is_object() {
        return Err("sources");
    }

    let mut cfg = assignments["agents"]
        .get(agent_id)
        .cloned()
        .unwrap_or_else(|| json!({ "bindings": [] }));
    if !cfg.is_object() {
        return Err("sources");
    }
    if !cfg["bindings"].is_array() {
        cfg["bindings"] = json!([]);
    }

    if !sources.is_empty() {
        let prev_bindings = cfg["bindings"].as_array().cloned().unwrap_or_default();
        let mut next_bindings = Vec::with_capacity(matched_providers.len());
        for provider in &matched_providers {
            let pid = provider["id"].as_str().ok_or("sources")?;
            let prev = prev_bindings
                .iter()
                .find(|b| b.get("providerId").and_then(Value::as_str) == Some(pid));
            let mut binding = prev
                .cloned()
                .unwrap_or_else(|| json!({ "providerId": pid }));
            if binding.get("mainModel").and_then(Value::as_str).is_none()
                && let Some(model) = preferred_model(provider)
            {
                binding["mainModel"] = json!(model);
            }
            next_bindings.push(binding);
        }
        cfg["bindings"] = Value::Array(next_bindings);

        let selected_ids: HashSet<&str> = sources.iter().map(|s| s.id.as_str()).collect();
        if cfg["defaultSelection"]["kind"] == "provider"
            && cfg["defaultSelection"]["providerId"]
                .as_str()
                .is_none_or(|pid| !selected_ids.contains(pid))
            && let Some(obj) = cfg.as_object_mut()
        {
            obj.remove("defaultSelection");
        }
    }

    if disable_official {
        cfg["officialDisabled"] = Value::Bool(true);
        if cfg["defaultSelection"]["kind"] == "official"
            && let Some(obj) = cfg.as_object_mut()
        {
            obj.remove("defaultSelection");
        }
        if cfg.get("defaultSelection").is_none_or(Value::is_null)
            && let Some(first_pid) =
                cfg["bindings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find_map(|b| {
                        let pid = b.get("providerId").and_then(Value::as_str)?;
                        let p = providers
                            .iter()
                            .find(|row| row.get("id").and_then(Value::as_str) == Some(pid))?;
                        let convert = b.get("convert") != Some(&Value::Bool(false));
                        (p.get("disabled") != Some(&Value::Bool(true))
                            && preferred_model(p).is_some()
                            && resolve_provider_route_kind(harness, p, convert) != "unavailable")
                            .then_some(pid.to_owned())
                    })
        {
            cfg["defaultSelection"] = json!({
                "kind": "provider",
                "providerId": first_pid,
            });
        }
    }

    assignments["agents"][agent_id] = cfg;
    storage::write_compact_json_atomic(profile, BINDINGS_PARTS, &assignments)
        .map_err(|_| "sources")?;
    Ok(needs_bridge)
}

fn sanitize_provider_name(raw: &str) -> String {
    let cleaned = if contains_secret_pattern(raw) {
        "[redacted]".to_owned()
    } else {
        raw.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    cleaned.chars().take(PROVIDER_MAX_NAME_CHARS).collect()
}

fn valid_icon(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn parse_endpoint(value: &Value) -> Option<Url> {
    let raw = value.as_str()?.trim();
    if raw.is_empty()
        || raw.encode_utf16().count() > 2048
        || raw.chars().any(char::is_control)
        || raw.contains(['?', '#', '\\'])
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        return None;
    }
    Some(url)
}

fn is_local_endpoints(endpoints: &Value) -> bool {
    let configured: Vec<&str> = PROTOCOLS
        .into_iter()
        .filter(|k| endpoints[*k].is_string())
        .collect();
    !configured.is_empty()
        && configured.iter().all(|k| {
            parse_endpoint(&endpoints[*k]).is_some_and(|url| {
                let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
                host == "localhost"
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
        })
}

fn preferred_model(provider: &Value) -> Option<&str> {
    let models = provider.get("models").and_then(Value::as_array)?;
    let mut enabled = models.iter().filter(|m| {
        m.get("enabled") == Some(&Value::Bool(true))
            && m.get("missingUpstream") != Some(&Value::Bool(true))
    });
    enabled
        .clone()
        .find(|m| m.get("recommended") == Some(&Value::Bool(true)))
        .or_else(|| enabled.next())
        .and_then(|m| m.get("id").and_then(Value::as_str))
}

/// Supported provider protocols per harness matching `desktop/providers/bindings.rs`.
fn harness_protocols(harness: &str) -> &'static [&'static str] {
    match harness {
        "claude-code" => &["anthropic"],
        "codex" | "muse" => &["responses"],
        "opencode" | "pi" | "kilo" => &["anthropic", "chat", "responses"],
        "deepseek" | "fast-agent" | "codewhale" | "mistral-vibe" | "zcode" | "copilot" | "grok" => {
            &["chat", "responses", "anthropic"]
        }
        "gemini" => &["gemini"],
        "goose" | "junie" | "vtcode" | "qoder" | "qoder-cn" | "dimcode" | "kimchi" | "trae"
        | "cline" | "qwen" => &["chat", "responses", "anthropic", "gemini"],
        "deepagents" => &["anthropic", "responses"],
        "poolside" | "dirac" | "sigit" | "glm" | "minion" | "crow-cli" => &["chat"],
        "codebuddy" | "hermes" => &["chat", "responses"],
        "omp" | "minimax" | "kimi" => &["anthropic", "chat", "responses", "gemini"],
        "antigravity" => &["gemini", "chat"],
        "stakpak" => &["anthropic", "chat"],
        "droid" => &["anthropic", "responses", "chat"],
        _ => &[],
    }
}

fn carries_direct(harness: &str, proto: &str, provider: &Value) -> bool {
    if harness == "glm" {
        return false;
    }
    let Some(url) = parse_endpoint(&provider["endpoints"][proto]) else {
        return false;
    };
    if harness == "antigravity"
        && ((url.scheme() != "https"
            && !is_local_endpoints(&json!({ (proto): provider["endpoints"][proto] })))
            || (proto == "chat" && !url.path().trim_end_matches('/').ends_with("/v1")))
    {
        return false;
    }
    if proto == "gemini"
        && matches!(
            harness,
            "antigravity" | "goose" | "dimcode" | "qwen" | "kimi"
        )
        && url
            .path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .is_some_and(|s| {
                s.starts_with('v')
                    && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                    && s != "v1beta"
            })
    {
        return false;
    }
    if proto != "gemini" && provider["authKind"] != "none" {
        let is_x_api_key = provider["authKind"] == "x-api-key";
        if matches!(
            harness,
            "goose" | "fast-agent" | "codewhale" | "vtcode" | "trae" | "stakpak" | "minimax"
        ) && is_x_api_key != (proto == "anthropic")
        {
            return false;
        }
        if matches!(
            harness,
            "poolside"
                | "dirac"
                | "sigit"
                | "deepagents"
                | "muse"
                | "hermes"
                | "minion"
                | "crow-cli"
        ) && is_x_api_key
        {
            return false;
        }
        if matches!(harness, "mistral-vibe" | "dimcode") && proto == "anthropic" && !is_x_api_key {
            return false;
        }
        if harness == "droid" && proto != "anthropic" && is_x_api_key {
            return false;
        }
    }
    if let Some(headers) = provider["headers"]
        .as_object()
        .filter(|hdr| !hdr.is_empty())
    {
        if matches!(
            harness,
            "vtcode"
                | "qoder"
                | "qoder-cn"
                | "stakpak"
                | "poolside"
                | "dirac"
                | "sigit"
                | "deepagents"
                | "trae"
                | "minion"
                | "crow-cli"
        ) || (harness == "goose" && matches!(proto, "anthropic" | "gemini"))
        {
            return false;
        }
        for (key, value) in headers {
            let Some(val) = value.as_str() else {
                return false;
            };
            if (harness == "goose" && val.contains(','))
                || (harness == "qwen" && val.contains('$'))
                || (matches!(harness, "droid" | "hermes" | "junie") && val.contains("${"))
                || (harness == "copilot" && key.eq_ignore_ascii_case("x-api-key"))
                || val.contains(['\r', '\n'])
            {
                return false;
            }
        }
    }
    true
}

pub(super) fn resolve_provider_route_kind(
    harness: &str,
    provider: &Value,
    convert: bool,
) -> &'static str {
    let supported = harness_protocols(harness);
    let status = &provider["status"]["protocols"];
    let any_ok = PROTOCOLS
        .iter()
        .any(|k| provider["endpoints"][*k].is_string() && status[*k]["status"] == "ok");
    let available = |k: &str| {
        provider["endpoints"][k].is_string()
            && (!any_ok || !matches!(status[k]["status"].as_str(), Some("error" | "unsupported")))
    };

    for &k in supported {
        if available(k) && carries_direct(harness, k, provider) {
            return "direct";
        }
    }
    if !PROTOCOLS.iter().any(|k| available(k)) {
        return "unavailable";
    }
    if supported.is_empty() || matches!(harness, "opencode" | "pi" | "deepseek") {
        return "unavailable";
    }
    let shared = supported.iter().copied().find(|k| available(k));
    if !convert && shared.is_none() {
        "unavailable"
    } else {
        "convert"
    }
}
