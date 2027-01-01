//! Shared profile inventory, cached state readers, sanitization, and helpers
//! for `settings::agent_profile`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{
    AGENT_NAME_CHARS, MAX_PINNED_MODELS, find_harness, harness_of, is_agent_id, is_retired_harness,
    sort_agent_ids,
};
use crate::desktop::agents::{
    self, HarnessSettingsEntry, ParsedSettings, RegisteredAgent, contains_secret_pattern,
};
use crate::desktop::settings::persist::REQUEST_FAILED;
use crate::desktop::settings::service::read_state_json;

pub(super) const PROVIDER_MODEL_PREFIX: &str = "kettu-provider:";
pub(super) const PROVIDER_PROTOCOLS: [&str; 4] = ["anthropic", "chat", "responses", "gemini"];
const MAX_PROVIDERS: usize = 128;
const MAX_PROVIDER_MODELS: usize = 500;
const MAX_LEVELS: usize = 200;

#[derive(Clone, Debug)]
pub(super) struct AgentInventory {
    pub(super) parsed: ParsedSettings,
    pub(super) registered: HashMap<String, RegisteredAgent>,
    pub(super) raw_with_agents: Value,
}

impl AgentInventory {
    pub(super) fn load(raw: &Value) -> Result<Self, &'static str> {
        let mut parsed = agents::parse_settings(raw).map_err(|_| REQUEST_FAILED)?;
        let mut raw_with_agents = raw.clone();

        if !parsed.has_agents_key
            && let Some(root) = raw.as_object()
        {
            let mut synthesized = Map::new();
            if let Some(detected) = root.get("detected").and_then(Value::as_array) {
                for item in detected {
                    let Some(id) = item.as_str() else {
                        continue;
                    };
                    if find_harness(id).is_none() {
                        continue;
                    }
                    parsed
                        .agents
                        .entry(id.to_owned())
                        .or_insert_with(|| HarnessSettingsEntry {
                            enabled: Some(true),
                            ..HarnessSettingsEntry::default()
                        });
                    synthesized.insert(id.to_owned(), json!({ "enabled": true }));
                }
            }
            if let Some(overrides) = root.get("agentOverrides").and_then(Value::as_object) {
                for (id, entry_val) in overrides {
                    let Some(entry_obj) = entry_val.as_object() else {
                        continue;
                    };
                    if id == "pi"
                        && entry_obj.get("permissionModes").and_then(Value::as_bool) == Some(true)
                    {
                        parsed.pi_permission_modes = true;
                    }
                    if find_harness(id).is_none() {
                        continue;
                    }
                    let slot = parsed.agents.entry(id.clone()).or_default();
                    if let Some(enabled) = entry_obj.get("enabled").and_then(Value::as_bool) {
                        slot.enabled = Some(enabled);
                    }
                    if let Some(hidden) = entry_obj.get("hidden").and_then(Value::as_bool) {
                        slot.hidden = hidden;
                    }
                    if let Some(uninstalled) = entry_obj.get("uninstalled").and_then(Value::as_bool)
                    {
                        slot.uninstalled = uninstalled;
                    }
                    if let Some(auto_update) = entry_obj.get("autoUpdate").and_then(Value::as_bool)
                    {
                        slot.auto_update = Some(auto_update);
                    }
                    if let Some(name) = entry_obj
                        .get("name")
                        .and_then(Value::as_str)
                        .and_then(|s| safe_text(s, AGENT_NAME_CHARS))
                    {
                        slot.name = Some(name);
                    }
                    if let Some(bin) = entry_obj
                        .get("binaryPath")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| {
                            !s.is_empty() && s.len() <= 32_767 && !s.chars().any(char::is_control)
                        })
                    {
                        slot.binary_path = Some(bin.to_owned());
                    }
                    if let Some(dir) = entry_obj
                        .get("configDir")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| {
                            !s.is_empty() && s.len() <= 32_767 && !s.chars().any(char::is_control)
                        })
                    {
                        slot.config_dir = Some(dir.to_owned());
                    }
                    let synth_entry = synthesized
                        .entry(id.clone())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(sm) = synth_entry.as_object_mut() {
                        for (k, v) in entry_obj {
                            sm.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            if !synthesized.is_empty()
                && let Some(raw_obj) = raw_with_agents.as_object_mut()
            {
                raw_obj.insert("agents".to_owned(), Value::Object(synthesized));
            }
        }

        let registered = agents::registered_agents(&parsed);
        Ok(Self {
            parsed,
            registered,
            raw_with_agents,
        })
    }

    pub(super) fn active_ids_sorted(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.registered.keys().cloned().collect();
        sort_agent_ids(&mut ids, &self.parsed.agent_order);
        ids
    }

    pub(super) fn is_disabled(&self, agent_id: &str) -> bool {
        self.parsed.disabled_agents.contains(agent_id)
    }

    pub(super) fn chosen_folder(&self, agent_id: &str) -> Option<&str> {
        self.registered
            .get(agent_id)
            .and_then(|a| a.config_dir.as_deref())
    }
}

#[derive(Clone, Debug)]
pub(super) struct CachedAccount {
    pub(super) kind: String,
    pub(super) label: String,
}

#[derive(Clone, Debug)]
pub(super) struct CachedLimit {
    pub(super) used_percent: Option<f64>,
    pub(super) resets_at: Option<i64>,
    pub(super) state: String,
    pub(super) extra_usage: bool,
    pub(super) models: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) struct LimitsErrorAction {
    pub(super) url: Option<String>,
    pub(super) learn_more_url: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CachedAgentRecord {
    pub(super) account: Option<CachedAccount>,
    pub(super) limits: Vec<CachedLimit>,
    pub(super) limits_error: Option<String>,
    pub(super) limits_error_action: Option<LimitsErrorAction>,
    pub(super) sign_in: Option<String>,
    pub(super) credential_expired: bool,
    pub(super) version: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct RichOptionChoice {
    pub(super) value: String,
    pub(super) name: String,
    pub(super) shown_as: Option<String>,
    pub(super) model_id: Option<String>,
    pub(super) group: Option<String>,
    pub(super) description: Option<String>,
    pub(super) context_window: Option<u64>,
}

#[derive(Clone, Debug)]
pub(super) struct RichConfigOption {
    pub(super) id: String,
    pub(super) category: String,
    pub(super) value: String,
    pub(super) choices: Vec<RichOptionChoice>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CachedAgentOptions {
    pub(super) config: Vec<RichConfigOption>,
    pub(super) levels: HashMap<String, RichConfigOption>,
    pub(super) no_levels: Vec<String>,
    pub(super) pinned: Vec<String>,
    pub(super) observed_at: Option<i64>,
    pub(super) new_models: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) struct ProviderBinding {
    pub(super) provider_id: String,
    pub(super) main_model: Option<String>,
    pub(super) convert: bool,
    pub(super) terminal_enabled: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct AgentProviderConfig {
    pub(super) official_disabled: bool,
    pub(super) bindings: Vec<ProviderBinding>,
}

#[derive(Clone, Debug)]
pub(super) struct ProviderModelRecord {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) enabled: bool,
    pub(super) missing_upstream: bool,
    pub(super) protocols: Vec<String>,
    pub(super) context_window: Option<u64>,
    pub(super) codex_keeps_window: bool,
    pub(super) reasoning: Option<bool>,
    pub(super) reasoning_levels: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) struct ProviderRecord {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) disabled: bool,
    pub(super) models_picked: bool,
    pub(super) endpoints: HashMap<String, String>,
    pub(super) models: Vec<ProviderModelRecord>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CachedAgentUpdate {
    pub(super) ran: Option<String>,
    pub(super) cli_version: Option<String>,
}

pub(super) fn validate_agent_id(value: Option<&Value>) -> Result<&str, &'static str> {
    let id = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_agent_id(id) || harness_of(id) == "fake-agent" || is_retired_harness(id) {
        return Err("invalid_request");
    }
    Ok(id)
}

pub(super) fn check_allowed_fields(
    data: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), &'static str> {
    if data.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("unexpected_field");
    }
    Ok(())
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(super) fn home_dir() -> Option<PathBuf> {
    let candidate = if cfg!(windows) {
        std::env::var("USERPROFILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| std::env::var("HOME").ok().filter(|s| !s.trim().is_empty()))
    } else {
        std::env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("USERPROFILE")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
    };
    candidate.map(PathBuf::from)
}

pub(super) fn compact_place(raw_path: &str, home: Option<&Path>) -> String {
    if let Some(home_dir) = home {
        let home_str = home_dir.to_string_lossy();
        let norm_home = home_str.replace('\\', "/");
        let norm_home = norm_home.trim_end_matches('/');
        let norm_raw = raw_path.replace('\\', "/");
        let matched_rel = if cfg!(windows) {
            let lower_raw = norm_raw.to_ascii_lowercase();
            let lower_home = norm_home.to_ascii_lowercase();
            if lower_raw.starts_with(&lower_home)
                && norm_raw.len() > norm_home.len()
                && norm_raw.as_bytes()[norm_home.len()] == b'/'
            {
                Some(&norm_raw[norm_home.len() + 1..])
            } else {
                None
            }
        } else if norm_raw.starts_with(norm_home)
            && norm_raw.len() > norm_home.len()
            && norm_raw.as_bytes()[norm_home.len()] == b'/'
        {
            Some(&norm_raw[norm_home.len() + 1..])
        } else {
            None
        };
        if let Some(rel) = matched_rel {
            let rel = rel.trim_start_matches('/');
            if !rel.is_empty() && !rel.starts_with("..") {
                return format!("~/{rel}");
            }
        }
    }
    Path::new(raw_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(raw_path)
        .to_owned()
}

pub(super) fn is_bidi_char(ch: char) -> bool {
    matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(super) fn safe_text(value: &str, max_chars: usize) -> Option<String> {
    if contains_secret_pattern(value) {
        return None;
    }
    let mut cleaned = String::with_capacity(value.len().min(max_chars));
    let mut last_space = false;
    for ch in value.chars() {
        if ch.is_control() || is_bidi_char(ch) {
            if !last_space {
                cleaned.push(' ');
                last_space = true;
            }
        } else {
            cleaned.push(ch);
            last_space = false;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(max_chars).collect();
    let final_str = truncated.trim_end();
    (!final_str.is_empty()).then(|| final_str.to_owned())
}

pub(super) fn valid_wire_id(value: &str, max_chars: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= max_chars
        && !value.chars().any(|c| c.is_control() || is_bidi_char(c))
        && !contains_secret_pattern(value)
}

pub(super) fn safe_version(value: &str) -> Option<String> {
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
    Some(trimmed.to_owned())
}

pub(super) fn format_context_tokens(tokens: u64) -> String {
    if tokens == 0 {
        return String::new();
    }
    if tokens >= 1_000_000 {
        let m = tokens as f64 / 1_000_000.0;
        let text = format!("{m:.1}");
        let trimmed = text.strip_suffix(".0").unwrap_or(&text);
        return format!("{trimmed}M");
    }
    if tokens >= 1_000 {
        let k = ((tokens as f64) / 1_000.0).round() as u64;
        return format!("{k}K");
    }
    tokens.to_string()
}

pub(super) fn decode_provider_model_choice(value: &str) -> Option<(&str, &str)> {
    let rest = value.strip_prefix(PROVIDER_MODEL_PREFIX)?;
    let slash = rest.find('/')?;
    let provider_id = &rest[..slash];
    let model_id = &rest[slash + 1..];
    if provider_id.is_empty() || model_id.is_empty() {
        return None;
    }
    Some((provider_id, model_id))
}

pub(super) fn encode_provider_model_choice(provider_id: &str, model_id: &str) -> String {
    format!("{PROVIDER_MODEL_PREFIX}{provider_id}/{model_id}")
}

pub(super) fn is_kettu_managed_choice(value: &str) -> bool {
    value.starts_with("kettu_") || value.starts_with(PROVIDER_MODEL_PREFIX)
}

pub(super) fn load_agents_state(
    profile: &Path,
) -> Result<HashMap<String, CachedAgentRecord>, &'static str> {
    let doc = match read_state_json(profile, "agents.json") {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(HashMap::new()),
        Err("operation_restricted") => return Err("operation_restricted"),
        Err(_) => return Ok(HashMap::new()),
    };
    let Some(obj) = doc.as_object() else {
        return Ok(HashMap::new());
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Ok(HashMap::new());
    }
    let Some(agents) = obj.get("agents").and_then(Value::as_object) else {
        return Ok(HashMap::new());
    };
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
            .map(|items| items.iter().filter_map(parse_limit).collect())
            .unwrap_or_default();
        let limits_error = entry
            .get("limitsError")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let limits_error_action = entry
            .get("limitsErrorAction")
            .and_then(Value::as_object)
            .map(|act| LimitsErrorAction {
                url: act.get("url").and_then(Value::as_str).map(str::to_owned),
                learn_more_url: act
                    .get("learnMoreUrl")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        let sign_in = entry
            .get("signIn")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let credential_expired = entry
            .get("credentialExpired")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let version = entry
            .get("init")
            .and_then(|v| v.get("version"))
            .and_then(Value::as_str)
            .and_then(safe_version)
            .or_else(|| {
                entry
                    .get("version")
                    .and_then(Value::as_str)
                    .and_then(safe_version)
            });
        out.insert(
            id.clone(),
            CachedAgentRecord {
                account,
                limits,
                limits_error,
                limits_error_action,
                sign_in,
                credential_expired,
                version,
            },
        );
    }
    Ok(out)
}

fn parse_account(raw: &Value) -> Option<CachedAccount> {
    let obj = raw.as_object()?;
    let kind = obj.get("kind")?.as_str()?;
    if !matches!(kind, "account" | "api_key" | "external" | "gateway") {
        return None;
    }
    let label = safe_text(obj.get("label")?.as_str()?, 128)?;
    Some(CachedAccount {
        kind: kind.to_owned(),
        label,
    })
}

fn parse_limit(raw: &Value) -> Option<CachedLimit> {
    let obj = raw.as_object()?;
    let _window = safe_text(obj.get("window")?.as_str()?, 64)?;
    let _label = safe_text(obj.get("label")?.as_str()?, 96)?;
    let state = obj.get("state")?.as_str()?;
    if !matches!(state, "ok" | "warning" | "reached") {
        return None;
    }
    let used_percent = match obj.get("usedPercent") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let f = v.as_f64()?;
            if !f.is_finite() {
                return None;
            }
            Some(f.clamp(0.0, 100.0))
        }
    };
    let resets_at = match obj.get("resetsAt") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let f = v.as_f64()?;
            if !f.is_finite() {
                return None;
            }
            Some(f.trunc() as i64)
        }
    };
    let _observed_at = obj
        .get("observedAt")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)?
        .trunc() as i64;
    let extra_usage = obj
        .get("extraUsage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let models = obj
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(CachedLimit {
        used_percent,
        resets_at,
        state: state.to_owned(),
        extra_usage,
        models,
    })
}

pub(super) fn load_agent_options(
    profile: &Path,
) -> Result<HashMap<String, CachedAgentOptions>, &'static str> {
    let doc = match read_state_json(profile, "agent-options.json") {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(HashMap::new()),
        Err("operation_restricted") => return Err("operation_restricted"),
        Err(_) => return Ok(HashMap::new()),
    };
    Ok(parse_agent_options_doc(&doc))
}

pub(super) fn parse_agent_options_doc(doc: &Value) -> HashMap<String, CachedAgentOptions> {
    let Some(obj) = doc.as_object() else {
        return HashMap::new();
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return HashMap::new();
    }
    let Some(agents) = obj.get("agents").and_then(Value::as_object) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let config: Vec<RichConfigOption> = entry
            .get("config")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_config_option).collect())
            .unwrap_or_default();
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
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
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
        let observed_at = entry
            .get("observedAt")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.trunc() as i64);
        let new_models = entry
            .get("newModels")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        out.insert(
            id.clone(),
            CachedAgentOptions {
                config,
                levels,
                no_levels,
                pinned,
                observed_at,
                new_models,
            },
        );
    }
    out
}

fn parse_config_option(raw: &Value) -> Option<RichConfigOption> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let category = obj.get("category")?.as_str()?;
    if !matches!(
        category,
        "mode" | "model" | "model_config" | "thought_level" | "other"
    ) {
        return None;
    }
    if obj.get("type")?.as_str()? != "select" {
        return None;
    }
    let value = obj
        .get("value")
        .or_else(|| obj.get("currentValue"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let raw_choices = obj
        .get("choices")
        .or_else(|| obj.get("options"))
        .and_then(Value::as_array);
    let mut choices = Vec::new();
    if let Some(arr) = raw_choices {
        for item in arr {
            let Some(cobj) = item.as_object() else {
                continue;
            };
            let Some(cval) = cobj.get("value").and_then(Value::as_str) else {
                continue;
            };
            let cname = cobj.get("name").and_then(Value::as_str).unwrap_or(cval);
            choices.push(RichOptionChoice {
                value: cval.to_owned(),
                name: cname.to_owned(),
                shown_as: cobj
                    .get("shownAs")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                model_id: cobj
                    .get("modelId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                group: cobj.get("group").and_then(Value::as_str).map(str::to_owned),
                description: cobj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                context_window: cobj
                    .get("contextWindow")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v.round() as u64),
            });
        }
    }
    Some(RichConfigOption {
        id: id.to_owned(),
        category: category.to_owned(),
        value,
        choices,
    })
}

pub(super) fn load_agent_providers(
    profile: &Path,
) -> Result<HashMap<String, AgentProviderConfig>, &'static str> {
    let Some(doc) = read_state_json(profile, "agent-providers.json")? else {
        return Ok(HashMap::new());
    };
    let obj = doc.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let agents = obj
        .get("agents")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let entry = raw.as_object().ok_or(REQUEST_FAILED)?;
        let official_disabled = match entry.get("officialDisabled") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(REQUEST_FAILED),
        };
        let raw_bindings = entry
            .get("bindings")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?;
        if raw_bindings.len() > MAX_PROVIDERS {
            return Err(REQUEST_FAILED);
        }
        let mut bindings = Vec::new();
        let mut seen = HashSet::new();
        for item in raw_bindings {
            let bobj = item.as_object().ok_or(REQUEST_FAILED)?;
            let pid = bobj
                .get("providerId")
                .and_then(Value::as_str)
                .ok_or(REQUEST_FAILED)?;
            if !is_valid_provider_id(pid) {
                return Err(REQUEST_FAILED);
            }
            let convert = match bobj.get("convert") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(REQUEST_FAILED),
            };
            let main_model = match bobj.get("mainModel") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let t = s.trim();
                    if !t.is_empty() && is_valid_provider_model_id(t) {
                        Some(t.to_owned())
                    } else {
                        None
                    }
                }
                Some(_) => return Err(REQUEST_FAILED),
            };
            let terminal_enabled = bobj
                .get("terminal")
                .and_then(|t| t.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if seen.insert(pid.to_owned()) {
                bindings.push(ProviderBinding {
                    provider_id: pid.to_owned(),
                    main_model,
                    convert,
                    terminal_enabled,
                });
            }
        }
        out.insert(
            id.clone(),
            AgentProviderConfig {
                official_disabled,
                bindings,
            },
        );
    }
    Ok(out)
}

pub(super) fn load_providers(profile: &Path) -> Result<Vec<ProviderRecord>, &'static str> {
    let Some(doc) = read_state_json(profile, "providers.json")? else {
        return Ok(Vec::new());
    };
    let obj = doc.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    if obj.get("partial").and_then(Value::as_bool) == Some(true) {
        return Err(REQUEST_FAILED);
    }
    let list = obj
        .get("providers")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    if list.len() > MAX_PROVIDERS {
        return Err(REQUEST_FAILED);
    }
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    for raw in list {
        let pobj = raw.as_object().ok_or(REQUEST_FAILED)?;
        let id = pobj
            .get("id")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if !is_valid_provider_id(id) || !seen_ids.insert(id.to_owned()) {
            return Err(REQUEST_FAILED);
        }
        let disabled = match pobj.get("disabled") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(REQUEST_FAILED),
        };
        let models_picked = match pobj.get("modelsPicked") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(REQUEST_FAILED),
        };
        let raw_endpoints = pobj
            .get("endpoints")
            .and_then(Value::as_object)
            .ok_or(REQUEST_FAILED)?;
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
                        endpoints.insert(proto.clone(), trimmed.to_owned());
                    }
                }
                _ => return Err(REQUEST_FAILED),
            }
        }
        let raw_models = pobj
            .get("models")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?;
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
            if !seen_models.insert(mid.to_owned()) {
                continue;
            }
            let name = mobj
                .get("name")
                .and_then(Value::as_str)
                .and_then(|s| safe_text(s, 256))
                .filter(|s| !s.contains("://"));
            let enabled = mobj
                .get("enabled")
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
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let context_window = mobj
                .get("contextWindow")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.round() as u64);
            let codex_keeps_window = mobj
                .get("codexKeepsWindow")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let reasoning = mobj.get("reasoning").and_then(Value::as_bool);
            let reasoning_levels = mobj
                .get("reasoningLevels")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            models.push(ProviderModelRecord {
                id: mid.to_owned(),
                name,
                enabled,
                missing_upstream,
                protocols,
                context_window,
                codex_keeps_window,
                reasoning,
                reasoning_levels,
            });
        }
        let name = pobj
            .get("name")
            .and_then(Value::as_str)
            .and_then(|s| safe_text(s, 128))
            .filter(|s| !s.contains("://"))
            .unwrap_or_else(|| id.to_owned());
        out.push(ProviderRecord {
            id: id.to_owned(),
            name,
            disabled,
            models_picked,
            endpoints,
            models,
        });
    }
    Ok(out)
}

pub(super) fn load_agent_updates(
    profile: &Path,
) -> Result<HashMap<String, CachedAgentUpdate>, &'static str> {
    let doc = match read_state_json(profile, "agent-updates.json") {
        Ok(Some(v)) => v,
        Ok(None) => return Ok(HashMap::new()),
        Err("operation_restricted") => return Err("operation_restricted"),
        Err(_) => return Ok(HashMap::new()),
    };
    let Some(obj) = doc.as_object() else {
        return Ok(HashMap::new());
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Ok(HashMap::new());
    }
    let Some(agents) = obj.get("agents").and_then(Value::as_object) else {
        return Ok(HashMap::new());
    };
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let ran = entry
            .get("ran")
            .and_then(Value::as_str)
            .and_then(safe_version);
        let cli_version = entry
            .get("cli")
            .and_then(Value::as_str)
            .and_then(safe_version);
        out.insert(id.clone(), CachedAgentUpdate { ran, cli_version });
    }
    Ok(out)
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
    valid_wire_id(value, 256)
        && !value.chars().any(char::is_whitespace)
        && !value.starts_with(PROVIDER_MODEL_PREFIX)
        && !value.contains("://")
}

pub(super) fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |raw: &str| -> (Vec<u64>, Option<String>) {
        let stripped = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let no_build = stripped.split('+').next().unwrap_or(stripped);
        let (core, pre) = match no_build.split_once('-') {
            Some((c, p)) => (c, Some(p.to_owned())),
            None => (no_build, None),
        };
        let nums: Vec<u64> = core
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect();
        (nums, pre)
    };
    let (an, ap) = parse(a);
    let (bn, bp) = parse(b);
    let max_len = an.len().max(bn.len());
    for i in 0..max_len {
        let av = an.get(i).copied().unwrap_or(0);
        let bv = bn.get(i).copied().unwrap_or(0);
        if av != bv {
            return av.cmp(&bv);
        }
    }
    match (ap, bp) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(a_pre), Some(b_pre)) => {
            let a_parts: Vec<&str> = a_pre.split('.').collect();
            let b_parts: Vec<&str> = b_pre.split('.').collect();
            for (x, y) in a_parts.iter().zip(b_parts.iter()) {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                    _ => x.cmp(y),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            a_parts.len().cmp(&b_parts.len())
        }
    }
}
