//! Read-only desktop agent discovery, cached model/mode projection, and safe
//! `settings.agentsOverview` generation without spawning CLIs or accessing the network.

mod cache;
pub(super) mod catalog;
mod detect;
mod launch;
mod overview;
mod probe;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

pub(super) use cache::contains_secret_pattern;
pub use cache::remember_model;
use cache::{load_profile_cache, project_live_models, project_live_modes, safe_text};
use catalog::{
    AGENT_COLORS, AGENT_NAME_CHARS, CATALOG, find_harness, harness_of, is_agent_id,
    is_retired_harness, is_trackable_builtin_agent, sort_agent_ids,
};
use detect::{DetectEnv, Detector, HarnessDetection};

const MAX_ADDED_AGENTS: usize = 256;
const MAX_LIST_ITEMS: usize = 512;

#[derive(Clone, Debug, Default)]
pub(crate) struct HarnessSettingsEntry {
    pub(crate) name: Option<String>,
    pub(crate) binary_path: Option<String>,
    pub(crate) config_dir: Option<String>,
    pub(crate) hidden: bool,
    pub(crate) enabled: Option<bool>,
    pub(crate) uninstalled: bool,
    pub(crate) auto_update: Option<bool>,
}

#[derive(Clone, Debug)]
pub(crate) struct AddedAgentEntry {
    pub(crate) id: String,
    pub(crate) harness_id: &'static str,
    pub(crate) name: String,
    pub(crate) config_dir: String,
    pub(crate) color: Option<String>,
    pub(crate) shared_config: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct RegisteredAgent {
    pub(crate) harness_id: &'static str,
    pub(crate) name: String,
    pub(crate) is_default: bool,
    pub(crate) config_dir: Option<String>,
    pub(crate) color: Option<String>,
    pub(crate) shared_config: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParsedSettings {
    pub(crate) agent_registration_version: Option<u64>,
    pub(crate) has_agents_key: bool,
    pub(crate) agents: HashMap<String, HarnessSettingsEntry>,
    pub(crate) added_agents: Vec<AddedAgentEntry>,
    pub(crate) disabled_agents: HashSet<String>,
    pub(crate) agent_order: Vec<String>,
    pub(crate) start_modes: HashMap<String, String>,
    pub(crate) agent_proxies: HashMap<String, Value>,
    pub(crate) custom_models: HashMap<String, Vec<String>>,
    pub(crate) default_agent: Option<String>,
    pub(crate) invalid_default: bool,
    pub(crate) pi_permission_modes: bool,
}

/// Builds a `v: 1`, `op: "agents"` wire frame from `profile` state caches, local
/// read-only PATH/install discovery, and raw `settings.json` (or `{}`).
///
/// Never spawns external executables, never performs network I/O, never invents
/// signed-in state, and never exposes credentials or real filesystem paths in errors.
pub fn agents(profile: &Path, settings: &Value) -> Result<Value, &'static str> {
    let env = DetectEnv::from_process(profile);
    agents_with_env(profile, settings, &env)
}

/// Builds a safe, credential-free `settings.agentsOverview` payload matching the
/// desktop preview and Rust settings structs, or `None` when the normal host service
/// must handle the request.
pub fn overview(profile: &Path, settings: &Value) -> Option<Value> {
    let env = DetectEnv::from_process(profile);
    overview::build_overview(profile, settings, &env)
}

/// Explicitly probes a single local agent (`codex` via `codex app-server` or
/// `antigravity` via `agy acp`) in read-only mode to discover live models, modes,
/// and authentication/account state, returning a single validated `LiveAgent` wire
/// object while retaining cached fallback semantics and bounded process cleanup.
///
/// Never runs automatically during `agents()` or `overview()`, never runs a prompt,
/// and validates agent isolation and provider settings before spawning any process.
pub fn refresh(
    profile: &Path,
    settings: &Value,
    agent: &str,
    project: Option<&Path>,
) -> Result<Value, &'static str> {
    let mut row = probe::refresh(profile, settings, agent, project)?;
    // A probe may report a cached binding. Re-project it against the current
    // library so a held key or a disabled route cannot be selected.
    let mut had_provider = false;
    if let Some(models) = row["models"].as_array_mut() {
        models.retain(|entry| {
            let managed = entry["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("kettu-provider:"));
            had_provider |= managed;
            !managed
        });
    }
    if had_provider {
        if row["model"]
            .as_str()
            .is_some_and(|id| id.starts_with("kettu-provider:"))
        {
            row["model"] = Value::Null;
        }
        super::providers::Choices::default().append(profile, agent, &mut row)?;
    }
    Ok(row)
}

/// Resolves a trusted absolute executable and launch arguments for native `runtime::Turn`
/// execution from `settings` and read-only local installation discovery without spawning
/// any process or widening permissions.
pub fn launch(
    settings: &Value,
    agent: &str,
    mode: Option<&str>,
    resume: Option<&str>,
) -> Result<(PathBuf, Vec<String>), &'static str> {
    launch::launch(settings, agent, mode, resume)
}

/// An agent program, private process environment and model choice resolved together.
/// This object is deliberately neither serializable nor printable.
pub struct TurnLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub environment: super::runtime::Environment,
    pub provider: Option<super::providers::Launch>,
    pub model: Option<String>,
}

/// Defaults apply only to new, unpinned requests. An existing session must
/// keep its recorded account, even when the user has changed the default.
pub fn launch_turn(
    profile: &Path,
    settings: &Value,
    agent: &str,
    model: Option<&str>,
    mode: Option<&str>,
    resume: Option<&str>,
    use_default: bool,
) -> Result<TurnLaunch, &'static str> {
    let cache = load_profile_cache(profile)?;
    let assignment = cache.providers.get(agent);
    let provider = if model.is_none() && use_default && resume.is_none() && assignment.is_some() {
        super::providers::default_launch(profile, agent)?
    } else {
        super::providers::resolve_launch(profile, agent, model)?
    };
    if provider.is_none() && assignment.is_some_and(|p| p.official_disabled) {
        return Err("official_account_disabled");
    }
    let model = match &provider {
        Some(route) => Some(
            route.selection["model"]
                .as_str()
                .ok_or("invalid_model")?
                .to_owned(),
        ),
        None => model.map(str::to_owned),
    };
    let env = DetectEnv::from_process(profile);
    let (program, mut args) = launch::launch_with_env(settings, agent, mode, resume, &env)?;
    if provider.is_some()
        && harness_of(agent) == "antigravity"
        && let Some(i) = args.iter().position(|arg| arg == "--gemini-dir")
    {
        // The gateway gets its own session directory rather than the signed-in account.
        args.drain(i..i + 2);
    }
    let environment = launch::environment(settings, agent)?;
    Ok(TurnLaunch {
        program,
        args,
        environment,
        provider,
        model,
    })
}

/// Account probes without a process environment channel cannot reproduce
/// isolated CLI settings or a managed provider. Refuse to switch identities.
pub fn launch_local(
    profile: &Path,
    settings: &Value,
    agent: &str,
    mode: Option<&str>,
    resume: Option<&str>,
) -> Result<(PathBuf, Vec<String>), &'static str> {
    let resolved = launch_turn(profile, settings, agent, None, mode, resume, true)?;
    if resolved.provider.is_some() {
        return Err("provider_account_required");
    }
    if !resolved.environment.is_empty() {
        return Err("agent_environment_required");
    }
    Ok((resolved.program, resolved.args))
}

fn agents_with_env(
    profile: &Path,
    settings_val: &Value,
    env: &DetectEnv,
) -> Result<Value, &'static str> {
    let settings = parse_settings(settings_val)?;
    if settings.invalid_default {
        return Err("unsupported_agent");
    }
    if has_legacy_unmigrated_state(profile, &settings) {
        return Err("migration_required");
    }
    let cache = load_profile_cache(profile)?;

    let reg = registered_agents(&settings);
    let mut visible_ids: Vec<String> = reg
        .keys()
        .filter(|id| !settings.disabled_agents.contains(*id))
        .cloned()
        .collect();
    sort_agent_ids(&mut visible_ids, &settings.agent_order);

    let mut detector = Detector::new(env);
    let mut detections: HashMap<&'static str, HarnessDetection> = HashMap::new();
    let mut live_agents = Vec::with_capacity(visible_ids.len());
    let mut provider_choices = super::providers::Choices::default();
    let mut discovering = !visible_ids.is_empty() && cache.cache_corrupt;

    for id in visible_ids {
        let info = &reg[&id];
        let Some(spec) = find_harness(info.harness_id) else {
            continue;
        };
        let det = detections.entry(spec.id).or_insert_with(|| {
            let entry = settings.agents.get(spec.id);
            let uninstalled = entry.is_some_and(|e| e.uninstalled);
            let binary_override = entry.and_then(|e| e.binary_path.as_deref());
            detector.detect(spec, binary_override, uninstalled)
        });

        let provider_cfg = cache.providers.get(&id);
        let official_disabled = provider_cfg.is_some_and(|p| p.official_disabled);
        let has_bindings = provider_cfg.is_some_and(|p| p.has_bindings);

        let pinned_provider = provider_cfg.is_some_and(|cfg| {
            matches!(
                cfg.default_selection.as_ref(),
                Some(cache::CachedDefaultSelection::Provider { .. })
            )
        });
        let state = if (official_disabled || pinned_provider) && !has_bindings {
            "unavailable"
        } else if det.installed || (spec.id == "codex" && det.ambiguous_shim) {
            // Never invent signed-in or running state from disk alone.
            "unchecked"
        } else {
            "missing"
        };

        let cached_opts = cache.options.get(&id);
        if state == "unchecked"
            || has_bindings
            || (det.installed && cached_opts.is_none_or(|o| o.provisional))
        {
            discovering = true;
        }

        let custom_models = settings
            .custom_models
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let models = project_live_models(&id, cached_opts, official_disabled, custom_models);
        let start_mode = settings.start_modes.get(&id).map(String::as_str);
        let modes = project_live_modes(&id, cached_opts, start_mode, settings.pi_permission_modes);

        let name = safe_text(&info.name, 80).unwrap_or_else(|| id.clone());
        let mut agent_obj = Map::new();
        agent_obj.insert("id".to_string(), Value::String(id));
        agent_obj.insert("name".to_string(), Value::String(name));
        agent_obj.insert("state".to_string(), Value::String(state.to_string()));
        agent_obj.insert("models".to_string(), Value::Array(models.choices));
        if let Some(start) = models.custom_model_start {
            agent_obj.insert("customModelStart".to_string(), json!(start));
        }
        agent_obj.insert("modes".to_string(), Value::Array(modes.choices));
        if let Some(model) = models.value {
            agent_obj.insert("model".to_string(), Value::String(model));
        }
        if let Some(mode) = modes.value {
            agent_obj.insert("mode".to_string(), Value::String(mode));
        }
        let mut agent = Value::Object(agent_obj);
        if has_bindings {
            let id = agent["id"].as_str().ok_or("invalid_settings")?.to_owned();
            provider_choices.append(profile, &id, &mut agent)?;
            if let Some(entry) = cached_opts {
                entry.restore_provider_model(&mut agent, provider_cfg);
            }
        }
        live_agents.push(agent);
    }

    let mut frame = Map::new();
    frame.insert("v".to_string(), json!(1));
    frame.insert("op".to_string(), Value::String("agents".to_string()));
    frame.insert("agents".to_string(), Value::Array(live_agents));
    if discovering {
        frame.insert("discovering".to_string(), Value::Bool(true));
    }
    if let Some(default_agent) = settings.default_agent {
        frame.insert("defaultAgent".to_string(), Value::String(default_agent));
    }
    Ok(Value::Object(frame))
}

pub(crate) fn has_legacy_unmigrated_state(profile: &Path, settings: &ParsedSettings) -> bool {
    if settings.agent_registration_version == Some(1) || settings.has_agents_key {
        return false;
    }
    let state_dir = profile.join("state");
    state_dir.join("sessions.json").is_file() || state_dir.join("routines.json").is_file()
}

pub(crate) fn parse_settings(raw: &Value) -> Result<ParsedSettings, &'static str> {
    let Some(root) = raw.as_object() else {
        return Err("invalid_settings");
    };
    if let Some(ver) = root.get("version")
        && ver.as_u64() != Some(1)
    {
        return Err("unsupported_settings_version");
    }

    let mut out = ParsedSettings::default();
    if let Some(reg_ver) = root.get("agentRegistrationVersion") {
        if reg_ver.as_u64() != Some(1) {
            return Err("unsupported_settings_version");
        }
        out.agent_registration_version = Some(1);
    }

    if let Some(raw_agents) = root.get("agents").and_then(Value::as_object) {
        out.has_agents_key = true;
        for (id, entry_val) in raw_agents {
            let Some(entry_obj) = entry_val.as_object() else {
                continue;
            };
            if id == "pi" && entry_obj.get("permissionModes").and_then(Value::as_bool) == Some(true)
            {
                out.pi_permission_modes = true;
            }
            if find_harness(id).is_none() {
                continue;
            }
            let entry = HarnessSettingsEntry {
                name: entry_obj
                    .get("name")
                    .and_then(Value::as_str)
                    .and_then(|s| safe_text(s, AGENT_NAME_CHARS)),
                binary_path: entry_obj
                    .get("binaryPath")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 32_767 && !s.chars().any(char::is_control)
                    })
                    .map(ToString::to_string),
                config_dir: entry_obj
                    .get("configDir")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 32_767 && !s.chars().any(char::is_control)
                    })
                    .map(ToString::to_string),
                hidden: entry_obj
                    .get("hidden")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                enabled: entry_obj.get("enabled").and_then(Value::as_bool),
                uninstalled: entry_obj
                    .get("uninstalled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                auto_update: entry_obj.get("autoUpdate").and_then(Value::as_bool),
            };
            out.agents.insert(id.clone(), entry);
        }
    }

    if let Some(raw_added) = root.get("addedAgents").and_then(Value::as_array) {
        let mut seen = HashSet::new();
        for item in raw_added.iter().take(MAX_ADDED_AGENTS) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !is_trackable_builtin_agent(id) || !id.contains('~') || !seen.insert(id.to_string())
            {
                continue;
            }
            let Some(spec) = find_harness(harness_of(id)) else {
                continue;
            };
            if !spec.multi_agent {
                continue;
            }
            let Some(config_dir) = obj.get("configDir").and_then(Value::as_str) else {
                continue;
            };
            if config_dir.trim().is_empty() {
                continue;
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .and_then(|s| safe_text(s, AGENT_NAME_CHARS))
                .unwrap_or_else(|| spec.name.to_string());
            let color = obj
                .get("color")
                .and_then(Value::as_str)
                .filter(|c| AGENT_COLORS.contains(c))
                .map(ToString::to_string);
            let shared_config = obj
                .get("sharedConfig")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            out.added_agents.push(AddedAgentEntry {
                id: id.to_string(),
                harness_id: spec.id,
                name,
                config_dir: config_dir.trim().to_string(),
                color,
                shared_config,
            });
        }
    }

    if let Some(raw_disabled) = root.get("disabledAgents").and_then(Value::as_array) {
        for item in raw_disabled.iter().take(MAX_LIST_ITEMS) {
            if let Some(id) = item.as_str()
                && is_agent_id(id)
            {
                out.disabled_agents.insert(id.to_string());
            }
        }
    }

    if let Some(raw_order) = root.get("agentOrder").and_then(Value::as_array) {
        for item in raw_order.iter().take(MAX_LIST_ITEMS) {
            if let Some(id) = item.as_str()
                && is_agent_id(id)
                && !out.agent_order.iter().any(|existing| existing == id)
            {
                out.agent_order.push(id.to_string());
            }
        }
    }

    if let Some(raw_modes) = root.get("startModes").and_then(Value::as_object) {
        for (id, val) in raw_modes {
            if is_trackable_builtin_agent(id)
                && let Some(mode) = val.as_str()
            {
                out.start_modes.insert(id.clone(), mode.to_string());
            }
        }
    }

    if let Some(raw_proxies) = root.get("agentProxies").and_then(Value::as_object) {
        for (id, val) in raw_proxies {
            if is_trackable_builtin_agent(id) {
                out.agent_proxies.insert(id.clone(), val.clone());
            }
        }
    }

    if let Some(raw_custom) = root
        .get("workflow")
        .and_then(Value::as_object)
        .and_then(|w| w.get("customModels"))
        .and_then(Value::as_object)
    {
        for (id, list_val) in raw_custom {
            if !is_trackable_builtin_agent(id) {
                continue;
            }
            if let Some(arr) = list_val.as_array() {
                let models: Vec<String> = arr
                    .iter()
                    .take(MAX_LIST_ITEMS)
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect();
                if !models.is_empty() {
                    out.custom_models.insert(id.clone(), models);
                }
            }
        }
    }

    if let Some(general) = root.get("general").and_then(Value::as_object) {
        let explicit = general
            .get("defaultAgent")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let unset_mode = general
            .get("defaultAgentUnset")
            .and_then(Value::as_str)
            .unwrap_or("last");
        let last_used = general
            .get("lastUsedAgent")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let chosen = if let Some(id) = explicit {
            Some(id)
        } else if unset_mode == "last" {
            last_used
        } else {
            None
        };

        if let Some(id) = chosen
            && is_agent_id(id)
            && harness_of(id) != "fake-agent"
            && !is_retired_harness(id)
        {
            if harness_of(id) == "external" {
                out.invalid_default = true;
            } else {
                out.default_agent = Some(id.to_string());
            }
        }
    }

    Ok(out)
}

pub(crate) fn registered_agents(settings: &ParsedSettings) -> HashMap<String, RegisteredAgent> {
    let mut map = HashMap::new();
    for spec in CATALOG {
        let Some(entry) = settings.agents.get(spec.id) else {
            continue;
        };
        if entry.enabled != Some(true) || entry.hidden || entry.uninstalled {
            continue;
        }
        let name = entry.name.clone().unwrap_or_else(|| spec.name.to_string());
        map.insert(
            spec.id.to_string(),
            RegisteredAgent {
                harness_id: spec.id,
                name,
                is_default: true,
                config_dir: entry.config_dir.clone(),
                color: None,
                shared_config: false,
            },
        );
    }

    for (index, added) in settings.added_agents.iter().enumerate() {
        let parent_uninstalled = settings
            .agents
            .get(added.harness_id)
            .is_some_and(|e| e.uninstalled);
        if parent_uninstalled {
            continue;
        }
        let color = added
            .color
            .clone()
            .unwrap_or_else(|| AGENT_COLORS[index % AGENT_COLORS.len()].to_string());
        map.insert(
            added.id.clone(),
            RegisteredAgent {
                harness_id: added.harness_id,
                name: added.name.clone(),
                is_default: false,
                config_dir: Some(added.config_dir.clone()),
                color: Some(color),
                shared_config: added.shared_config,
            },
        );
    }

    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-desktop-agents-test-{}-{}-{}",
                std::process::id(),
                label,
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(path, content).expect("write test file");
    }

    fn make_exec(path: &Path) {
        write_file(path, "stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(path, perms).unwrap();
        }
    }

    fn synthetic_env(root: &Path, bin_dirs: Vec<PathBuf>, is_windows: bool) -> DetectEnv {
        let harnesses = root.join("harnesses");
        DetectEnv {
            is_windows,
            arch: "x86_64".to_string(),
            path_dirs: bin_dirs
                .into_iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect(),
            path_exts: if is_windows {
                vec![
                    ".COM".to_string(),
                    ".EXE".to_string(),
                    ".BAT".to_string(),
                    ".CMD".to_string(),
                ]
            } else {
                Vec::new()
            },
            user_profile: Some(root.join("user").to_string_lossy().to_string()),
            local_app_data: Some(root.join("local").to_string_lossy().to_string()),
            home: Some(root.join("user").to_string_lossy().to_string()),
            codex_home: None,
            claude_executable: None,
            codex_path: None,
            zcode_executable: None,
            harnesses_dirs: vec![harnesses],
        }
    }

    #[test]
    fn empty_profile_returns_empty_agents_and_valid_overview() {
        let tmp = TempDir::new("empty");
        let env = synthetic_env(tmp.path(), vec![], cfg!(windows));

        let frame = agents_with_env(tmp.path(), &json!({}), &env).expect("empty profile succeeds");
        assert_eq!(frame["v"], 1);
        assert_eq!(frame["op"], "agents");
        assert_eq!(frame["agents"], json!([]));
        assert!(frame.get("discovering").is_none());
        assert!(frame.get("defaultAgent").is_none());

        let ov = overview::build_overview(tmp.path(), &json!({}), &env).expect("overview succeeds");
        assert_eq!(ov["agents"], json!([]));
        assert_eq!(ov["addable"], json!([]));
        assert_eq!(ov["idleRelease"], Value::Null);
        assert_eq!(ov["environment"], Value::Null);
        assert_eq!(ov["piPermissionModes"], false);
        assert_eq!(ov["maxPinnedModels"], 8);
        assert_eq!(ov["harnesses"].as_array().unwrap().len(), CATALOG.len());
    }

    #[test]
    fn invalid_settings_and_unmigrated_legacy_profile_delegate() {
        let tmp = TempDir::new("legacy");
        let env = synthetic_env(tmp.path(), vec![], cfg!(windows));

        assert_eq!(
            agents_with_env(tmp.path(), &json!(null), &env),
            Err("invalid_settings")
        );
        assert!(overview::build_overview(tmp.path(), &json!([]), &env).is_none());
        assert_eq!(
            agents_with_env(tmp.path(), &json!({ "version": 2 }), &env),
            Err("unsupported_settings_version")
        );

        write_file(
            &tmp.path().join("state/sessions.json"),
            r#"{"version":1,"sessions":[]}"#,
        );
        assert_eq!(
            agents_with_env(tmp.path(), &json!({ "version": 1 }), &env),
            Err("migration_required")
        );
        assert!(overview::build_overview(tmp.path(), &json!({ "version": 1 }), &env).is_none());
    }

    #[test]
    fn orders_visible_agents_respects_disabled_hidden_uninstalled_and_default_agent() {
        let tmp = TempDir::new("ordering");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        make_exec(&bin.join(format!("codex{ext}")));
        make_exec(&bin.join(format!("pi{ext}")));
        make_exec(&bin.join(format!("opencode{ext}")));
        let env = synthetic_env(tmp.path(), vec![bin], is_win);

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "general": {
                "defaultAgent": null,
                "defaultAgentUnset": "last",
                "lastUsedAgent": "codex~work"
            },
            "agents": {
                "codex": { "enabled": true, "name": "Main Codex" },
                "pi": { "enabled": true },
                "opencode": { "enabled": true, "hidden": true },
                "gemini": { "enabled": true, "uninstalled": true },
                "fake-agent": { "enabled": true }
            },
            "addedAgents": [
                {
                    "id": "codex~work",
                    "name": "Work Codex",
                    "configDir": "/secret/path/never/exposed",
                    "created": true,
                    "color": "violet"
                }
            ],
            "disabledAgents": ["pi"],
            "agentOrder": ["codex~work", "codex", "pi"]
        });

        let frame = agents_with_env(tmp.path(), &settings, &env).expect("agents succeeds");
        let list = frame["agents"].as_array().unwrap();
        let ids: Vec<&str> = list.iter().map(|a| a["id"].as_str().unwrap()).collect();
        // Disabled (`pi`), hidden (`opencode`), uninstalled (`gemini`), and `fake-agent` are excluded.
        assert_eq!(ids, vec!["codex~work", "codex"]);
        assert_eq!(list[0]["name"], "Work Codex");
        assert_eq!(list[1]["name"], "Main Codex");
        // Disk-discovered agents must stay unchecked, never falsely signed-in/available.
        assert_eq!(list[0]["state"], "unchecked");
        assert_eq!(list[1]["state"], "unchecked");
        assert_eq!(frame["discovering"], true);
        assert_eq!(frame["defaultAgent"], "codex~work");
        assert!(!frame.to_string().contains("/secret/path"));

        // Overview keeps disabled registered agents (`pi`) with `disabled: true` and `signedIn: false`.
        let ov = overview::build_overview(tmp.path(), &settings, &env).expect("overview succeeds");
        let ov_agents = ov["agents"].as_array().unwrap();
        let ov_ids: Vec<&str> = ov_agents
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        assert_eq!(ov_ids, vec!["codex~work", "codex", "pi"]);
        assert_eq!(ov_agents[0]["color"], "violet");
        assert_eq!(ov_agents[0]["isDefault"], false);
        assert_eq!(ov_agents[2]["disabled"], true);
        assert_eq!(ov_agents[0]["signedIn"], false);
        assert_eq!(ov_agents[0]["apiKeySet"], Value::Null);
        assert!(!ov.to_string().contains("/secret/path"));
    }

    #[test]
    fn projects_cached_models_modes_custom_models_and_sanitizes_untrusted_entries() {
        let tmp = TempDir::new("cache");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        make_exec(&bin.join(format!("codex{ext}")));
        make_exec(&bin.join(format!("agy{ext}")));
        let env = synthetic_env(tmp.path(), vec![bin], is_win);

        write_file(
            &tmp.path().join("state/agent-options.json"),
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "config": [
                            {
                                "id": "model",
                                "name": "Model",
                                "category": "model",
                                "type": "select",
                                "value": "gpt-6-sol",
                                "choices": [
                                    { "value": "gpt-6-sol", "name": "GPT-6 Sol" },
                                    { "value": "kettu-provider:p1/m1", "name": "Provider Model" },
                                    { "value": "sk-1234567890abcdef123456", "name": "Leaked Key" }
                                ]
                            },
                            {
                                "id": "mode",
                                "name": "Mode",
                                "category": "mode",
                                "type": "select",
                                "value": "read-only",
                                "choices": [
                                    { "value": "read-only", "name": "Read only" },
                                    { "value": "workspace-write", "name": "Accept edits" },
                                    { "value": "agent-full-access", "name": "Full access" }
                                ]
                            }
                        ],
                        "remembered": { "model": "gpt-6-sol" },
                        "levels": {
                            "gpt-6-sol": {
                                "id":"effort","category":"thought_level","name":"Effort",
                                "type":"select","value":"medium",
                                "choices":[{"value":"medium","name":"Medium"}]
                            },
                            "my-relay-model": {
                                "id":"effort","category":"thought_level","name":"Effort",
                                "type":"select","value":"high",
                                "choices":[{"value":"high","name":"High"}]
                            }
                        },
                        "noLevels": ["my-relay-model"],
                        "pinned": ["gpt-6-sol"]
                    },
                    "antigravity": {
                        "config": [
                            {
                                "id": "model",
                                "name": "Model",
                                "category": "model",
                                "type": "select",
                                "value": "gemini-3",
                                "choices": [
                                    { "value": "MODEL_PLACEHOLDER_M1", "name": "Placeholder" },
                                    { "value": "none", "name": "None" },
                                    { "value": "gemini-3", "name": "Gemini 3" }
                                ]
                            }
                        ],
                        "remembered": {}
                    }
                }
            })
            .to_string(),
        );

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "codex": { "enabled": true },
                "antigravity": { "enabled": true }
            },
            "startModes": {
                "codex": "workspace-write"
            },
            "workflow": {
                "customModels": {
                    "codex": ["my-relay-model", "kettu-provider:bad/1"]
                }
            }
        });

        let frame = agents_with_env(tmp.path(), &settings, &env).expect("agents succeeds");
        let list = frame["agents"].as_array().unwrap();
        let codex = list.iter().find(|a| a["id"] == "codex").unwrap();
        assert_eq!(codex["model"], "gpt-6-sol");
        assert_eq!(codex["customModelStart"], 1);
        let codex_models = codex["models"].as_array().unwrap();
        assert_eq!(codex_models.len(), 2);
        assert_eq!(codex_models[0]["id"], "gpt-6-sol");
        assert_eq!(codex_models[0]["defaultEffort"], "Medium");
        assert!(codex_models[1].get("defaultEffort").is_none());
        assert_eq!(codex_models[1]["id"], "my-relay-model");
        assert_eq!(codex_models[1]["name"], "Custom/my-relay-model");
        assert_eq!(codex["mode"], "workspace-write");
        let codex_modes = codex["modes"].as_array().unwrap();
        assert_eq!(codex_modes[1]["look"], "edits");
        assert_eq!(codex_modes[2]["look"], "full");
        assert_eq!(codex_modes[2]["fullAccess"], true);

        let agy = list.iter().find(|a| a["id"] == "antigravity").unwrap();
        let agy_models = agy["models"].as_array().unwrap();
        assert_eq!(agy_models.len(), 1);
        assert_eq!(agy_models[0]["id"], "gemini-3");
    }

    #[test]
    fn enforces_official_disabled_provider_fail_closed_and_proxy_credential_stripping() {
        let tmp = TempDir::new("security");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        make_exec(&bin.join(format!("codex{ext}")));
        let env = synthetic_env(tmp.path(), vec![bin], is_win);

        // Corrupt agent-providers.json must fail closed.
        write_file(&tmp.path().join("state/agent-providers.json"), "{not-json");
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            agents_with_env(tmp.path(), &settings, &env),
            Err("invalid_provider_state")
        );
        assert!(overview::build_overview(tmp.path(), &settings, &env).is_none());

        // A binding that has no provider record must not enable the official account.
        write_file(
            &tmp.path().join("state/agent-providers.json"),
            &json!({
                "version": 1,
                "legacyMigrated": true,
                "agents": {
                    "codex": {
                        "officialDisabled": true,
                        "bindings": [{ "providerId": "p1" }]
                    }
                }
            })
            .to_string(),
        );
        assert_eq!(
            agents_with_env(tmp.path(), &settings, &env),
            Err("provider_unavailable")
        );

        // Custom proxy credentials must be stripped in overview; invalid custom proxy returns None.
        write_file(
            &tmp.path().join("state/agent-providers.json"),
            &json!({ "version": 1, "legacyMigrated": true, "agents": {} }).to_string(),
        );
        let proxy_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "agentProxies": {
                "codex": {
                    "mode": "custom",
                    "url": "http://alice:supersecret@proxy.example.com:8080/",
                    "noProxy": "localhost"
                }
            }
        });
        let ov = overview::build_overview(tmp.path(), &proxy_settings, &env).expect("overview ok");
        let proxy = &ov["agents"][0]["proxy"];
        assert_eq!(proxy["mode"], "custom");
        assert_eq!(proxy["url"], "http://proxy.example.com:8080");
        assert_eq!(proxy["authenticated"], true);
        assert!(!ov.to_string().contains("supersecret"));
        assert!(!ov.to_string().contains("alice"));

        let bad_socks = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "agentProxies": {
                "codex": {
                    "mode": "custom",
                    "url": "socks5://user:pass@127.0.0.1:1080",
                    "noProxy": ""
                }
            }
        });
        assert!(overview::build_overview(tmp.path(), &bad_socks, &env).is_none());
    }

    #[test]
    fn claude_cli_uses_linked_sdk_and_rejects_unsafe_compat_packages() {
        let tmp = TempDir::new("sdk");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        make_exec(&bin.join(format!("claude{ext}")));

        // Partial install and path-traversal entry must not count as installed.
        let partial = tmp.path().join("harnesses/claude-code/.partial-1");
        write_file(
            &partial.join("installed.json"),
            r#"{"package":"@anthropic-ai/claude-agent-sdk","version":"0.3.314","installedAt":1}"#,
        );
        let bad_ver = tmp.path().join("harnesses/claude-code/0.3.314");
        write_file(
            &bad_ver.join("installed.json"),
            r#"{"package":"@anthropic-ai/claude-agent-sdk","version":"0.3.314","installedAt":1}"#,
        );
        write_file(
            &bad_ver.join("node_modules/@anthropic-ai/claude-agent-sdk/package.json"),
            r#"{"main":"../../../escape.js"}"#,
        );
        write_file(&tmp.path().join("harnesses/claude-code/escape.js"), "");

        let env = synthetic_env(tmp.path(), vec![bin.clone()], is_win);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "claude-code": { "enabled": true } }
        });
        let frame = agents_with_env(tmp.path(), &settings, &env).expect("agents ok");
        assert_eq!(frame["agents"][0]["state"], "unchecked");
        let spec = catalog::find_harness("claude-code").unwrap();
        assert!(
            !Detector::new(&env)
                .detect(spec, None, false)
                .package_installed
        );

        // Compatibility package detection is independent of native CLI availability.
        let good_ver = tmp.path().join("harnesses/claude-code/0.3.315");
        write_file(
            &good_ver.join("installed.json"),
            r#"{"package":"@anthropic-ai/claude-agent-sdk","version":"0.3.315","installedAt":2}"#,
        );
        write_file(
            &good_ver.join("node_modules/@anthropic-ai/claude-agent-sdk/package.json"),
            r#"{"main":"./index.mjs"}"#,
        );
        write_file(
            &good_ver.join("node_modules/@anthropic-ai/claude-agent-sdk/index.mjs"),
            "export {}",
        );

        let frame2 = agents_with_env(tmp.path(), &settings, &env).expect("agents ok");
        assert_eq!(frame2["agents"][0]["state"], "unchecked");
        assert!(
            Detector::new(&env)
                .detect(spec, None, false)
                .package_installed
        );
        let no_cli = synthetic_env(tmp.path(), vec![], is_win);
        assert!(!Detector::new(&no_cli).detect(spec, None, false).installed);
    }

    #[test]
    fn windows_path_and_pathext_parsing_rules() {
        let dirs = detect::parse_path_entries(
            r#""C:\Program Files\Tools";relative\bin;D:\Bin\;\\server\share\bin"#,
            true,
        );
        assert_eq!(
            dirs,
            vec![r"C:\Program Files\Tools", r"D:\Bin\", r"\\server\share\bin",]
        );
        let exts = detect::normalize_path_exts(Some(" .EXE ; .CMD ; invalid "), true);
        assert_eq!(exts, vec![".EXE", ".CMD"]);
        assert_eq!(
            detect::normalize_path_exts(None, true),
            vec![".COM", ".EXE", ".BAT", ".CMD"]
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_native_binary_rules_reject_claude_cmd_and_recheck_codex_cmd() {
        let tmp = TempDir::new("win-shims");
        let bin = tmp.path().join("bin");
        write_file(&bin.join("claude.cmd"), "@echo off");
        write_file(&bin.join("codex.cmd"), "@echo off");

        // Install valid Claude SDK so only the CLI native binary check decides.
        let sdk = tmp.path().join("harnesses/claude-code/0.3.315");
        write_file(
            &sdk.join("installed.json"),
            r#"{"package":"@anthropic-ai/claude-agent-sdk","version":"0.3.315","installedAt":2}"#,
        );
        write_file(
            &sdk.join("node_modules/@anthropic-ai/claude-agent-sdk/package.json"),
            r#"{"main":"./index.mjs"}"#,
        );
        write_file(
            &sdk.join("node_modules/@anthropic-ai/claude-agent-sdk/index.mjs"),
            "export {}",
        );

        let env = synthetic_env(tmp.path(), vec![bin], true);

        let claude_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "claude-code": { "enabled": true } }
        });
        let frame = agents_with_env(tmp.path(), &claude_settings, &env).expect("claude ok");
        assert_eq!(frame["agents"][0]["state"], "missing");

        let codex_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        let frame =
            agents_with_env(tmp.path(), &codex_settings, &env).expect("defer authentication");
        assert_eq!(frame["agents"][0]["state"], "unchecked");
        assert_eq!(frame["discovering"], true);

        // Official Windows npm @openai/codex shim resolves cleanly to its verified vendor exe.
        let npm = tmp.path().join("npm");
        write_file(&npm.join("codex.cmd"), "@echo off");
        let codex_pkg = npm.join("node_modules").join("@openai").join("codex");
        write_file(
            &codex_pkg.join("package.json"),
            r#"{"name":"@openai/codex","version":"0.178.0"}"#,
        );
        write_file(&codex_pkg.join("bin").join("codex.js"), "// stub");
        let win_pkg = npm
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64");
        write_file(
            &win_pkg.join("package.json"),
            r#"{"name":"@openai/codex-win32-x64"}"#,
        );
        let vendor_exe = win_pkg
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin")
            .join("codex.exe");
        make_exec(&vendor_exe);

        let npm_env = synthetic_env(tmp.path(), vec![npm], true);
        let mut detector = Detector::new(&npm_env);
        let codex_spec = find_harness("codex").unwrap();
        let det = detector.detect(codex_spec, None, false);
        assert!(det.installed);
        assert!(det.cli_found);
        assert!(!det.ambiguous_shim);
        assert_eq!(
            det.resolved_program.as_deref().map(Path::new),
            Some(vendor_exe.as_path())
        );
        assert_eq!(det.npm_codex_version.as_deref(), Some("0.178.0"));
        assert!(det.npm_codex_package_root.is_some());
    }

    #[test]
    fn default_agent_ask_mode_and_external_delegation() {
        let tmp = TempDir::new("defaults");
        let env = synthetic_env(tmp.path(), vec![], cfg!(windows));

        let ask_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "general": {
                "defaultAgent": null,
                "defaultAgentUnset": "ask",
                "lastUsedAgent": "codex"
            }
        });
        let frame = agents_with_env(tmp.path(), &ask_settings, &env).expect("ask mode ok");
        assert!(frame.get("defaultAgent").is_none());

        let obsolete = json!({
            "version":1,"agentRegistrationVersion":1,
            "general":{"defaultAgent":"plugin~p0123456789ab-helper"}
        });
        let frame = agents_with_env(tmp.path(), &obsolete, &env).unwrap();
        assert!(frame.get("defaultAgent").is_none());
        assert!(!is_agent_id("plugin") && !is_agent_id("plugin~p0123456789ab-helper"));
        let external_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "general": {
                "defaultAgent": "external~muse-0123456789ab"
            }
        });
        assert_eq!(
            agents_with_env(tmp.path(), &external_settings, &env),
            Err("unsupported_agent")
        );
        assert!(overview::build_overview(tmp.path(), &external_settings, &env).is_none());
    }
}
