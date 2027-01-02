//! Untrusted profile state readers (`state/agents.json`, `state/agent-options.json`,
//! `state/agent-providers.json`, `state/agent-updates.json`) and credential/text sanitization.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::catalog::{
    MAX_PINNED_MODELS, find_harness, harness_of, is_agent_id, is_full_access_mode, is_start_mode,
    is_unrestricted_sandbox_mode, is_valid_agy_model_id, mode_look,
};

const MAX_STATE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ENTRY_ID_CHARS: usize = 256;
const MAX_LEVELS: usize = 200;
const MAX_PROXY_URL_CHARS: usize = 4096;
const MAX_PROVIDERS: usize = 128;
const MAX_PROVIDER_MODELS: usize = 500;
const PROVIDER_MODEL_PREFIX: &str = "kettu-provider:";
const PROVIDER_PROTOCOLS: [&str; 4] = ["anthropic", "chat", "responses", "gemini"];

#[derive(Clone, Debug)]
pub(crate) struct CachedAccount {
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) email: Option<String>,
    pub(crate) tier: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedLimit {
    pub(crate) window: String,
    pub(crate) label: String,
    pub(crate) used_percent: Option<f64>,
    pub(crate) resets_at: Option<i64>,
    pub(crate) state: String,
    pub(crate) observed_at: i64,
    pub(crate) extra_usage: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CachedAgentRecord {
    pub(crate) account: Option<CachedAccount>,
    pub(crate) limits: Vec<CachedLimit>,
    pub(crate) init_version: Option<String>,
    pub(crate) reports_limits: bool,
    pub(crate) can_list_sessions: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct OptionChoice {
    pub(crate) value: String,
    pub(crate) name: String,
    pub(crate) shown_as: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ConfigOption {
    pub(crate) id: String,
    pub(crate) category: String,
    pub(crate) value: String,
    pub(crate) choices: Vec<OptionChoice>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CachedAgentOptions {
    pub(crate) config: Vec<ConfigOption>,
    pub(crate) levels: HashMap<String, ConfigOption>,
    no_levels: HashSet<String>,
    pub(crate) remembered: HashMap<String, String>,
    pub(crate) defaults: Option<HashMap<String, HashMap<String, String>>>,
    pub(crate) provisional: bool,
    pub(crate) pinned: Vec<String>,
}

impl CachedAgentOptions {
    pub(super) fn restore_provider_model(
        &self,
        agent: &mut Value,
        provider: Option<&CachedAgentProviderConfig>,
    ) {
        let key = find_unique_select_option(&self.config, "model").map_or("model", |v| &v.id);
        let Some(model) = self.remembered.get(key) else {
            return;
        };
        let Some((id, _)) = model
            .strip_prefix(PROVIDER_MODEL_PREFIX)
            .and_then(|v| v.split_once('/'))
        else {
            return;
        };
        // A provider without a pinned model can reuse its last choice.
        match provider.and_then(|p| p.default_selection.as_ref()) {
            None => {}
            Some(CachedDefaultSelection::Provider {
                provider_id,
                model: None,
            }) if provider_id == id => {}
            Some(_) => return,
        }
        if agent["state"] != "unavailable"
            && agent["models"]
                .as_array()
                .is_some_and(|choices| choices.iter().any(|choice| choice["id"] == *model))
        {
            agent["model"] = json!(model);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedProviderBinding {
    pub(crate) provider_id: String,
    pub(crate) main_model: Option<String>,
    pub(crate) convert: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CachedDefaultSelection {
    Official,
    Provider {
        provider_id: String,
        model: Option<String>,
    },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CachedAgentProviderConfig {
    pub(crate) official_disabled: bool,
    pub(crate) has_bindings: bool,
    pub(crate) bindings: Vec<CachedProviderBinding>,
    pub(crate) default_selection: Option<CachedDefaultSelection>,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedProviderModel {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) enabled: bool,
    pub(crate) recommended: bool,
    pub(crate) missing_upstream: bool,
    pub(crate) protocols: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedProviderRecord {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) disabled: bool,
    pub(crate) models_picked: bool,
    pub(crate) endpoints: HashMap<String, String>,
    pub(crate) models: Vec<CachedProviderModel>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CachedAgentUpdate {
    pub(crate) checked_at: Option<i64>,
    pub(crate) latest_adapter: Option<String>,
    pub(crate) latest_cli: Option<String>,
    pub(crate) cli_version: Option<String>,
    pub(crate) skipped: bool,
    pub(crate) ran: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ProfileCache {
    pub(crate) agents: HashMap<String, CachedAgentRecord>,
    pub(crate) options: HashMap<String, CachedAgentOptions>,
    pub(crate) providers: HashMap<String, CachedAgentProviderConfig>,
    pub(crate) provider_records: HashMap<String, CachedProviderRecord>,
    pub(crate) updates: HashMap<String, CachedAgentUpdate>,
    /// True when `agents.json` or `agent-options.json` existed on disk but was corrupt/unreadable.
    pub(crate) cache_corrupt: bool,
}

enum ReadOutcome {
    Missing,
    Loaded(Value),
    Invalid,
}

fn read_state_json(profile: &Path, filename: &str) -> ReadOutcome {
    match crate::desktop::jobs::storage::read_safe_json(
        profile,
        &["state", filename],
        MAX_STATE_FILE_BYTES,
    ) {
        Ok(Some(value)) => ReadOutcome::Loaded(value),
        Ok(None) => ReadOutcome::Missing,
        Err(_) => ReadOutcome::Invalid,
    }
}

/// A native probe can supply the first model list before a compatibility
/// worker has ever populated agent-options.json.
pub fn remember_model(
    profile: &Path,
    agent: &str,
    model: &str,
    selection: &Value,
) -> Result<bool, &'static str> {
    use crate::desktop::jobs::storage::{now_ms, read_safe_json, write_compact_json_atomic};

    if !is_agent_id(agent) || !valid_id(model) {
        return Err("invalid_request");
    }
    let path = ["state", "agent-options.json"];
    let mut doc = read_safe_json(profile, &path, MAX_STATE_FILE_BYTES)?
        .unwrap_or_else(|| json!({"version":1,"agents":{}}));
    if doc["version"] != 1 {
        return Err("request_failed");
    }
    let entry = doc["agents"]
        .as_object_mut()
        .ok_or("request_failed")?
        .entry(agent)
        .or_insert_with(|| {
            json!({"agentId":agent,"config":[],"remembered":{},"levels":{},
            "provisional":true,"observedAt":now_ms()})
        });
    let config = entry["config"].as_array_mut().ok_or("request_failed")?;
    let mut options = config
        .iter()
        .filter(|item| item["category"] == "model" && item["type"] == "select");
    let current = options.next();
    if options.next().is_some() {
        return Err("operation_restricted");
    }
    let key = current
        .map_or(Some("model"), |item| item["id"].as_str())
        .filter(|id| valid_id(id) && !is_prototype_key(id))
        .ok_or("request_failed")?
        .to_owned();
    let listed = current
        .and_then(|item| item["choices"].as_array())
        .is_some_and(|list| list.iter().any(|choice| choice["value"] == model));
    let choices = selection["models"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let offered = selection["id"] == agent && choices.iter().any(|choice| choice["id"] == model);
    if !listed && !offered {
        return Err("invalid_model");
    }
    // Provider models must always come from current, enabled bindings.
    // User-defined models are projected separately from the settings.
    let official = &choices[..(selection["customModelStart"]
        .as_u64()
        .map_or(choices.len(), |n| n as usize))
    .min(choices.len())];
    let mut learned = false;
    if !listed
        && !model.starts_with(PROVIDER_MODEL_PREFIX)
        && (current.is_none() || official.iter().any(|choice| choice["id"] == model))
    {
        let wire_choice = |choice: &Value| {
            let id = choice["id"]
                .as_str()
                .filter(|id| valid_id(id) && !id.starts_with(PROVIDER_MODEL_PREFIX))?;
            let name = choice["name"]
                .as_str()
                .filter(|s| valid_id(s))
                .unwrap_or(id);
            Some(json!({"value":id,"name":name}))
        };
        if let Some(item) = config.iter_mut().find(|item| item["id"] == key) {
            if item["category"] != "model" || item["type"] != "select" {
                return Err("operation_restricted");
            }
            let picked = official
                .iter()
                .find(|item| item["id"] == model)
                .and_then(wire_choice)
                .ok_or("invalid_model")?;
            item["choices"]
                .as_array_mut()
                .ok_or("request_failed")?
                .push(picked);
        } else {
            let models = official.iter().filter_map(wire_choice).collect::<Vec<_>>();
            config.push(
                json!({"id":key,"name":"Model","category":"model","type":"select",
                "value":model,"choices":models}),
            );
        }
        learned = true;
    }
    let remembered = entry
        .as_object_mut()
        .ok_or("request_failed")?
        .entry("remembered")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("request_failed")?;
    if !learned && remembered.get(&key).and_then(Value::as_str) == Some(model) {
        return Ok(false);
    }
    remembered.insert(key, json!(model));
    write_compact_json_atomic(profile, &path, &doc)?;
    Ok(true)
}

/// Loads profile state files with fail-closed behavior for `state/agent-providers.json`
/// and `state/providers.json`.
pub(crate) fn load_profile_cache(profile: &Path) -> Result<ProfileCache, &'static str> {
    let mut cache = ProfileCache::default();

    // `agent-providers.json` controls `officialDisabled` and custom provider defaults:
    // fail closed rather than guessing when corrupt or unreadable.
    match read_state_json(profile, "agent-providers.json") {
        ReadOutcome::Missing => {}
        ReadOutcome::Invalid => return Err("invalid_provider_state"),
        ReadOutcome::Loaded(val) => {
            cache.providers = parse_agent_providers_file(&val).ok_or("invalid_provider_state")?;
        }
    }

    // `providers.json` defines credential-free provider metadata and offered models:
    // fail closed if corrupt, unreadable, or marked partial.
    match read_state_json(profile, "providers.json") {
        ReadOutcome::Missing => {}
        ReadOutcome::Invalid => return Err("invalid_provider_state"),
        ReadOutcome::Loaded(val) => {
            cache.provider_records = parse_providers_file(&val).ok_or("invalid_provider_state")?;
        }
    }

    match read_state_json(profile, "agents.json") {
        ReadOutcome::Missing => {}
        ReadOutcome::Invalid => cache.cache_corrupt = true,
        ReadOutcome::Loaded(val) => match parse_agents_file(&val) {
            Some(map) => cache.agents = map,
            None => cache.cache_corrupt = true,
        },
    }

    match read_state_json(profile, "agent-options.json") {
        ReadOutcome::Missing => {}
        ReadOutcome::Invalid => cache.cache_corrupt = true,
        ReadOutcome::Loaded(val) => match parse_agent_options_file(&val) {
            Some(map) => cache.options = map,
            None => cache.cache_corrupt = true,
        },
    }

    if let ReadOutcome::Loaded(val) = read_state_json(profile, "agent-updates.json")
        && let Some(map) = parse_agent_updates_file(&val)
    {
        cache.updates = map;
    }

    Ok(cache)
}

fn is_valid_provider_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

fn is_valid_provider_model_id(value: &str) -> bool {
    valid_id(value)
        && !value.chars().any(char::is_whitespace)
        && !value.starts_with(PROVIDER_MODEL_PREFIX)
        && !value.contains("://")
}

fn is_valid_provider_endpoint(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(char::is_control)
        || trimmed.contains(['?', '#', '\\'])
    {
        return false;
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace)
    {
        return false;
    }
    true
}

fn parse_agent_providers_file(root: &Value) -> Option<HashMap<String, CachedAgentProviderConfig>> {
    let obj = root.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let agents = obj.get("agents")?.as_object()?;
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let entry = raw.as_object()?;
        let official_disabled = match entry.get("officialDisabled") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return None,
        };
        let raw_bindings = entry.get("bindings")?.as_array()?;
        if raw_bindings.len() > MAX_PROVIDERS {
            return None;
        }
        let mut bindings = Vec::new();
        let mut seen_providers = HashSet::new();
        for item in raw_bindings {
            let bobj = item.as_object()?;
            let provider_id = bobj.get("providerId")?.as_str()?;
            if !is_valid_provider_id(provider_id) {
                return None;
            }
            let convert = match bobj.get("convert") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return None,
            };
            let main_model = match bobj.get("mainModel") {
                None | Some(Value::Null) => None,
                Some(Value::String(raw_model)) => {
                    let trimmed = raw_model.trim();
                    if trimmed.is_empty() {
                        None
                    } else if is_valid_provider_model_id(trimmed) {
                        Some(trimmed.to_string())
                    } else {
                        None
                    }
                }
                Some(_) => return None,
            };
            if seen_providers.insert(provider_id.to_string()) {
                bindings.push(CachedProviderBinding {
                    provider_id: provider_id.to_string(),
                    main_model,
                    convert,
                });
            }
        }
        let default_selection = match entry.get("defaultSelection") {
            None | Some(Value::Null) => None,
            Some(raw_default) => {
                let dobj = raw_default.as_object()?;
                match dobj.get("kind").and_then(Value::as_str)? {
                    "official" => Some(CachedDefaultSelection::Official),
                    "provider" => {
                        let provider_id = dobj.get("providerId")?.as_str()?;
                        if !is_valid_provider_id(provider_id) {
                            return None;
                        }
                        let model = match dobj.get("model") {
                            None | Some(Value::Null) => None,
                            Some(Value::String(raw_model)) => {
                                let trimmed = raw_model.trim();
                                if trimmed.is_empty() {
                                    None
                                } else if is_valid_provider_model_id(trimmed) {
                                    Some(trimmed.to_string())
                                } else {
                                    return None;
                                }
                            }
                            Some(_) => return None,
                        };
                        Some(CachedDefaultSelection::Provider {
                            provider_id: provider_id.to_string(),
                            model,
                        })
                    }
                    _ => return None,
                }
            }
        };
        let has_bindings = !bindings.is_empty();
        out.insert(
            id.clone(),
            CachedAgentProviderConfig {
                official_disabled,
                has_bindings,
                bindings,
                default_selection,
            },
        );
    }
    Some(out)
}

fn parse_providers_file(root: &Value) -> Option<HashMap<String, CachedProviderRecord>> {
    let obj = root.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    if obj.get("partial").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let list = obj.get("providers")?.as_array()?;
    if list.len() > MAX_PROVIDERS {
        return None;
    }
    let mut out = HashMap::new();
    for raw in list {
        let pobj = raw.as_object()?;
        let id = pobj.get("id")?.as_str()?;
        if !is_valid_provider_id(id) || out.contains_key(id) {
            return None;
        }
        let disabled = match pobj.get("disabled") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return None,
        };
        let models_picked = match pobj.get("modelsPicked") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return None,
        };
        let raw_endpoints = pobj.get("endpoints")?.as_object()?;
        let mut endpoints = HashMap::new();
        for (proto, url_val) in raw_endpoints {
            if !PROVIDER_PROTOCOLS.contains(&proto.as_str()) {
                continue;
            }
            match url_val {
                Value::Null => {}
                Value::String(url) => {
                    let trimmed = url.trim();
                    if !trimmed.is_empty() {
                        if !is_valid_provider_endpoint(trimmed) {
                            return None;
                        }
                        endpoints.insert(proto.clone(), trimmed.to_string());
                    }
                }
                _ => return None,
            }
        }
        let raw_models = pobj.get("models")?.as_array()?;
        let mut models = Vec::new();
        let mut seen_models = HashSet::new();
        for item in raw_models.iter().take(MAX_PROVIDER_MODELS) {
            let Some(mobj) = item.as_object() else {
                continue;
            };
            let Some(mid) = mobj
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| is_valid_provider_model_id(s))
            else {
                continue;
            };
            if !seen_models.insert(mid.to_string()) {
                continue;
            }
            let name = mobj
                .get("name")
                .and_then(Value::as_str)
                .and_then(|s| safe_text(s, 128))
                .filter(|s| !s.contains("://"))
                .unwrap_or_else(|| mid.to_string());
            let enabled = mobj
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let recommended = mobj
                .get("recommended")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let missing_upstream = mobj
                .get("missingUpstream")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let protocols = mobj
                .get("protocols")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .filter(|p| PROVIDER_PROTOCOLS.contains(p))
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            models.push(CachedProviderModel {
                id: mid.to_string(),
                name,
                enabled,
                recommended,
                missing_upstream,
                protocols,
            });
        }
        let name = pobj
            .get("name")
            .and_then(Value::as_str)
            .and_then(|s| safe_text(s, 128))
            .filter(|s| !s.contains("://"))
            .unwrap_or_else(|| id.to_string());
        out.insert(
            id.to_string(),
            CachedProviderRecord {
                id: id.to_string(),
                name,
                disabled,
                models_picked,
                endpoints,
                models,
            },
        );
    }
    Some(out)
}

fn parse_agents_file(root: &Value) -> Option<HashMap<String, CachedAgentRecord>> {
    let obj = root.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let agents = obj.get("agents")?.as_object()?;
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let account = entry.get("account").and_then(parse_account);
        let limits = entry
            .get("limits")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_limit).collect::<Vec<_>>())
            .unwrap_or_default();
        let (init_version, reports_limits, can_list_sessions) = entry
            .get("init")
            .and_then(parse_init)
            .unwrap_or((None, false, false));
        out.insert(
            id.clone(),
            CachedAgentRecord {
                account,
                limits,
                init_version,
                reports_limits,
                can_list_sessions,
            },
        );
    }
    Some(out)
}

fn parse_account(raw: &Value) -> Option<CachedAccount> {
    let obj = raw.as_object()?;
    let kind = obj.get("kind")?.as_str()?;
    if !matches!(kind, "account" | "api_key" | "external" | "gateway") {
        return None;
    }
    let label = safe_text(obj.get("label")?.as_str()?, 120)?;
    let email = obj
        .get("email")
        .and_then(Value::as_str)
        .and_then(|s| safe_text(s, 160));
    let tier = obj
        .get("tier")
        .and_then(Value::as_str)
        .and_then(|s| safe_text(s, 60));
    Some(CachedAccount {
        kind: kind.to_string(),
        label,
        email,
        tier,
    })
}

fn parse_limit(raw: &Value) -> Option<CachedLimit> {
    let obj = raw.as_object()?;
    let window = safe_text(obj.get("window")?.as_str()?, 64)?;
    let label = safe_text(obj.get("label")?.as_str()?, 96)?;
    let state = obj.get("state")?.as_str()?;
    if !matches!(state, "ok" | "warning" | "reached") {
        return None;
    }
    let used_percent = match obj.get("usedPercent")? {
        Value::Null => None,
        Value::Number(n) => {
            let v = n.as_f64()?;
            if !v.is_finite() {
                return None;
            }
            Some(v.clamp(0.0, 100.0))
        }
        _ => return None,
    };
    let resets_at = match obj.get("resetsAt")? {
        Value::Null => None,
        Value::Number(n) => {
            let v = n.as_f64()?;
            if !v.is_finite() {
                return None;
            }
            Some(v.trunc() as i64)
        }
        _ => return None,
    };
    let observed_at = obj
        .get("observedAt")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)?
        .trunc() as i64;
    let extra_usage = obj
        .get("extraUsage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(CachedLimit {
        window,
        label,
        used_percent,
        resets_at,
        state: state.to_string(),
        observed_at,
        extra_usage,
    })
}

fn parse_init(raw: &Value) -> Option<(Option<String>, bool, bool)> {
    let obj = raw.as_object()?;
    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .and_then(|v| safe_version(v));
    let caps = obj.get("capabilities")?.as_object()?;
    let reports = caps
        .get("reports")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let list_sessions = caps
        .get("listSessions")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some((version, reports, list_sessions))
}

fn parse_agent_options_file(root: &Value) -> Option<HashMap<String, CachedAgentOptions>> {
    let obj = root.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let agents = obj.get("agents")?.as_object()?;
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let Some(raw_config) = entry.get("config").and_then(Value::as_array) else {
            continue;
        };
        let config: Vec<ConfigOption> = raw_config.iter().filter_map(parse_config_option).collect();
        let mut levels = HashMap::new();
        if let Some(raw_levels) = entry.get("levels").and_then(Value::as_object) {
            for (model, opt_val) in raw_levels.iter().take(MAX_LEVELS) {
                if let Some(opt) = parse_config_option(opt_val) {
                    levels.insert(model.clone(), opt);
                }
            }
        }
        let no_levels = entry
            .get("noLevels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let mut remembered = HashMap::new();
        if let Some(raw_rem) = entry.get("remembered").and_then(Value::as_object) {
            for (k, v) in raw_rem {
                if let Some(s) = v.as_str() {
                    remembered.insert(k.clone(), s.to_string());
                }
            }
        }
        let defaults = entry
            .get("defaults")
            .and_then(Value::as_object)
            .map(|raw_defaults| {
                let mut parsed = HashMap::new();
                for (folder, vals) in raw_defaults {
                    let Some(obj) = vals.as_object() else {
                        continue;
                    };
                    let mut map = HashMap::new();
                    for (k, v) in obj {
                        if let Some(s) = v.as_str() {
                            map.insert(k.clone(), s.to_string());
                        }
                    }
                    if !map.is_empty() {
                        parsed.insert(folder.clone(), map);
                    }
                }
                parsed
            });
        let provisional = entry
            .get("provisional")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || config.is_empty();
        let mut pinned = Vec::new();
        if let Some(raw_pinned) = entry.get("pinned").and_then(Value::as_array) {
            for item in raw_pinned {
                let Some(s) = item.as_str().and_then(|v| safe_text(v, 256)) else {
                    continue;
                };
                if !pinned.contains(&s) {
                    pinned.push(s);
                    if pinned.len() >= MAX_PINNED_MODELS {
                        break;
                    }
                }
            }
        }
        out.insert(
            id.clone(),
            CachedAgentOptions {
                config,
                levels,
                no_levels,
                remembered,
                defaults,
                provisional,
                pinned,
            },
        );
    }
    Some(out)
}

fn parse_config_option(raw: &Value) -> Option<ConfigOption> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let _name = obj.get("name")?.as_str()?;
    let category = obj.get("category")?.as_str()?;
    if !matches!(
        category,
        "mode" | "model" | "model_config" | "thought_level" | "other"
    ) {
        return None;
    }
    let opt_type = obj.get("type")?.as_str()?;
    if opt_type != "select" {
        return None;
    }
    let value = obj.get("value")?.as_str()?.to_string();
    let mut choices = Vec::new();
    if let Some(raw_choices) = obj.get("choices").and_then(Value::as_array) {
        for item in raw_choices {
            let Some(cobj) = item.as_object() else {
                continue;
            };
            let Some(cval) = cobj.get("value").and_then(Value::as_str) else {
                continue;
            };
            let Some(cname) = cobj.get("name").and_then(Value::as_str) else {
                continue;
            };
            let shown_as = cobj
                .get("shownAs")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            choices.push(OptionChoice {
                value: cval.to_string(),
                name: cname.to_string(),
                shown_as,
            });
        }
    }
    Some(ConfigOption {
        id: id.to_string(),
        category: category.to_string(),
        value,
        choices,
    })
}

fn parse_agent_updates_file(root: &Value) -> Option<HashMap<String, CachedAgentUpdate>> {
    let obj = root.as_object()?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let agents = obj.get("agents")?.as_object()?;
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let checked_at = entry
            .get("checkedAt")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.trunc() as i64);
        let latest = entry.get("latest").and_then(Value::as_object);
        let latest_adapter = latest
            .and_then(|l| l.get("adapterVersion"))
            .and_then(Value::as_str)
            .and_then(safe_version);
        let latest_cli = latest
            .and_then(|l| l.get("cliVersion"))
            .and_then(Value::as_str)
            .and_then(safe_version);
        let cli_version = entry
            .get("cli")
            .and_then(Value::as_str)
            .and_then(safe_version);
        let skipped = entry.get("skipped").is_some_and(Value::is_object)
            || entry.get("skippedCli").and_then(Value::as_str).is_some();
        let ran = entry
            .get("ran")
            .and_then(Value::as_str)
            .and_then(safe_version);
        out.insert(
            id.clone(),
            CachedAgentUpdate {
                checked_at,
                latest_adapter,
                latest_cli,
                cli_version,
                skipped,
                ran,
            },
        );
    }
    Some(out)
}

#[derive(Clone, Debug)]
pub(crate) struct ProjectedSelection {
    pub(crate) choices: Vec<Value>,
    pub(crate) value: Option<String>,
    pub(crate) custom_model_start: Option<usize>,
}

/// Projects cached model choices and selected value for the `op: "agents"` wire frame.
pub(crate) fn project_live_models(
    agent_id: &str,
    entry: Option<&CachedAgentOptions>,
    official_disabled: bool,
    custom_models: &[String],
) -> ProjectedSelection {
    project_live_models_for_project(agent_id, entry, official_disabled, custom_models, None)
}

/// Projects model choices and selected value with optional per-project cached `defaults` lookup,
/// matching `selection()` + `currentModel()` in `native/desktop/preview/live-agents.ts`.
pub(crate) fn project_live_models_for_project(
    agent_id: &str,
    entry: Option<&CachedAgentOptions>,
    official_disabled: bool,
    custom_models: &[String],
    project_key: Option<&str>,
) -> ProjectedSelection {
    let Some(entry) = entry else {
        return ProjectedSelection {
            choices: Vec::new(),
            value: None,
            custom_model_start: None,
        };
    };
    let mut models = project_models_from_config(
        agent_id,
        &entry.config,
        Some(&entry.remembered),
        entry.defaults.as_ref(),
        entry.provisional,
        official_disabled,
        custom_models,
        project_key,
    );
    // A saved thread can name a model without an explicit reasoning level.
    // Only expose the model's own default, never a different session's pick.
    if !entry.provisional {
        for model in &mut models.choices {
            let Some(id) = model["id"].as_str() else {
                continue;
            };
            if !entry.no_levels.contains(id)
                && let Some(level) = entry.levels.get(id)
                && level.category == "thought_level"
                && let Some(selected) = level.choices.iter().find(|c| c.value == level.value)
                && let Some(name) = safe_text(&selected.name, 80)
            {
                model["defaultEffort"] = Value::String(name);
            }
        }
    }
    models
}

/// Projects model choices and selected value directly from a `ConfigOption` slice (live or cached).
#[allow(clippy::too_many_arguments)]
pub(crate) fn project_models_from_config(
    agent_id: &str,
    config: &[ConfigOption],
    remembered: Option<&HashMap<String, String>>,
    defaults: Option<&HashMap<String, HashMap<String, String>>>,
    provisional: bool,
    official_disabled: bool,
    custom_models: &[String],
    project_key: Option<&str>,
) -> ProjectedSelection {
    if official_disabled {
        return ProjectedSelection {
            choices: Vec::new(),
            value: None,
            custom_model_start: None,
        };
    }
    let Some(option) = find_unique_select_option(config, "model") else {
        return ProjectedSelection {
            choices: Vec::new(),
            value: None,
            custom_model_start: None,
        };
    };
    let Some(mut choices) = select_wire_choices(agent_id, option, "model", false) else {
        return ProjectedSelection {
            choices: Vec::new(),
            value: None,
            custom_model_start: None,
        };
    };
    let custom_model_start = if !choices.is_empty() {
        let start = choices.len();
        let mut seen: HashSet<String> = choices
            .iter()
            .filter_map(|c| c.get("id").and_then(Value::as_str).map(ToString::to_string))
            .collect();
        let is_agy = harness_of(agent_id) == "antigravity";
        for raw in custom_models {
            let id = raw.trim();
            if !valid_id(id)
                || id.chars().count() > 200
                || seen.contains(id)
                || id.starts_with("kettu_")
                || id.starts_with("kettu-provider:")
                || (is_agy && !is_valid_agy_model_id(id))
            {
                continue;
            }
            seen.insert(id.to_string());
            choices.push(json!({
                "id": id,
                "name": format!("Custom/{id}"),
            }));
        }
        Some(start)
    } else {
        None
    };

    let own = if provisional {
        None
    } else if let (Some(key), Some(folder_defaults)) = (project_key, defaults) {
        folder_defaults
            .get(key)
            .and_then(|map| map.get(&option.id))
            .map(String::as_str)
    } else {
        Some(option.value.as_str())
    };
    // A removed model or a provider-only id cannot mask a valid CLI default.
    let value = remembered
        .and_then(|rem| rem.get(&option.id).map(String::as_str))
        .into_iter()
        .chain(own)
        .find(|val| choices.iter().any(|c| c["id"] == *val))
        .map(ToString::to_string);

    ProjectedSelection {
        choices,
        value,
        custom_model_start,
    }
}

/// Projects cached mode choices and selected value for the `op: "agents"` wire frame.
pub(crate) fn project_live_modes(
    agent_id: &str,
    entry: Option<&CachedAgentOptions>,
    start_mode: Option<&str>,
    pi_permission_modes: bool,
) -> ProjectedSelection {
    let Some(entry) = entry else {
        if harness_of(agent_id) == "claude-code" {
            return project_modes_from_config(
                agent_id,
                &[super::probe::claude_modes()],
                None,
                false,
                start_mode,
                pi_permission_modes,
            );
        }
        return ProjectedSelection {
            choices: Vec::new(),
            value: None,
            custom_model_start: None,
        };
    };
    project_modes_from_config(
        agent_id,
        &entry.config,
        Some(&entry.remembered),
        entry.provisional,
        start_mode,
        pi_permission_modes,
    )
}

/// Projects mode choices and selected value directly from a `ConfigOption` slice (live or cached).
pub(crate) fn project_modes_from_config(
    agent_id: &str,
    config: &[ConfigOption],
    remembered: Option<&HashMap<String, String>>,
    provisional: bool,
    start_mode: Option<&str>,
    pi_permission_modes: bool,
) -> ProjectedSelection {
    let Some(option) = find_unique_select_option(config, "mode") else {
        return ProjectedSelection {
            choices: Vec::new(),
            value: None,
            custom_model_start: None,
        };
    };
    let Some(choices) = select_wire_choices(agent_id, option, "mode", false) else {
        return ProjectedSelection {
            choices: Vec::new(),
            value: None,
            custom_model_start: None,
        };
    };
    let effective_start = start_mode.filter(|m| {
        !(harness_of(agent_id) == "pi" && !pi_permission_modes) && is_start_mode(agent_id, m)
    });
    let own = if provisional {
        None
    } else {
        Some(option.value.as_str())
    };
    let candidate = effective_start
        .or_else(|| remembered.and_then(|rem| rem.get(&option.id).map(String::as_str)))
        .or(own);
    let value = candidate
        .filter(|val| {
            choices
                .iter()
                .any(|c| c.get("id").and_then(Value::as_str) == Some(*val))
        })
        .map(ToString::to_string);

    ProjectedSelection {
        choices,
        value,
        custom_model_start: None,
    }
}

/// Normalizes a project path into the platform key matching `pathKey()` in `src/agent-host/paths.ts`.
pub(crate) fn path_key(path: &Path, is_windows: bool) -> Option<String> {
    let raw = path.to_str()?;
    if raw.is_empty() {
        return None;
    }
    if is_windows {
        let slashed = raw.replace('/', "\\");
        let stripped = if slashed.len() >= 8
            && slashed.as_bytes()[..4] == *b"\\\\?\\"
            && slashed.as_bytes()[4..8].eq_ignore_ascii_case(b"UNC\\")
        {
            format!("\\\\{}", &slashed[8..])
        } else if let Some(rest) = slashed.strip_prefix("\\\\?\\") {
            rest.to_string()
        } else {
            slashed
        };
        let bytes = stripped.as_bytes();
        let root_len = if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            3
        } else {
            0
        };
        let mut end = stripped.len();
        while end > root_len && stripped.as_bytes()[end - 1] == b'\\' {
            end -= 1;
        }
        Some(stripped[..end].to_lowercase())
    } else {
        let trimmed = raw.trim_end_matches('/');
        if trimmed.is_empty() && raw.starts_with('/') {
            Some("/".to_string())
        } else {
            Some(trimmed.to_string())
        }
    }
}

/// Returns `Ok(true)` when the agent uses a custom proxy, `Err("invalid_proxy")`
/// when agent or inherited global proxy configuration is malformed, and `Ok(false)` otherwise.
pub(crate) fn is_custom_proxy_configured(
    root: &Value,
    agent_proxy: Option<&Value>,
) -> Result<bool, &'static str> {
    let sanitized = sanitize_agent_proxy(agent_proxy).ok_or("invalid_proxy")?;
    let mode = sanitized
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("invalid_proxy")?;
    if mode == "custom" {
        return Ok(true);
    }
    if mode == "follow"
        && let Some(global_proxy) = root.get("proxy")
        && !global_proxy.is_null()
    {
        let sanitized_global = sanitize_agent_proxy(Some(global_proxy)).ok_or("invalid_proxy")?;
        if sanitized_global.get("mode").and_then(Value::as_str) == Some("custom") {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ProjectedProviderModels {
    pub(crate) choices: Vec<Value>,
    pub(crate) default_model: Option<String>,
    pub(crate) resolved_bindings: usize,
    pub(crate) default_provider_missing: bool,
}

fn harness_supported_protocols(harness_id: &str) -> &'static [&'static str] {
    match harness_id {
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

fn provider_route_available(
    harness_id: &str,
    provider: &CachedProviderRecord,
    convert: bool,
    model_id: Option<&str>,
    model_protocols: &[String],
) -> bool {
    let mut supported = harness_supported_protocols(harness_id);
    if harness_id == "stakpak"
        && let Some(id) = model_id
    {
        supported = if id.starts_with("anthropic/") || id.contains("claude") {
            &["anthropic"]
        } else if id.starts_with("openai/") || id.contains("gpt") {
            &["chat"]
        } else {
            &[]
        };
    }
    if supported.is_empty() {
        return false;
    }
    let available = |proto: &str| {
        provider.endpoints.contains_key(proto)
            && (model_protocols.is_empty() || model_protocols.iter().any(|p| p == proto))
    };
    if supported.iter().any(|&proto| available(proto)) {
        return true;
    }
    if !PROVIDER_PROTOCOLS.iter().any(|&proto| available(proto)) {
        return false;
    }
    if matches!(harness_id, "opencode" | "pi" | "deepseek") {
        return false;
    }
    convert
}

fn offered_provider_models(provider: &CachedProviderRecord) -> Vec<&CachedProviderModel> {
    if provider.disabled {
        return Vec::new();
    }
    let available: Vec<&CachedProviderModel> = provider
        .models
        .iter()
        .filter(|m| !m.missing_upstream)
        .collect();
    let enabled: Vec<&CachedProviderModel> =
        available.iter().copied().filter(|m| m.enabled).collect();
    if !enabled.is_empty() || provider.models_picked {
        enabled
    } else {
        available
    }
}

fn preferred_provider_model_id<'a>(offered: &[&'a CachedProviderModel]) -> Option<&'a str> {
    offered
        .iter()
        .find(|m| m.recommended)
        .or_else(|| offered.first())
        .map(|m| m.id.as_str())
}

/// Projects credential-free custom provider-bound model choices (`kettu-provider:<id>/<model>`)
/// for either the `LiveAgent` wire frame or `settings.agentsOverview`, skipping stale/disabled
/// provider records without ever re-enabling or switching to the official account.
pub(crate) fn project_provider_models(
    harness_id: &str,
    config: &CachedAgentProviderConfig,
    records: &HashMap<String, CachedProviderRecord>,
    for_overview: bool,
) -> ProjectedProviderModels {
    let mut out = ProjectedProviderModels::default();
    let supports_providers = find_harness(harness_id)
        .is_some_and(|spec| spec.supports_model_providers)
        && !harness_supported_protocols(harness_id).is_empty();
    if !supports_providers {
        if matches!(
            config.default_selection,
            Some(CachedDefaultSelection::Provider { .. })
        ) {
            out.default_provider_missing = true;
        }
        return out;
    }

    let mut seen = HashSet::new();
    let mut fallback_default: Option<String> = None;

    for binding in &config.bindings {
        let Some(provider) = records.get(&binding.provider_id) else {
            continue;
        };
        out.resolved_bindings += 1;
        if provider.disabled
            || !provider_route_available(harness_id, provider, binding.convert, None, &[])
        {
            continue;
        }
        let offered = offered_provider_models(provider);
        let cleared = provider.models_picked && !provider.models.is_empty() && offered.is_empty();
        if cleared {
            continue;
        }
        let preferred_id = preferred_provider_model_id(&offered);
        let source = provider.name.as_str();

        let mut candidates: Vec<(String, String, &[String])> = Vec::new();
        if !offered.is_empty() {
            for model in &offered {
                candidates.push((
                    model.id.clone(),
                    model.name.clone(),
                    model.protocols.as_slice(),
                ));
            }
        } else if let Some(main) = binding.main_model.as_deref() {
            candidates.push((main.to_string(), main.to_string(), &[]));
        }

        for (model_id, display_name, protocols) in candidates {
            if !provider_route_available(
                harness_id,
                provider,
                binding.convert,
                Some(&model_id),
                protocols,
            ) {
                continue;
            }
            let encoded = format!("{PROVIDER_MODEL_PREFIX}{}/{model_id}", provider.id);
            if !valid_id(&encoded) || !seen.insert(encoded.clone()) {
                continue;
            }

            if let Some(CachedDefaultSelection::Provider {
                provider_id: def_pid,
                model: def_model,
            }) = &config.default_selection
                && def_pid == &provider.id
            {
                let wanted = def_model
                    .as_deref()
                    .or(binding.main_model.as_deref())
                    .or(preferred_id);
                if wanted == Some(model_id.as_str()) {
                    out.default_model = Some(encoded.clone());
                }
            }

            if fallback_default.is_none() {
                let wanted = binding.main_model.as_deref().or(preferred_id);
                if wanted == Some(model_id.as_str()) {
                    fallback_default = Some(encoded.clone());
                }
            }

            let choice = if for_overview {
                json!({
                    "id": encoded,
                    "name": display_name,
                    "group": source,
                    "provider": true,
                })
            } else {
                json!({
                    "id": encoded,
                    "name": display_name,
                    "origin": {
                        "source": source,
                        "upstream": model_id,
                    },
                })
            };
            out.choices.push(choice);
        }
    }

    if matches!(
        config.default_selection,
        Some(CachedDefaultSelection::Provider { .. })
    ) && out.default_model.is_none()
    {
        out.default_provider_missing = true;
    } else if config.official_disabled && out.default_model.is_none() {
        out.default_model = fallback_default.or_else(|| {
            out.choices
                .first()
                .and_then(|c| c.get("id").and_then(Value::as_str))
                .map(ToString::to_string)
        });
    }

    out
}

/// Projects safe `WireSettingsChoice` entries for `settings.agentsOverview`.
pub(crate) fn project_overview_choices(
    agent_id: &str,
    entry: Option<&CachedAgentOptions>,
    category: &str,
    official_disabled: bool,
) -> Vec<Value> {
    if category == "model" && official_disabled {
        return Vec::new();
    }
    let Some(entry) = entry else {
        return Vec::new();
    };
    let Some(option) = find_unique_select_option(&entry.config, category) else {
        return Vec::new();
    };
    select_wire_choices(agent_id, option, category, true).unwrap_or_default()
}

pub(crate) fn project_overview_option_choices(
    agent_id: &str,
    option: &ConfigOption,
    category: &str,
) -> Vec<Value> {
    select_wire_choices(agent_id, option, category, true).unwrap_or_default()
}

fn find_unique_select_option<'a>(
    config: &'a [ConfigOption],
    category: &str,
) -> Option<&'a ConfigOption> {
    let option = config.iter().find(|item| item.category == category)?;
    if config.iter().filter(|item| item.id == option.id).count() > 1 {
        return None;
    }
    Some(option)
}

fn select_wire_choices(
    agent_id: &str,
    option: &ConfigOption,
    category: &str,
    for_overview: bool,
) -> Option<Vec<Value>> {
    if !valid_id(&option.id)
        || is_prototype_key(&option.id)
        || (category != "mode" && (option.id == "mode" || option.id == "__mode"))
    {
        return None;
    }
    let is_agy_model = category == "model" && harness_of(agent_id) == "antigravity";
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for choice in &option.choices {
        if category == "model" {
            if choice.value.starts_with("kettu_") || choice.value.starts_with("kettu-provider:") {
                continue;
            }
            if for_overview && choice.shown_as.is_some() {
                continue;
            }
        }
        if !valid_id(&choice.value) || (is_agy_model && !is_valid_agy_model_id(&choice.value)) {
            continue;
        }
        if !seen.insert(choice.value.as_str()) {
            // Duplicate values invalidate the whole option, matching `selectChoices`.
            return None;
        }
        let trimmed_name = if category == "mode" && !for_overview {
            known_mode_label(agent_id, &choice.value).unwrap_or_else(|| choice.name.trim())
        } else {
            choice.name.trim()
        };
        let title = if valid_id(trimmed_name) {
            trimmed_name
        } else {
            choice.value.as_str()
        };
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::String(choice.value.clone()));
        obj.insert("name".to_string(), Value::String(title.to_string()));
        if category == "mode" {
            let full_access = if for_overview {
                is_full_access_mode(&choice.value, agent_id)
                    || is_unrestricted_sandbox_mode(&choice.value)
            } else {
                is_full_access_mode(&choice.value, agent_id)
            };
            if !for_overview {
                obj.insert(
                    "look".to_string(),
                    Value::String(mode_look(&choice.value, agent_id).to_string()),
                );
            }
            if full_access {
                obj.insert("fullAccess".to_string(), Value::Bool(true));
            }
        }
        out.push(Value::Object(obj));
    }

    Some(out)
}

fn known_mode_label(agent_id: &str, value: &str) -> Option<&'static str> {
    match harness_of(agent_id) {
        "codex" => match value {
            "read-only" => Some("Read-only"),
            "workspace-write" => Some("Accept edits"),
            "agent" => Some("Auto"),
            "danger-full-access-ask" => Some("Full access (ask)"),
            "agent-full-access" => Some("Full access"),
            _ => None,
        },
        "antigravity" => match value {
            "default" => Some("Ask"),
            "accept-edits" | "acceptEdits" => Some("Accept edits"),
            "auto" => Some("Auto"),
            "plan" => Some("Plan"),
            "full-access" => Some("Full access"),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn is_prototype_key(key: &str) -> bool {
    matches!(
        key,
        "__proto__"
            | "constructor"
            | "prototype"
            | "toString"
            | "valueOf"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "toLocaleString"
            | "__defineGetter__"
            | "__defineSetter__"
            | "__lookupGetter__"
            | "__lookupSetter__"
    )
}

fn is_bidi_char(ch: char) -> bool {
    matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Validates an untrusted wire identifier against length, control/bidi chars, and secret shapes.
pub(crate) fn valid_id(value: &str) -> bool {
    if value.trim().is_empty() || value.chars().count() > MAX_ENTRY_ID_CHARS {
        return false;
    }
    if value.chars().any(|ch| ch.is_control() || is_bidi_char(ch)) {
        return false;
    }
    !contains_secret_pattern(value)
}

/// Sanitizes display text, rejecting credential patterns and stripping control/bidi characters.
pub(crate) fn safe_text(value: &str, max_chars: usize) -> Option<String> {
    if contains_secret_pattern(value) {
        return None;
    }
    let mut cleaned = String::with_capacity(value.len().min(max_chars));
    let mut last_was_space = false;
    for ch in value.chars() {
        if ch.is_control() || is_bidi_char(ch) {
            if !last_was_space {
                cleaned.push(' ');
                last_was_space = true;
            }
        } else {
            cleaned.push(ch);
            last_was_space = false;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(max_chars).collect();
    let final_str = truncated.trim_end();
    if final_str.is_empty() {
        None
    } else {
        Some(final_str.to_string())
    }
}

pub(crate) fn safe_version(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 48 {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Conservative detector for credential/token/key shapes matching `src/shared/log/redact.ts`.
pub(crate) fn contains_secret_pattern(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("-----begin ") && lower.contains("private key-----") {
        return true;
    }
    if has_bearer_or_basic(&lower) {
        return true;
    }
    if has_prefixed_token(text, "sk-", 16)
        || has_prefixed_token(text, "ghp_", 20)
        || has_prefixed_token(text, "gho_", 20)
        || has_prefixed_token(text, "ghu_", 20)
        || has_prefixed_token(text, "ghs_", 20)
        || has_prefixed_token(text, "ghr_", 20)
        || has_prefixed_token(text, "github_pat_", 20)
        || has_aws_key(text)
        || has_jwt(text)
        || has_url_password(&lower)
    {
        return true;
    }
    // Reject inline key=value or key: value assignments for secret-named keys.
    for kw in [
        "api_key",
        "apikey",
        "api-key",
        "secret",
        "password",
        "passwd",
        "credential",
        "authorization",
        "set-cookie",
        "access_token",
        "refresh_token",
        "auth_token",
    ] {
        if let Some(pos) = lower.find(kw) {
            let after = lower[pos + kw.len()..].trim_start();
            if after.starts_with('=') || after.starts_with(':') {
                return true;
            }
        }
    }
    false
}

fn has_bearer_or_basic(lower: &str) -> bool {
    for prefix in ["bearer ", "basic "] {
        let mut rest = lower;
        while let Some(idx) = rest.find(prefix) {
            let candidate = rest[idx + prefix.len()..].trim_start();
            let token_len = candidate
                .bytes()
                .take_while(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
                })
                .count();
            if token_len >= 8 {
                return true;
            }
            rest = &rest[idx + prefix.len()..];
        }
    }
    false
}

fn has_prefixed_token(text: &str, prefix: &str, min_tail: usize) -> bool {
    let mut rest = text;
    while let Some(idx) = rest.find(prefix) {
        let tail = &rest[idx + prefix.len()..];
        let count = tail
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .count();
        if count >= min_tail {
            return true;
        }
        rest = tail;
    }
    false
}

fn has_aws_key(text: &str) -> bool {
    for prefix in ["AKIA", "ASIA"] {
        let mut rest = text;
        while let Some(idx) = rest.find(prefix) {
            let tail = &rest[idx + 4..];
            if tail.len() >= 16
                && tail.as_bytes()[..16]
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            {
                return true;
            }
            rest = tail;
        }
    }
    false
}

fn has_jwt(text: &str) -> bool {
    let mut rest = text;
    while let Some(idx) = rest.find("eyJ") {
        let cand = &rest[idx..];
        let mut parts = cand.split('.');
        if let (Some(h), Some(p), Some(s)) = (parts.next(), parts.next(), parts.next()) {
            let b64url = |part: &str| {
                part.len() >= 8
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            };
            let sig_len = s
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                .count();
            if b64url(h) && p.starts_with("eyJ") && b64url(p) && sig_len >= 8 {
                return true;
            }
        }
        rest = &cand[3..];
    }
    false
}

fn has_url_password(lower: &str) -> bool {
    let mut rest = lower;
    while let Some(idx) = rest.find("://") {
        let after = &rest[idx + 3..];
        let authority_end = after
            .find(|c: char| matches!(c, '/' | '?' | '#' | ' ' | '\t' | '\r' | '\n'))
            .unwrap_or(after.len());
        let authority = &after[..authority_end];
        if let Some((userinfo, _host)) = authority.split_once('@')
            && userinfo.contains(':')
        {
            return true;
        }
        rest = &after[authority_end..];
    }
    false
}

/// Projects an agent proxy setting matching `publicProxy()` in `live-network-preferences.ts`.
/// Strips any embedded credentials from custom proxy URLs and rejects invalid URLs.
pub(crate) fn sanitize_agent_proxy(raw: Option<&Value>) -> Option<Value> {
    let Some(val) = raw else {
        return Some(json!({ "mode": "follow" }));
    };
    let obj = val.as_object()?;
    let mode = obj.get("mode")?.as_str()?;
    match mode {
        "follow" => Some(json!({ "mode": "follow" })),
        "direct" => Some(json!({ "mode": "direct" })),
        "off" | "environment" => Some(json!({ "mode": "environment" })),
        "custom" => {
            let url = obj.get("url")?.as_str()?.trim();
            let no_proxy = obj.get("noProxy")?.as_str()?.trim();
            if url.is_empty()
                || url.len() > MAX_PROXY_URL_CHARS
                || no_proxy.len() > MAX_PROXY_URL_CHARS
                || url.chars().any(char::is_control)
                || no_proxy.chars().any(char::is_control)
            {
                return None;
            }
            let (scheme, rest) = url.split_once("://")?;
            let scheme_lower = scheme.to_ascii_lowercase();
            if !matches!(
                scheme_lower.as_str(),
                "http" | "https" | "socks5" | "socks5h" | "socks4" | "socks4a"
            ) {
                return None;
            }
            let trimmed_rest = rest.strip_suffix('/').unwrap_or(rest);
            if trimmed_rest.is_empty() || trimmed_rest.contains(['/', '\\', '?', '#', ' ', '\t']) {
                return None;
            }
            let (authenticated, host_port) = match trimmed_rest.rsplit_once('@') {
                Some((userinfo, host)) => {
                    if userinfo.is_empty() || host.is_empty() {
                        return None;
                    }
                    // SOCKS proxies with embedded credentials are rejected by Kettu.
                    if scheme_lower.starts_with("socks") {
                        return None;
                    }
                    (true, host)
                }
                None => (false, trimmed_rest),
            };
            if host_port.is_empty()
                || host_port.contains('@')
                || host_port.chars().any(char::is_whitespace)
            {
                return None;
            }
            let sanitized_url = format!("{scheme_lower}://{host_port}");
            Some(json!({
                "mode": "custom",
                "url": sanitized_url,
                "noProxy": no_proxy,
                "authenticated": authenticated,
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static CACHE_TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempProfile {
        path: PathBuf,
    }

    impl TempProfile {
        fn new(label: &str) -> Self {
            let id = CACHE_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-agents-cache-test-{}-{}-{}",
                std::process::id(),
                label,
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp profile");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, rel: &str, body: &str) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create parent dirs");
            }
            std::fs::write(full, body).expect("write state file");
        }
    }

    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn remembered_model_uses_the_agent_option_key_and_preserves_other_preferences() {
        let dir = TempProfile::new("remembered-model");
        let file = "state/agent-options.json";
        let mut original = json!({
            "version":1,
            "agents":{"codex":{
                "config":[{"id":"pick","name":"Model","category":"model","type":"select",
                  "value":"one","choices":[{"value":"one","name":"One"},{"value":"two","name":"Two"}]}],
                "remembered":{"mode":"read-only","pick":"one"},
                "pinned":["one"], "rememberedEfforts":{"one":"medium"}
            }},
            "commands":{"codex":{"latest":[]}}
        });
        dir.write(file, &original.to_string());
        assert_eq!(
            remember_model(dir.path(), "codex", "two", &Value::Null),
            Ok(true)
        );
        assert_eq!(
            remember_model(dir.path(), "codex", "two", &Value::Null),
            Ok(false)
        );
        assert_eq!(
            remember_model(dir.path(), "codex", "removed", &Value::Null),
            Err("invalid_model")
        );
        original["agents"]["codex"]["remembered"]["pick"] = json!("two");
        let ReadOutcome::Loaded(stored) = read_state_json(dir.path(), "agent-options.json") else {
            panic!("missing options")
        };
        assert_eq!(stored, original);
        let cache = load_profile_cache(dir.path()).unwrap();
        let offered = project_live_models("codex", cache.options.get("codex"), false, &[]);
        assert_eq!(offered.value.as_deref(), Some("two"));
        original["agents"]["codex"]["config"][0]["choices"]
            .as_array_mut()
            .unwrap()
            .pop();
        dir.write(file, &original.to_string());
        let cache = load_profile_cache(dir.path()).unwrap();
        let offered = project_live_models("codex", cache.options.get("codex"), false, &[]);
        assert_eq!(offered.value.as_deref(), Some("one"));
    }

    #[test]
    fn remembered_model_respects_provider_bindings_and_removed_choices() {
        let dir = TempProfile::new("remembered-provider");
        let model = "kettu-provider:relay/vendor/large";
        let mut agent =
            json!({"id":"codex","models":[{"id":"one","name":"One"},{"id":model}],"model":"one"});
        assert_eq!(remember_model(dir.path(), "codex", model, &agent), Ok(true));
        let cache = load_profile_cache(dir.path()).unwrap();
        let entry = &cache.options["codex"];
        assert!(entry.config.is_empty());
        let mut pinned = CachedAgentProviderConfig {
            default_selection: Some(CachedDefaultSelection::Official),
            ..Default::default()
        };
        entry.restore_provider_model(&mut agent, Some(&pinned));
        assert_eq!(agent["model"], "one");
        for (id, fixed) in [("other", None), ("relay", Some("small")), ("relay", None)] {
            pinned.default_selection = Some(CachedDefaultSelection::Provider {
                provider_id: id.into(),
                model: fixed.map(str::to_owned),
            });
            entry.restore_provider_model(&mut agent, Some(&pinned));
            if fixed.is_some() || id == "other" {
                assert_eq!(agent["model"], "one");
            }
        }
        assert_eq!(agent["model"], model);
        agent["models"].as_array_mut().unwrap().pop();
        agent["model"] = json!("one");
        entry.restore_provider_model(&mut agent, None);
        assert_eq!(agent["model"], "one");
    }

    #[test]
    fn corrupt_or_malformed_provider_state_files_fail_closed() {
        let dir = TempProfile::new("bad-providers");

        dir.write("state/agent-providers.json", "{not-json");
        assert_eq!(
            load_profile_cache(dir.path()).unwrap_err(),
            "invalid_provider_state"
        );

        // Non-boolean officialDisabled must never silently enable the official account.
        dir.write(
            "state/agent-providers.json",
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": "true",
                        "bindings": []
                    }
                }
            })
            .to_string(),
        );
        assert_eq!(
            load_profile_cache(dir.path()).unwrap_err(),
            "invalid_provider_state"
        );

        // Malformed defaultSelection must fail closed.
        dir.write(
            "state/agent-providers.json",
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": false,
                        "defaultSelection": { "kind": "unknown" },
                        "bindings": []
                    }
                }
            })
            .to_string(),
        );
        assert_eq!(
            load_profile_cache(dir.path()).unwrap_err(),
            "invalid_provider_state"
        );

        // Valid agent-providers.json paired with partial/corrupt providers.json fails closed.
        dir.write(
            "state/agent-providers.json",
            &json!({ "version": 1, "agents": {} }).to_string(),
        );
        dir.write(
            "state/providers.json",
            &json!({ "version": 1, "partial": true, "providers": [] }).to_string(),
        );
        assert_eq!(
            load_profile_cache(dir.path()).unwrap_err(),
            "invalid_provider_state"
        );
    }

    #[test]
    fn projects_custom_provider_models_and_flags_missing_provider_default() {
        let dir = TempProfile::new("provider-projection");
        dir.write(
            "state/providers.json",
            &json!({
                "version": 1,
                "providers": [
                    {
                        "id": "relay",
                        "name": "Relay Gateway",
                        "disabled": false,
                        "modelsPicked": true,
                        "endpoints": {
                            "responses": "https://relay.example.test/v1"
                        },
                        "models": [
                            { "id": "m-off", "name": "Disabled Model", "enabled": false },
                            { "id": "m-missing", "name": "Missing", "enabled": true, "missingUpstream": true },
                            { "id": "m-main", "name": "Main Model", "enabled": true, "recommended": true },
                            { "id": "sk-1234567890abcdef123456", "name": "Leaked", "enabled": true }
                        ]
                    },
                    {
                        "id": "disabled_p",
                        "name": "Disabled Provider",
                        "disabled": true,
                        "endpoints": { "responses": "https://disabled.example.test/v1" },
                        "models": [
                            { "id": "m-disabled", "name": "Should Not Show", "enabled": true }
                        ]
                    }
                ]
            })
            .to_string(),
        );
        dir.write(
            "state/agent-providers.json",
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": true,
                        "defaultSelection": {
                            "kind": "provider",
                            "providerId": "relay",
                            "model": "m-main"
                        },
                        "bindings": [
                            { "providerId": "stale_missing" },
                            { "providerId": "disabled_p" },
                            { "providerId": "relay", "mainModel": "m-main" }
                        ]
                    }
                }
            })
            .to_string(),
        );

        let cache = load_profile_cache(dir.path()).expect("valid provider state loads");
        let cfg = cache.providers.get("codex").expect("codex binding config");
        let live = project_provider_models("codex", cfg, &cache.provider_records, false);
        assert_eq!(live.resolved_bindings, 2);
        assert!(!live.default_provider_missing);
        assert_eq!(
            live.default_model.as_deref(),
            Some("kettu-provider:relay/m-main")
        );
        assert_eq!(live.choices.len(), 1);
        assert_eq!(
            live.choices[0],
            json!({
                "id": "kettu-provider:relay/m-main",
                "name": "Main Model",
                "origin": {
                    "source": "Relay Gateway",
                    "upstream": "m-main"
                }
            })
        );

        let ov = project_provider_models("codex", cfg, &cache.provider_records, true);
        assert_eq!(
            ov.choices,
            vec![json!({
                "id": "kettu-provider:relay/m-main",
                "name": "Main Model",
                "group": "Relay Gateway",
                "provider": true
            })]
        );

        // Selecting a disabled provider as default flags default_provider_missing.
        let missing_def = CachedAgentProviderConfig {
            official_disabled: false,
            has_bindings: true,
            bindings: vec![CachedProviderBinding {
                provider_id: "disabled_p".to_string(),
                main_model: None,
                convert: true,
            }],
            default_selection: Some(CachedDefaultSelection::Provider {
                provider_id: "disabled_p".to_string(),
                model: None,
            }),
        };
        let proj_missing =
            project_provider_models("codex", &missing_def, &cache.provider_records, false);
        assert!(proj_missing.default_provider_missing);
        assert!(proj_missing.choices.is_empty());
    }

    #[test]
    fn custom_proxy_check_validates_agent_and_inherited_global_proxy() {
        let custom_agent = json!({
            "mode": "custom",
            "url": "http://proxy.example.test:8080",
            "noProxy": "localhost"
        });
        assert_eq!(
            is_custom_proxy_configured(&json!({}), Some(&custom_agent)),
            Ok(true)
        );

        let follow_root = json!({
            "proxy": {
                "mode": "custom",
                "url": "http://global.example.test:3128",
                "noProxy": ""
            }
        });
        assert_eq!(is_custom_proxy_configured(&follow_root, None), Ok(true));

        let bad_global = json!({
            "proxy": {
                "mode": "custom",
                "url": "socks5://user:pass@127.0.0.1:1080",
                "noProxy": ""
            }
        });
        assert_eq!(
            is_custom_proxy_configured(&bad_global, None),
            Err("invalid_proxy")
        );

        let bad_agent = json!({ "mode": "bogus" });
        assert_eq!(
            is_custom_proxy_configured(&json!({}), Some(&bad_agent)),
            Err("invalid_proxy")
        );
    }
}
