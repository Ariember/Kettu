//! Untrusted profile state readers (`state/agents.json`, `state/agent-options.json`,
//! `state/agent-providers.json`, `state/agent-updates.json`) and credential/text sanitization.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::catalog::{
    MAX_PINNED_MODELS, harness_of, is_agent_id, is_full_access_mode, is_start_mode,
    is_unrestricted_sandbox_mode, is_valid_agy_model_id, mode_look,
};

const MAX_STATE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ENTRY_ID_CHARS: usize = 256;
const MAX_LEVELS: usize = 200;
const MAX_PROXY_URL_CHARS: usize = 4096;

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
    pub(crate) remembered: HashMap<String, String>,
    pub(crate) defaults: Option<HashMap<String, HashMap<String, String>>>,
    pub(crate) provisional: bool,
    pub(crate) pinned: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CachedAgentProviderConfig {
    pub(crate) official_disabled: bool,
    pub(crate) has_bindings: bool,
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
    let path = profile.join("state").join(filename);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return ReadOutcome::Missing,
        Err(_) => return ReadOutcome::Invalid,
    };
    if !meta.is_file() || meta.len() > MAX_STATE_FILE_BYTES {
        return ReadOutcome::Invalid;
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return ReadOutcome::Invalid;
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => ReadOutcome::Loaded(value),
        Err(_) => ReadOutcome::Invalid,
    }
}

/// Loads profile state files with fail-closed behavior for `state/agent-providers.json`.
pub(crate) fn load_profile_cache(profile: &Path) -> Result<ProfileCache, &'static str> {
    let mut cache = ProfileCache::default();

    // `agent-providers.json` controls `officialDisabled`: never guess if corrupt/unreadable.
    match read_state_json(profile, "agent-providers.json") {
        ReadOutcome::Missing => {}
        ReadOutcome::Invalid => return Err("needs_host"),
        ReadOutcome::Loaded(val) => {
            cache.providers = parse_agent_providers_file(&val).ok_or("needs_host")?;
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
        let Some(entry) = raw.as_object() else {
            return None;
        };
        let bindings = entry.get("bindings")?.as_array()?;
        let has_bindings = bindings.iter().any(|item| {
            item.as_object()
                .and_then(|o| o.get("providerId"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
        });
        let official_disabled = entry
            .get("officialDisabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.insert(
            id.clone(),
            CachedAgentProviderConfig {
                official_disabled,
                has_bindings,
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
    project_models_from_config(
        agent_id,
        &entry.config,
        Some(&entry.remembered),
        entry.defaults.as_ref(),
        entry.provisional,
        official_disabled,
        custom_models,
        project_key,
    )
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
    let candidate = remembered
        .and_then(|rem| rem.get(&option.id).map(String::as_str))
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

/// Returns `Ok(true)` when the agent requires a custom proxy managed by the host service,
/// `Err("needs_host")` when proxy configuration is malformed, and `Ok(false)` otherwise.
pub(crate) fn is_custom_proxy_configured(
    root: &Value,
    agent_proxy: Option<&Value>,
) -> Result<bool, &'static str> {
    let sanitized = sanitize_agent_proxy(agent_proxy).ok_or("needs_host")?;
    let mode = sanitized
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("needs_host")?;
    if mode == "custom" {
        return Ok(true);
    }
    if mode == "follow"
        && let Some(global_proxy) = root.get("proxy")
        && !global_proxy.is_null()
    {
        let global_obj = global_proxy.as_object().ok_or("needs_host")?;
        if global_obj.get("mode").and_then(Value::as_str) == Some("custom") {
            return Ok(true);
        }
    }
    Ok(false)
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
