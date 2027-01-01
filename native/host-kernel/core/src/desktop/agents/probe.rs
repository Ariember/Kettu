//! Explicit, read-only local CLI discovery for Codex (`codex app-server`) and
//! Google Antigravity (`agy acp`), enforcing bounded deadlines, process-tree
//! cleanup, CLI version floors, credential-free sanitization, and cached fallback.

use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::cache::{
    CachedAgentOptions, ConfigOption, OptionChoice, ProjectedSelection, is_custom_proxy_configured,
    load_profile_cache, path_key, project_live_models_for_project, project_live_modes,
    project_models_from_config, project_modes_from_config, safe_text, safe_version, valid_id,
};
use super::catalog::{
    AGY_ISOLATION_MIN_VERSION, AGY_MIN_VERSION, CODEX_MIN_VERSION, find_harness, harness_of,
    is_agent_id, is_default_agent, is_valid_agy_model_id,
};
use super::detect::{DetectEnv, Detector, compare_versions, is_absolute_path};
use super::{has_legacy_unmigrated_state, parse_settings, registered_agents};

/// Default end-to-end deadline for a single explicit CLI refresh probe.
pub(super) const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(12);

const CLOSE_GRACE_MS: u64 = 250;
const SESSION_CLOSE_TIMEOUT_MS: u64 = 1_000;
const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_RPC_MESSAGES_PER_CALL: usize = 256;
const MAX_MODEL_LIST_PAGES: usize = 16;

const ERR_AUTH_REQUIRED: i64 = -32000;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

const APP_VERSION: &str = match option_env!("KETTU_APP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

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

/// Sanitized account metadata discovered from Codex `account/read` or ACP `auth/status` / `_meta`.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveredAccount {
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) email: Option<String>,
    pub(crate) tier: Option<String>,
}

/// Successful read-only CLI discovery snapshot before `LiveAgent` projection.
#[derive(Clone, Debug)]
pub(crate) struct ProbedDiscovery {
    levels: Map<String, Value>,
    #[allow(dead_code)]
    pub(crate) version: Option<String>,
    #[allow(dead_code)]
    pub(crate) account: Option<DiscoveredAccount>,
    pub(crate) config: Vec<ConfigOption>,
    pub(crate) auth_confirmed: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum ProbeOutcome {
    Ok(ProbedDiscovery),
    AuthRequired,
    UnsupportedVersion,
    TransientFailure,
}

/// Validated command invocation built for a read-only CLI discovery probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CommandSpec {
    pub(crate) program: PathBuf,
    pub(crate) args: Vec<String>,
    pub(crate) cwd: PathBuf,
    pub(crate) env_set: Vec<(String, String)>,
    pub(crate) env_remove: Vec<String>,
}

/// Performs an explicit, read-only local discovery refresh for `agent`, returning
/// a single validated `LiveAgent` JSON object matching `native/desktop/preview/live-agents.ts`
/// and `native/desktop/src/host/live.rs`.
pub(super) fn refresh(
    profile: &Path,
    settings_val: &Value,
    agent: &str,
    project: Option<&Path>,
) -> Result<Value, &'static str> {
    let env = DetectEnv::from_process(profile);
    refresh_with_env(
        profile,
        settings_val,
        agent,
        project,
        &env,
        DEFAULT_PROBE_TIMEOUT,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn refresh_with_env(
    profile: &Path,
    settings_val: &Value,
    agent: &str,
    project: Option<&Path>,
    env: &DetectEnv,
    timeout: Duration,
    spec_override: Option<&CommandSpec>,
) -> Result<Value, &'static str> {
    let settings = parse_settings(settings_val)?;
    if settings.needs_host_for_default || has_legacy_unmigrated_state(profile, &settings) {
        return Err("needs_host");
    }

    if !is_agent_id(agent) {
        return Err("invalid_request");
    }
    if harness_of(agent) == "external" {
        return Err("needs_host");
    }

    let validated_project = match project {
        Some(path) => Some(validate_project_dir(path, env.is_windows)?),
        None => None,
    };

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

    let cache = load_profile_cache(profile)?;
    let provider_cfg = cache.providers.get(agent);
    let official_disabled = provider_cfg.is_some_and(|p| p.official_disabled);
    let has_bindings = provider_cfg.is_some_and(|p| p.has_bindings);

    // Provider choices are defined by the profile. An official sign-in probe
    // must not hide them or run when the user disabled that account.
    if has_bindings {
        let mut frame = super::agents_with_env(profile, settings_val, env)?;
        let row = frame["agents"]
            .as_array_mut()
            .and_then(|rows| rows.iter_mut().find(|row| row["id"] == agent))
            .ok_or("agent_unavailable")?;
        if !matches!(row["state"].as_str(), Some("unchecked" | "available")) {
            return Err("agent_unavailable");
        }
        return Ok(row.take());
    }
    if official_disabled {
        return Err("agent_unavailable");
    }

    // Custom proxy configurations require host proxy routing/credential handling.
    if is_custom_proxy_configured(settings_val, settings.agent_proxies.get(agent))? {
        return Err("needs_host");
    }

    // Only Codex app-server and Google Antigravity (`agy`) have native Rust probes today;
    // delegate every other harness to the host before touching any child process.
    if !matches!(spec.id, "codex" | "antigravity") {
        return Err("needs_host");
    }

    let is_added = !is_default_agent(agent);
    if spec.id == "antigravity" && is_added && info.shared_config {
        // Shared-config isolated Antigravity agents rely on host symlink/file sync before launch.
        return Err("needs_host");
    }
    let config_dir =
        resolve_agent_config_dir(info.config_dir.as_deref(), is_added, env.is_windows)?;
    if spec.id == "antigravity"
        && is_added
        && spec_override.is_none()
        && config_dir
            .as_deref()
            .is_none_or(|dir| !dir.join(".gemini").join("antigravity-cli").is_dir())
    {
        // Never mutate or create missing isolated config directories during a read-only probe.
        return Err("needs_host");
    }

    let (resolved_program, npm_codex_root) = if let Some(override_spec) = spec_override {
        (override_spec.program.clone(), None)
    } else {
        let mut detector = Detector::new(env);
        let entry = settings.agents.get(spec.id);
        let uninstalled = entry.is_some_and(|e| e.uninstalled);
        let binary_override = entry.and_then(|e| e.binary_path.as_deref());
        let det = detector.detect(spec, binary_override, uninstalled);
        if !det.installed {
            if det.ambiguous_shim {
                return Err("needs_host");
            }
            return Err("agent_unavailable");
        }
        if spec.id == "codex"
            && let Some(ver) = det.npm_codex_version.as_deref()
            && compare_versions(ver, CODEX_MIN_VERSION).is_lt()
        {
            return Err("agent_unavailable");
        }
        let Some(prog) = det.resolved_program else {
            return Err("needs_host");
        };
        (
            PathBuf::from(prog),
            det.npm_codex_package_root.map(PathBuf::from),
        )
    };

    // Keep Codex's process cwd in a neutral empty directory so user home config is never
    // treated as project-local config; agy also uses it when no project directory is selected.
    let neutral_dir = tempfile::Builder::new()
        .prefix("kettu-agent-probe-")
        .tempdir()
        .map_err(|_| "agent_unavailable")?;
    let deadline = Instant::now() + timeout;

    let outcome = match spec.id {
        "codex" => {
            let cmd_spec = match spec_override {
                Some(over) => over.clone(),
                None => {
                    let mut cmd = build_codex_command(
                        &resolved_program,
                        neutral_dir.path(),
                        config_dir.as_deref(),
                        env.is_windows,
                    );
                    if let Some(pkg_root) = npm_codex_root.as_deref() {
                        cmd.env_set
                            .push(("CODEX_MANAGED_BY_NPM".to_string(), "1".to_string()));
                        cmd.env_set.push((
                            "CODEX_MANAGED_PACKAGE_ROOT".to_string(),
                            pkg_root.to_string_lossy().to_string(),
                        ));
                    }
                    cmd
                }
            };
            let config_cwd = validated_project.as_deref().unwrap_or(neutral_dir.path());
            probe_codex(&cmd_spec, config_cwd, deadline)
        }
        "antigravity" => {
            let session_cwd = validated_project.as_deref().unwrap_or(neutral_dir.path());
            let cmd_spec = match spec_override {
                Some(over) => over.clone(),
                None => build_agy_command(
                    &resolved_program,
                    session_cwd,
                    config_dir.as_deref(),
                    is_added,
                    env.is_windows,
                ),
            };
            probe_agy(&cmd_spec, session_cwd, is_added, deadline)
        }
        _ => return Err("needs_host"),
    };

    let cached_opts = cache.options.get(agent);
    let custom_models = settings
        .custom_models
        .get(agent)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let start_mode = settings.start_modes.get(agent).map(String::as_str);
    let project_key = validated_project
        .as_deref()
        .and_then(|p| path_key(p, env.is_windows));
    let display_name = safe_text(&info.name, 80).unwrap_or_else(|| agent.to_string());

    resolve_live_agent(
        agent,
        &display_name,
        cached_opts,
        custom_models,
        start_mode,
        settings.pi_permission_modes,
        project_key.as_deref(),
        outcome,
    )
}

fn validate_project_dir(path: &Path, is_windows: bool) -> Result<PathBuf, &'static str> {
    let Some(raw) = path.to_str() else {
        return Err("invalid_request");
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || raw.chars().any(char::is_control)
        || !is_absolute_path(trimmed, is_windows)
    {
        return Err("invalid_request");
    }
    if is_windows {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with(r"\\.\")
            || lower.starts_with(r"\??\")
            || lower.starts_with(r"\\?\pipe\")
            || lower.starts_with("//./")
        {
            return Err("invalid_request");
        }
    }
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return Err("invalid_request");
    }
    let normalized = PathBuf::from(trimmed);
    if !normalized.is_dir() {
        return Err("project_unavailable");
    }
    Ok(normalized)
}

fn resolve_agent_config_dir(
    raw: Option<&str>,
    is_added: bool,
    is_windows: bool,
) -> Result<Option<PathBuf>, &'static str> {
    let Some(dir) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return if is_added {
            Err("needs_host")
        } else {
            Ok(None)
        };
    };
    if dir.chars().any(char::is_control) || !is_absolute_path(dir, is_windows) {
        return Err("needs_host");
    }
    let path = PathBuf::from(dir);
    if !path.is_dir() {
        return Err("needs_host");
    }
    Ok(Some(path))
}

pub(crate) fn build_codex_command(
    program: &Path,
    neutral_cwd: &Path,
    config_dir: Option<&Path>,
    is_windows: bool,
) -> CommandSpec {
    let mut env_set = Vec::new();
    if let Some(dir) = config_dir {
        env_set.push(("CODEX_HOME".to_string(), dir.to_string_lossy().to_string()));
    }
    if is_windows {
        env_set.push((
            "NoDefaultCurrentDirectoryInExePath".to_string(),
            "1".to_string(),
        ));
    }
    CommandSpec {
        program: program.to_path_buf(),
        args: vec!["app-server".to_string()],
        cwd: neutral_cwd.to_path_buf(),
        env_set,
        env_remove: Vec::new(),
    }
}

pub(crate) fn build_agy_command(
    program: &Path,
    cwd: &Path,
    config_dir: Option<&Path>,
    is_added: bool,
    is_windows: bool,
) -> CommandSpec {
    let mut args = vec!["acp".to_string()];
    let mut env_set = vec![(
        "AGY_CLI_DISABLE_AUTO_UPDATE".to_string(),
        "true".to_string(),
    )];
    let mut env_remove = Vec::new();

    if is_added {
        if let Some(dir) = config_dir {
            args.push("--gemini-dir".to_string());
            let gemini_dir = if is_windows {
                dir.join(".gemini").to_string_lossy().to_string()
            } else {
                format!("{}/.gemini", dir.to_string_lossy().trim_end_matches('/'))
            };
            args.push(gemini_dir);
        }
        for key in AGY_CONFLICTING_ENV_KEYS {
            env_remove.push((*key).to_string());
        }
        env_set.push((
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(),
            "1".to_string(),
        ));
    } else {
        env_remove.push("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string());
    }

    if is_windows {
        env_set.push((
            "NoDefaultCurrentDirectoryInExePath".to_string(),
            "1".to_string(),
        ));
    }

    CommandSpec {
        program: program.to_path_buf(),
        args,
        cwd: cwd.to_path_buf(),
        env_set,
        env_remove,
    }
}

// ---------------------------------------------------------------------------
// LiveAgent merge & cached fallback semantics
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_live_agent(
    agent_id: &str,
    name: &str,
    cached_opts: Option<&CachedAgentOptions>,
    custom_models: &[String],
    start_mode: Option<&str>,
    pi_permission_modes: bool,
    project_key: Option<&str>,
    outcome: ProbeOutcome,
) -> Result<Value, &'static str> {
    let cached_models =
        project_live_models_for_project(agent_id, cached_opts, false, custom_models, project_key);
    let cached_modes = project_live_modes(agent_id, cached_opts, start_mode, pi_permission_modes);

    match outcome {
        ProbeOutcome::AuthRequired => Err("auth_required"),
        ProbeOutcome::UnsupportedVersion => Err("agent_unavailable"),
        ProbeOutcome::TransientFailure => {
            if cached_opts.is_some_and(|c| !c.provisional) && !cached_models.choices.is_empty() {
                Ok(build_live_agent_value(
                    agent_id,
                    name,
                    "unchecked",
                    cached_models,
                    cached_modes,
                ))
            } else {
                Err("agent_unavailable")
            }
        }
        ProbeOutcome::Ok(probed) => {
            let is_agy = harness_of(agent_id) == "antigravity";
            let remembered = cached_opts.map(|c| &c.remembered);
            let live_models = project_models_from_config(
                agent_id,
                &probed.config,
                remembered,
                None,
                false,
                false,
                custom_models,
                None,
            );
            let live_modes = project_modes_from_config(
                agent_id,
                &probed.config,
                remembered,
                false,
                start_mode,
                pi_permission_modes,
            );

            let degraded_agy = is_agy
                && cached_opts
                    .is_some_and(|c| is_suspicious_agy_model_shrink(&c.config, &probed.config));
            let use_cached_models = live_models.choices.is_empty() || degraded_agy;

            let models = if use_cached_models {
                if !cached_models.choices.is_empty() {
                    cached_models
                } else {
                    return Err("agent_unavailable");
                }
            } else {
                live_models
            };

            let modes = if !live_modes.choices.is_empty() {
                live_modes
            } else {
                cached_modes
            };

            let state = if probed.auth_confirmed {
                "available"
            } else {
                "unchecked"
            };
            let mut agent = build_live_agent_value(agent_id, name, state, models, modes);
            if !probed.levels.is_empty() {
                agent["levels"] = Value::Object(probed.levels);
            }
            Ok(agent)
        }
    }
}

fn build_live_agent_value(
    agent_id: &str,
    name: &str,
    state: &str,
    models: ProjectedSelection,
    modes: ProjectedSelection,
) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_string(), Value::String(agent_id.to_string()));
    obj.insert("name".to_string(), Value::String(name.to_string()));
    obj.insert("state".to_string(), Value::String(state.to_string()));
    obj.insert("models".to_string(), Value::Array(models.choices));
    if let Some(start) = models.custom_model_start {
        obj.insert("customModelStart".to_string(), json!(start));
    }
    obj.insert("modes".to_string(), Value::Array(modes.choices));
    if let Some(model) = models.value {
        obj.insert("model".to_string(), Value::String(model));
    }
    if let Some(mode) = modes.value {
        obj.insert("mode".to_string(), Value::String(mode));
    }
    Value::Object(obj)
}

// ---------------------------------------------------------------------------
// Codex app-server read-only probe
// ---------------------------------------------------------------------------

pub(crate) fn probe_codex(
    spec: &CommandSpec,
    config_cwd: &Path,
    deadline: Instant,
) -> ProbeOutcome {
    let Ok(mut rpc) = JsonRpcSession::spawn(spec) else {
        return ProbeOutcome::TransientFailure;
    };

    let init_res = rpc.request(
        "initialize",
        Some(json!({
            "clientInfo": {
                "name": "Oinas",
                "title": "Oinas",
                "version": APP_VERSION,
            },
            "capabilities": {
                "experimentalApi": true,
                "requestAttestation": false,
                "optOutNotificationMethods": ["turn/moderationMetadata"],
            }
        })),
        deadline,
    );
    let init = match init_res {
        Ok(val) => val,
        Err(RpcCallError::Rpc {
            code: ERR_AUTH_REQUIRED,
            ..
        }) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(_) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
    };

    let version = init
        .get("userAgent")
        .and_then(Value::as_str)
        .and_then(parse_codex_user_agent_version);
    if let Some(ver) = version.as_deref()
        && compare_versions(ver, CODEX_MIN_VERSION).is_lt()
    {
        rpc.shutdown();
        return ProbeOutcome::UnsupportedVersion;
    }

    if rpc.notify("initialized", None).is_err() {
        rpc.shutdown();
        return ProbeOutcome::TransientFailure;
    }

    // Read-only account check (`refreshToken: false`): never triggers interactive sign-in.
    let account_res = rpc.request(
        "account/read",
        Some(json!({ "refreshToken": false })),
        deadline,
    );
    let (auth_confirmed, account) = match account_res {
        Ok(val) => {
            let requires_auth = val
                .get("requiresOpenaiAuth")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let raw_account = val.get("account").filter(|v| !v.is_null());
            if requires_auth && raw_account.is_none() {
                rpc.shutdown();
                return ProbeOutcome::AuthRequired;
            }
            (true, map_codex_account(&val))
        }
        Err(RpcCallError::Rpc {
            code: ERR_AUTH_REQUIRED,
            ..
        }) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(RpcCallError::Rpc {
            code: ERR_METHOD_NOT_FOUND,
            ..
        }) => (false, None),
        Err(_) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
    };

    // Paginated `model/list`, falling back without `includeHidden` on older app-server builds.
    let models = match fetch_codex_models(&mut rpc, deadline) {
        Ok(list) => list,
        Err(RpcCallError::Rpc {
            code: ERR_AUTH_REQUIRED,
            ..
        }) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(RpcCallError::Timeout | RpcCallError::Closed | RpcCallError::Io) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
        Err(RpcCallError::Rpc { .. }) => Vec::new(),
    };

    // Optional `config/read` to resolve effective non-project mode and configured default model.
    let config_resp = match rpc.request(
        "config/read",
        Some(json!({
            "includeLayers": true,
            "cwd": config_cwd.to_string_lossy(),
        })),
        deadline,
    ) {
        Ok(val) => Some(val),
        Err(RpcCallError::Rpc {
            code: ERR_AUTH_REQUIRED,
            ..
        }) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(RpcCallError::Closed) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
        Err(RpcCallError::Timeout | RpcCallError::Io) if models.is_empty() => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
        Err(_) => None,
    };

    rpc.shutdown();

    let resolved_mode = config_resp
        .as_ref()
        .map(extract_codex_effective_mode)
        .unwrap_or("agent");
    let configured_model = config_resp.as_ref().and_then(extract_codex_effective_model);

    let config = build_codex_config_options(&models, configured_model.as_deref(), resolved_mode);
    ProbeOutcome::Ok(ProbedDiscovery {
        levels: models
            .into_iter()
            .filter_map(|m| Some((m.id, m.effort?)))
            .collect(),
        version,
        account,
        config,
        auth_confirmed,
    })
}

#[derive(Clone, Debug)]
struct CodexModelEntry {
    effort: Option<Value>,
    id: String,
    model_slug: Option<String>,
    display_name: String,
    hidden: bool,
    is_default: bool,
}

fn fetch_codex_models(
    rpc: &mut JsonRpcSession,
    deadline: Instant,
) -> Result<Vec<CodexModelEntry>, RpcCallError> {
    match fetch_codex_models_pages(rpc, true, deadline) {
        Ok(list) => Ok(list),
        Err(RpcCallError::Rpc { code, .. })
            if code == ERR_INVALID_PARAMS || code == ERR_INVALID_REQUEST =>
        {
            fetch_codex_models_pages(rpc, false, deadline)
        }
        Err(err) => Err(err),
    }
}

fn fetch_codex_models_pages(
    rpc: &mut JsonRpcSession,
    include_hidden: bool,
    deadline: Instant,
) -> Result<Vec<CodexModelEntry>, RpcCallError> {
    let mut out = Vec::new();
    let mut seen_cursors = HashSet::new();
    let mut cursor: Option<String> = None;

    for _ in 0..MAX_MODEL_LIST_PAGES {
        let mut params = Map::new();
        params.insert(
            "cursor".to_string(),
            cursor
                .as_ref()
                .map(|c| Value::String(c.clone()))
                .unwrap_or(Value::Null),
        );
        params.insert("limit".to_string(), Value::Null);
        if include_hidden {
            params.insert("includeHidden".to_string(), Value::Bool(true));
        }

        let page = rpc.request("model/list", Some(Value::Object(params)), deadline)?;
        if let Some(items) = page.get("data").and_then(Value::as_array) {
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(id) = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let model_slug = obj
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let display_name = obj
                    .get("displayName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                let hidden = obj.get("hidden").and_then(Value::as_bool).unwrap_or(false);
                let is_default = obj
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let choices: Vec<_> = item["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v["reasoningEffort"].as_str())
                    .filter(|v| {
                        matches!(
                            *v,
                            "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                        )
                    })
                    .map(|v| json!({"value":v,"name":v}))
                    .collect();
                out.push(CodexModelEntry {
                    effort: (!choices.is_empty()).then(|| json!({
                        "value":item["defaultReasoningEffort"].as_str().filter(|val| choices.iter().any(|v| v["value"] == *val)),
                        "choices":choices
                    })),
                    id: id.to_string(),
                    model_slug,
                    display_name: display_name.to_string(),
                    hidden,
                    is_default,
                });
            }
        }

        let next = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        match next {
            Some(c) if seen_cursors.insert(c.clone()) => cursor = Some(c),
            _ => break,
        }
    }

    Ok(out)
}

fn parse_codex_user_agent_version(user_agent: &str) -> Option<String> {
    let trimmed = user_agent.trim();
    let (_, after_slash) = trimmed.split_once('/')?;
    let token = after_slash.split_whitespace().next()?;
    safe_version(token)
}

pub(crate) fn codex_model_name(display_name: &str) -> String {
    let bytes = display_name.as_bytes();
    if bytes.len() < 4 || !bytes[..4].eq_ignore_ascii_case(b"gpt-") {
        return display_name.to_string();
    }
    let rest = &display_name[4..];
    let parts: Vec<String> = rest
        .split(['-', '/'])
        .filter(|s| !s.is_empty())
        .map(capitalize_first)
        .collect();
    if parts.is_empty() {
        display_name.to_string()
    } else {
        parts.join(" ")
    }
}

fn capitalize_first(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

pub(crate) fn chat_gpt_plan_label(plan: Option<&str>) -> String {
    let Some(raw) = plan.map(str::trim).filter(|s| !s.is_empty()) else {
        return "ChatGPT".to_string();
    };
    let lower = raw.to_ascii_lowercase();
    if lower == "unknown" {
        return "ChatGPT".to_string();
    }
    let mapped = match lower.as_str() {
        "free" => Some("Free"),
        "go" => Some("Go"),
        "plus" => Some("Plus"),
        "pro" => Some("Pro 200"),
        "prolite" => Some("Pro 100"),
        "promax" => Some("Pro 500"),
        "team" | "self_serve_business_usage_based" => Some("Business"),
        "self_serve_business_prolite" => Some("Business Premium"),
        "business" | "ent26" | "enterprise_cbp_usage_based" | "enterprise" | "hc" => {
            Some("Enterprise")
        }
        "enterprise_cbp_automation" => Some("Enterprise (Automation)"),
        "edu" => Some("Edu"),
        "education" => Some("Education"),
        "edu_plus" => Some("Edu Plus"),
        "edu_pro" => Some("Edu Pro"),
        "sci" => Some("Academic Researchers"),
        "sci_plus" => Some("Academic Researchers Plus"),
        _ if lower.starts_with("enterprise_cbp_") => Some("Enterprise"),
        _ => None,
    };
    if let Some(name) = mapped {
        return format!("ChatGPT {name}");
    }
    let words: Vec<String> = lower
        .split('_')
        .filter(|s| !s.is_empty())
        .map(capitalize_first)
        .collect();
    if words.is_empty() {
        "ChatGPT".to_string()
    } else {
        format!("ChatGPT {}", words.join(" "))
    }
}

pub(crate) fn map_codex_account(response: &Value) -> Option<DiscoveredAccount> {
    let requires_auth = response
        .get("requiresOpenaiAuth")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(account) = response.get("account").and_then(Value::as_object) else {
        return if requires_auth {
            None
        } else {
            Some(DiscoveredAccount {
                kind: "gateway".to_string(),
                label: "Custom gateway".to_string(),
                email: None,
                tier: None,
            })
        };
    };
    let kind_raw = account.get("type").and_then(Value::as_str)?;
    match kind_raw {
        "chatgpt" => {
            let label = safe_text(
                &chat_gpt_plan_label(account.get("planType").and_then(Value::as_str)),
                120,
            )?;
            let email = account
                .get("email")
                .and_then(Value::as_str)
                .and_then(|s| safe_text(s, 160));
            Some(DiscoveredAccount {
                kind: "account".to_string(),
                label,
                email,
                tier: None,
            })
        }
        "apiKey" => Some(DiscoveredAccount {
            kind: "api_key".to_string(),
            label: "API key".to_string(),
            email: None,
            tier: None,
        }),
        "amazonBedrock" => Some(DiscoveredAccount {
            kind: "external".to_string(),
            label: "AWS Bedrock".to_string(),
            email: None,
            tier: None,
        }),
        "gcp" => Some(DiscoveredAccount {
            kind: "external".to_string(),
            label: "Google Cloud".to_string(),
            email: None,
            tier: None,
        }),
        other => Some(DiscoveredAccount {
            kind: "external".to_string(),
            label: safe_text(other, 120)?,
            email: None,
            tier: None,
        }),
    }
}

/// Merges an active `[profiles.<name>]` table over `cfg`, matching `activeProfileLayer`
/// in `src/agent-host/codex/config-read.ts` and `activeCodexConfigTable` in `config.ts`.
fn effective_codex_profile_table(cfg: &Map<String, Value>) -> Map<String, Value> {
    let profile_name = cfg
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let active_profile = profile_name.and_then(|name| {
        cfg.get("profiles")
            .and_then(Value::as_object)
            .and_then(|profiles| profiles.get(name))
            .and_then(Value::as_object)
    });
    let mut merged = cfg.clone();
    if let Some(profile_obj) = active_profile {
        for (k, v) in profile_obj {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged
}

/// Extracts effective non-project permission keys from Codex `config/read`, honoring
/// fail-closed `projectTrusted = false` so untrusted project layers never escalate mode.
fn extract_codex_effective_mode(response: &Value) -> &'static str {
    let mut resolved = Map::new();
    let fields = [
        ("sandbox_mode", "sandboxMode"),
        ("approval_policy", "approvalPolicy"),
        ("approvals_reviewer", "approvalsReviewer"),
    ];

    if let Some(layers) = response.get("layers").and_then(Value::as_array)
        && !layers.is_empty()
    {
        for (snake, camel) in fields {
            let mut current: Option<Value> = None;
            let mut ignored_project = false;
            for layer in layers.iter().rev() {
                let Some(raw_cfg) = layer.get("config").and_then(Value::as_object) else {
                    continue;
                };
                let cfg = effective_codex_profile_table(raw_cfg);
                let val = cfg
                    .get(snake)
                    .filter(|v| !v.is_null())
                    .or_else(|| cfg.get(camel).filter(|v| !v.is_null()));
                let Some(v) = val else {
                    continue;
                };
                let is_project = layer
                    .get("name")
                    .and_then(Value::as_object)
                    .and_then(|n| n.get("type"))
                    .and_then(Value::as_str)
                    == Some("project");
                if is_project {
                    ignored_project = true;
                    continue;
                }
                current = Some(v.clone());
            }
            if let Some(val) = current {
                resolved.insert(snake.to_string(), val);
            } else if !ignored_project
                && let Some(raw_cfg) = response.get("config").and_then(Value::as_object)
            {
                let cfg = effective_codex_profile_table(raw_cfg);
                if let Some(v) = cfg
                    .get(snake)
                    .filter(|v| !v.is_null())
                    .or_else(|| cfg.get(camel).filter(|v| !v.is_null()))
                {
                    resolved.insert(snake.to_string(), v.clone());
                }
            }
        }
    } else if let Some(raw_cfg) = response.get("config").and_then(Value::as_object) {
        let cfg = effective_codex_profile_table(raw_cfg);
        for (snake, camel) in fields {
            if let Some(v) = cfg
                .get(snake)
                .filter(|v| !v.is_null())
                .or_else(|| cfg.get(camel).filter(|v| !v.is_null()))
            {
                resolved.insert(snake.to_string(), v.clone());
            }
        }
    }

    mode_from_codex_config(&resolved)
}

fn extract_codex_effective_model(response: &Value) -> Option<String> {
    if let Some(layers) = response.get("layers").and_then(Value::as_array)
        && !layers.is_empty()
    {
        let mut current: Option<String> = None;
        let mut ignored_project = false;
        for layer in layers.iter().rev() {
            let Some(raw_cfg) = layer.get("config").and_then(Value::as_object) else {
                continue;
            };
            let cfg = effective_codex_profile_table(raw_cfg);
            let Some(model) = cfg
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let is_project = layer
                .get("name")
                .and_then(Value::as_object)
                .and_then(|n| n.get("type"))
                .and_then(Value::as_str)
                == Some("project");
            if is_project {
                ignored_project = true;
                continue;
            }
            current = Some(model.to_string());
        }
        if current.is_some() || ignored_project {
            return current;
        }
    }
    response
        .get("config")
        .and_then(Value::as_object)
        .map(effective_codex_profile_table)
        .and_then(|cfg| {
            cfg.get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
}

fn mode_from_codex_config(cfg: &Map<String, Value>) -> &'static str {
    let norm_str = |v: Option<&Value>| -> Option<String> {
        v.and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
    };
    let sandbox = norm_str(cfg.get("sandbox_mode").or_else(|| cfg.get("sandboxMode")));
    let raw_approval = cfg
        .get("approval_policy")
        .or_else(|| cfg.get("approvalPolicy"));
    let approval = norm_str(raw_approval);
    let has_approval =
        raw_approval.is_some_and(|v| !v.is_null() && (!v.is_string() || approval.is_some()));
    let reviewer = norm_str(
        cfg.get("approvals_reviewer")
            .or_else(|| cfg.get("approvalsReviewer")),
    );
    let auto_reviewed = matches!(
        reviewer.as_deref(),
        Some("auto_review" | "guardian_subagent")
    );

    match sandbox.as_deref() {
        Some("danger-full-access") => {
            if approval.as_deref() == Some("never") {
                "agent-full-access"
            } else {
                "danger-full-access-ask"
            }
        }
        Some("read-only") => "read-only",
        Some("workspace-write") => {
            if approval.as_deref() == Some("never") || auto_reviewed {
                "agent"
            } else {
                "workspace-write"
            }
        }
        None => {
            if approval.as_deref() == Some("never") || auto_reviewed {
                "agent"
            } else if reviewer.as_deref() == Some("user") || has_approval {
                "workspace-write"
            } else {
                "agent"
            }
        }
        _ => "agent",
    }
}

fn build_codex_config_options(
    models: &[CodexModelEntry],
    configured_model: Option<&str>,
    resolved_mode: &str,
) -> Vec<ConfigOption> {
    let mut mode_choices = vec![
        OptionChoice {
            value: "read-only".to_string(),
            name: "Read-only".to_string(),
            shown_as: None,
        },
        OptionChoice {
            value: "workspace-write".to_string(),
            name: "Accept edits".to_string(),
            shown_as: None,
        },
        OptionChoice {
            value: "agent".to_string(),
            name: "Auto".to_string(),
            shown_as: None,
        },
    ];
    if resolved_mode == "danger-full-access-ask" {
        mode_choices.push(OptionChoice {
            value: "danger-full-access-ask".to_string(),
            name: "Full access (ask)".to_string(),
            shown_as: None,
        });
    }
    mode_choices.push(OptionChoice {
        value: "agent-full-access".to_string(),
        name: "Full access".to_string(),
        shown_as: None,
    });

    let mut config = vec![ConfigOption {
        id: "mode".to_string(),
        category: "mode".to_string(),
        value: resolved_mode.to_string(),
        choices: mode_choices,
    }];

    let listed: Vec<&CodexModelEntry> = models.iter().filter(|m| !m.hidden).collect();
    let mut seen_ids = HashSet::new();
    let mut model_choices = Vec::new();
    for item in &listed {
        if !seen_ids.insert(item.id.as_str()) {
            continue;
        }
        model_choices.push(OptionChoice {
            value: item.id.clone(),
            name: codex_model_name(&item.display_name),
            shown_as: None,
        });
    }

    let matched_configured = configured_model.and_then(|wanted| {
        models.iter().find(|m| m.id == wanted).or_else(|| {
            models
                .iter()
                .find(|m| m.model_slug.as_deref() == Some(wanted))
        })
    });
    if let Some(entry) = matched_configured
        && seen_ids.insert(entry.id.as_str())
    {
        model_choices.insert(
            0,
            OptionChoice {
                value: entry.id.clone(),
                name: codex_model_name(&entry.display_name),
                shown_as: None,
            },
        );
    }

    if !model_choices.is_empty() {
        let default_model = matched_configured
            .map(|m| m.id.clone())
            .or_else(|| listed.iter().find(|m| m.is_default).map(|m| m.id.clone()))
            .unwrap_or_else(|| model_choices[0].value.clone());

        config.push(ConfigOption {
            id: "model".to_string(),
            category: "model".to_string(),
            value: default_model,
            choices: model_choices,
        });
    }

    config
}

// ---------------------------------------------------------------------------
// Google Antigravity (`agy acp`) read-only probe
// ---------------------------------------------------------------------------

pub(crate) fn probe_agy(
    spec: &CommandSpec,
    session_cwd: &Path,
    is_added: bool,
    deadline: Instant,
) -> ProbeOutcome {
    let Ok(mut rpc) = JsonRpcSession::spawn(spec) else {
        return ProbeOutcome::TransientFailure;
    };

    let init_res = rpc.request(
        "initialize",
        Some(json!({
            "protocolVersion": 1,
            "clientInfo": {
                "name": "Oinas",
                "title": "Oinas",
                "version": APP_VERSION,
            },
            "clientCapabilities": {},
        })),
        deadline,
    );
    let init = match init_res {
        Ok(val) => val,
        Err(RpcCallError::Rpc {
            code: ERR_AUTH_REQUIRED,
            ..
        }) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(_) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
    };

    if init.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
        rpc.shutdown();
        return ProbeOutcome::TransientFailure;
    }

    let version = init
        .get("agentInfo")
        .and_then(Value::as_object)
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str)
        .and_then(safe_version);
    let min_version = if is_added {
        AGY_ISOLATION_MIN_VERSION
    } else {
        AGY_MIN_VERSION
    };
    if let Some(ver) = version.as_deref()
        && compare_versions(ver, min_version).is_lt()
    {
        rpc.shutdown();
        return ProbeOutcome::UnsupportedVersion;
    }

    let caps = init.get("agentCapabilities").and_then(Value::as_object);
    let has_auth_status = caps
        .and_then(|c| c.get("auth"))
        .and_then(Value::as_object)
        .and_then(|a| a.get("status"))
        .is_some_and(|v| !v.is_null());

    let mut account = extract_agy_tier_account(init.get("_meta"));

    if has_auth_status {
        match rpc.request("auth/status", Some(json!({})), deadline) {
            Ok(status_val) => {
                if let Some((state, status_account)) = map_reported_auth_status(&status_val) {
                    if state == "unauthenticated" {
                        rpc.shutdown();
                        return ProbeOutcome::AuthRequired;
                    }
                    match (&mut account, status_account) {
                        (None, Some(sa)) => account = Some(sa),
                        (Some(existing), Some(sa)) => {
                            if existing.email.is_none() {
                                existing.email = sa.email;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Err(RpcCallError::Rpc {
                code: ERR_AUTH_REQUIRED,
                ..
            }) => {
                rpc.shutdown();
                return ProbeOutcome::AuthRequired;
            }
            Err(RpcCallError::Rpc {
                code: ERR_METHOD_NOT_FOUND,
                ..
            }) => {}
            Err(_) => {
                rpc.shutdown();
                return ProbeOutcome::TransientFailure;
            }
        }
    }

    // Open a read-only hidden session to inspect advertised models/modes; never send a prompt.
    let session_res = rpc.request(
        "session/new",
        Some(json!({
            "cwd": session_cwd.to_string_lossy(),
            "mcpServers": [],
        })),
        deadline,
    );
    let session = match session_res {
        Ok(val) => val,
        Err(RpcCallError::Rpc {
            code: ERR_AUTH_REQUIRED,
            ..
        }) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(_) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
    };

    let session_id = session
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if account.is_none() {
        account = extract_agy_tier_account(session.get("_meta"));
    }

    let include_full = version
        .as_deref()
        .is_none_or(|ver| !compare_versions(ver, AGY_MIN_VERSION).is_lt());
    let raw_config = map_acp_config(session.get("configOptions"), session.get("modes"));
    let config = format_agy_config(raw_config, include_full);

    // Always close the temporary session before terminating the child.
    if let Some(sid) = session_id {
        let close_deadline =
            deadline.min(Instant::now() + Duration::from_millis(SESSION_CLOSE_TIMEOUT_MS));
        let _ = rpc.request(
            "session/close",
            Some(json!({ "sessionId": sid })),
            close_deadline,
        );
    }

    rpc.shutdown();

    ProbeOutcome::Ok(ProbedDiscovery {
        version,
        account,
        config,
        // A successful `session/new` confirms the agent is signed in.
        levels: Map::new(),
        auth_confirmed: true,
    })
}

pub(crate) fn map_reported_auth_status(
    params: &Value,
) -> Option<(&'static str, Option<DiscoveredAccount>)> {
    let obj = params.as_object()?;
    let state = match obj.get("state").and_then(Value::as_str)? {
        "authenticated" => "authenticated",
        "unauthenticated" => "unauthenticated",
        "not_required" => "not_required",
        "unknown" => "unknown",
        _ => return None,
    };
    if state != "authenticated" {
        return Some((state, None));
    }
    let accounts = obj.get("accounts").and_then(Value::as_array);
    let selected = accounts.and_then(|list| {
        list.iter()
            .find(|item| item.get("active").and_then(Value::as_bool) == Some(true))
            .or_else(|| list.first())
    });
    let record = selected.and_then(Value::as_object);
    let pick = |key: &str, max: usize| -> Option<String> {
        record
            .and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .and_then(|s| safe_text(s, max))
    };
    let email = pick("email", 160);
    let label = pick("label", 120)
        .or_else(|| pick("name", 120))
        .or_else(|| pick("login", 120))
        .or_else(|| pick("username", 120))
        .or_else(|| email.clone());
    let account = label.map(|label| DiscoveredAccount {
        kind: "account".to_string(),
        label,
        email,
        tier: None,
    });
    Some((state, account))
}

pub(crate) fn extract_agy_tier_account(meta: Option<&Value>) -> Option<DiscoveredAccount> {
    let tier_obj = meta?
        .as_object()?
        .get("antigravity")?
        .as_object()?
        .get("tier")?
        .as_object()?;
    let label = tier_obj
        .get("name")
        .and_then(Value::as_str)
        .and_then(|s| safe_text(s, 120))?;
    let id = tier_obj
        .get("id")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let description = tier_obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let is_workspace = id.starts_with("ws-")
        || id.starts_with("ge-workspace-")
        || id.starts_with("ge-business-")
        || id.starts_with("agy-business-")
        || id == "unlicensed-tier"
        || label.to_ascii_lowercase().contains("team");
    let tier = if is_workspace {
        None
    } else {
        let combined = format!("{id} {} {description}", label.to_ascii_lowercase());
        if combined.contains("ultra-lite")
            || combined.contains("ultralite")
            || combined.contains("ultra_lite")
            || has_word_token(&combined, "5x")
        {
            Some("5x".to_string())
        } else if has_word_token(&combined, "20x")
            || id == "g1-ultra-tier"
            || (id.starts_with("g1-ultra-") && id.ends_with("-tier") && !id.contains("lite"))
        {
            Some("20x".to_string())
        } else {
            None
        }
    };
    Some(DiscoveredAccount {
        kind: "account".to_string(),
        label,
        email: None,
        tier,
    })
}

fn has_word_token(haystack: &str, token: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part.eq_ignore_ascii_case(token))
}

/// Maps ACP `configOptions` and legacy `modes` into Kettu `ConfigOption`s
/// matching `mapConfig()` in `src/agent-host/acp/mapper.ts`.
pub(crate) fn map_acp_config(
    raw_options: Option<&Value>,
    raw_modes: Option<&Value>,
) -> Vec<ConfigOption> {
    let mut mapped = Vec::new();
    if let Some(items) = raw_options.and_then(Value::as_array) {
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(opt_type) = obj.get("type").and_then(Value::as_str) else {
                continue;
            };
            if opt_type != "select" {
                continue;
            }
            let raw_cat = obj.get("category").and_then(Value::as_str);
            let category = match raw_cat {
                Some("mode" | "model" | "model_config" | "thought_level" | "other") => {
                    raw_cat.unwrap()
                }
                Some("context_window") => "model_config",
                _ if id == "context_window" => "model_config",
                _ => "other",
            };
            let value = obj
                .get("currentValue")
                .or_else(|| obj.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();

            let mut choices = Vec::new();
            let raw_list = obj
                .get("options")
                .or_else(|| obj.get("choices"))
                .and_then(Value::as_array);
            if let Some(list) = raw_list {
                for entry in list {
                    let Some(eobj) = entry.as_object() else {
                        continue;
                    };
                    if let Some(group_items) = eobj.get("options").and_then(Value::as_array) {
                        for sub in group_items {
                            if let Some(choice) = parse_acp_choice(sub) {
                                choices.push(choice);
                            }
                        }
                    } else if let Some(choice) = parse_acp_choice(entry) {
                        choices.push(choice);
                    }
                }
            }
            mapped.push(ConfigOption {
                id: id.to_string(),
                category: category.to_string(),
                value,
                choices,
            });
        }
    }

    if !mapped.iter().any(|o| o.category == "mode")
        && let Some(modes_obj) = raw_modes.and_then(Value::as_object)
        && let Some(avail) = modes_obj.get("availableModes").and_then(Value::as_array)
        && !avail.is_empty()
    {
        let current = modes_obj
            .get("currentModeId")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        let mut mode_choices = Vec::new();
        for item in avail {
            let Some(mobj) = item.as_object() else {
                continue;
            };
            let Some(id) = mobj.get("id").and_then(Value::as_str) else {
                continue;
            };
            let name = mobj.get("name").and_then(Value::as_str).unwrap_or(id);
            mode_choices.push(OptionChoice {
                value: id.to_string(),
                name: name.to_string(),
                shown_as: None,
            });
        }
        if !mode_choices.is_empty() {
            mapped.insert(
                0,
                ConfigOption {
                    id: "__mode".to_string(),
                    category: "mode".to_string(),
                    value: current,
                    choices: mode_choices,
                },
            );
        }
    }

    mapped
}

fn parse_acp_choice(raw: &Value) -> Option<OptionChoice> {
    let obj = raw.as_object()?;
    let value = obj.get("value").and_then(Value::as_str)?;
    let name = obj.get("name").and_then(Value::as_str).unwrap_or(value);
    Some(OptionChoice {
        value: value.to_string(),
        name: name.to_string(),
        shown_as: None,
    })
}

/// Applies `withAgyModes` and `sanitizeAgyModelChoices` semantics to ACP config options.
fn format_agy_config(mut config: Vec<ConfigOption>, include_full: bool) -> Vec<ConfigOption> {
    for option in &mut config {
        if option.category == "model" {
            option
                .choices
                .retain(|c| is_valid_agy_model_id(&c.value) && valid_id(&c.value));
            if !is_valid_agy_model_id(&option.value)
                && let Some(first) = option.choices.first()
            {
                option.value = first.value.clone();
            }
        } else if option.category == "mode" {
            let mut choices: Vec<OptionChoice> = option
                .choices
                .iter()
                .filter(|c| c.value != "full-access")
                .map(|c| OptionChoice {
                    value: c.value.clone(),
                    name: agy_mode_label(&c.value, &c.name).to_string(),
                    shown_as: c.shown_as.clone(),
                })
                .collect();
            if !choices.iter().any(|c| c.value == "auto") {
                let auto_choice = OptionChoice {
                    value: "auto".to_string(),
                    name: "Auto".to_string(),
                    shown_as: None,
                };
                if let Some(pos) = choices.iter().position(|c| c.value == "plan") {
                    choices.insert(pos, auto_choice);
                } else {
                    choices.push(auto_choice);
                }
            }
            if include_full {
                choices.push(OptionChoice {
                    value: "full-access".to_string(),
                    name: "Full access".to_string(),
                    shown_as: None,
                });
            }
            option.choices = choices;
        }
    }
    config
}

fn agy_mode_label<'a>(value: &str, fallback: &'a str) -> &'a str {
    match value {
        "default" => "Ask",
        "accept-edits" | "acceptEdits" => "Accept edits",
        "auto" => "Auto",
        "plan" => "Plan",
        "full-access" => "Full access",
        _ => fallback,
    }
}

/// Detects transient Antigravity model catalog collapse (`>=2` cached models collapsing to `1`
/// model that was already in the cached catalog), matching `isSuspiciousAgyModelShrink`.
pub(crate) fn is_suspicious_agy_model_shrink(
    cached: &[ConfigOption],
    incoming: &[ConfigOption],
) -> bool {
    fn valid_models(cfg: &[ConfigOption]) -> Vec<&OptionChoice> {
        let Some(opt) = cfg.iter().find(|o| o.category == "model") else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for c in &opt.choices {
            if !is_valid_agy_model_id(&c.value) {
                continue;
            }
            let key = c.value.trim().to_ascii_lowercase();
            if seen.insert(key) {
                out.push(c);
            }
        }
        out
    }

    let cached_models = valid_models(cached);
    if cached_models.len() < 2 {
        return false;
    }
    let incoming_models = valid_models(incoming);
    if incoming_models.len() != 1 {
        return false;
    }
    let single = incoming_models[0];
    let single_val = single.value.trim().to_ascii_lowercase();
    let single_name = single.name.trim().to_ascii_lowercase();
    cached_models.iter().any(|c| {
        c.value.trim().eq_ignore_ascii_case(&single_val)
            || (!single_name.is_empty() && c.name.trim().eq_ignore_ascii_case(&single_name))
    })
}

// ---------------------------------------------------------------------------
// Bounded JSON-RPC 2.0 stdio transport & process cleanup guard
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum RpcCallError {
    Rpc {
        code: i64,
        #[allow(dead_code)]
        message: String,
    },
    Timeout,
    Closed,
    Io,
}

enum LineEvent {
    Line(String),
    TooLarge,
    Eof,
}

struct ProbeChild {
    child: Child,
    #[cfg(windows)]
    job: Option<crate::pty::windows_job::WindowsJobGroup>,
    cached_status: Option<ExitStatus>,
    reaped: bool,
}

impl ProbeChild {
    fn spawn(spec: &CommandSpec) -> io::Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for key in &spec.env_remove {
            cmd.env_remove(key);
        }
        for (key, val) in &spec.env_set {
            cmd.env(key, val);
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the child tree for cleanup.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        #[allow(unused_mut)]
        let mut child = cmd.spawn()?;
        #[allow(unused_mut)]
        let (mut cached_status, mut reaped) = (None, false);

        #[cfg(windows)]
        let job = {
            use std::os::windows::io::AsRawHandle;
            let job = match crate::pty::windows_job::WindowsJobGroup::create() {
                Ok(job) => job,
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            };
            match job.assign_process(child.as_raw_handle()) {
                Ok(()) => Some(job),
                Err(err) => match child.try_wait() {
                    Ok(Some(status)) => {
                        cached_status = Some(status);
                        reaped = true;
                        None
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(err);
                    }
                },
            }
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            cached_status,
            reaped,
        })
    }

    fn wait_until(&mut self, deadline: Instant) -> Option<ExitStatus> {
        if let Some(status) = self.cached_status.take() {
            return Some(status);
        }
        if self.reaped {
            return None;
        }
        let status = wait_child_until(&mut self.child, deadline);
        if status.is_some() {
            self.reaped = true;
        }
        status
    }

    fn terminate_and_reap(&mut self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.terminate();
        }
        #[cfg(unix)]
        {
            let pid = self.child.id();
            if let Ok(pgid) = i32::try_from(pid)
                && pgid > 0
            {
                // SAFETY: The child was placed in its own process group (`pgid == pid`) in pre_exec.
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

impl Drop for ProbeChild {
    fn drop(&mut self) {
        if !self.reaped {
            self.terminate_and_reap();
        }
    }
}

#[cfg(windows)]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    if let Ok(Some(status)) = child.try_wait() {
        return Some(status);
    }
    let wait_ms = deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min((u32::MAX - 1) as u128) as u32;
    if wait_ms > 0 {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: `child` owns a live Windows process handle for this call.
        if unsafe { WaitForSingleObject(child.as_raw_handle(), wait_ms) } == WAIT_OBJECT_0 {
            return child.wait().ok();
        }
    }
    child.try_wait().ok().flatten()
}

#[cfg(not(windows))]
fn wait_child_until(child: &mut Child, deadline: Instant) -> Option<ExitStatus> {
    let mut sleep_ms = 1u64;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return child.try_wait().ok().flatten();
        }
        thread::sleep(remaining.min(Duration::from_millis(sleep_ms)));
        sleep_ms = (sleep_ms * 2).min(15);
    }
}

struct JsonRpcSession {
    child: ProbeChild,
    stdin: Option<ChildStdin>,
    rx: Option<Receiver<LineEvent>>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
    closed: bool,
}

impl JsonRpcSession {
    fn spawn(spec: &CommandSpec) -> io::Result<Self> {
        let mut child = ProbeChild::spawn(spec)?;
        let stdin = child
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing stdin pipe"))?;
        let stdout = child
            .child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing stdout pipe"))?;

        let (tx, rx) = mpsc::sync_channel::<LineEvent>(64);
        let reader = thread::Builder::new()
            .name("kettu-agent-probe-stdout".to_string())
            .spawn(move || {
                let mut buf = BufReader::new(stdout);
                loop {
                    match read_bounded_line(&mut buf, MAX_RPC_LINE_BYTES) {
                        Ok(BoundedLine::Line(bytes)) => {
                            if let Ok(text) = String::from_utf8(bytes)
                                && tx.send(LineEvent::Line(text)).is_err()
                            {
                                break;
                            }
                        }
                        Ok(BoundedLine::TooLarge) => {
                            let _ = tx.send(LineEvent::TooLarge);
                            break;
                        }
                        Ok(BoundedLine::Eof) | Err(_) => {
                            let _ = tx.send(LineEvent::Eof);
                            break;
                        }
                    }
                }
            })?;

        Ok(Self {
            child,
            stdin: Some(stdin),
            rx: Some(rx),
            reader: Some(reader),
            next_id: 1,
            closed: false,
        })
    }

    fn write_json(&mut self, value: &Value) -> Result<(), RpcCallError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(RpcCallError::Closed);
        };
        let mut line = serde_json::to_string(value).map_err(|_| RpcCallError::Io)?;
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|_| RpcCallError::Closed)
    }

    fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), RpcCallError> {
        let mut msg = Map::new();
        msg.insert("jsonrpc".to_string(), Value::String("2.0".to_string()));
        msg.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(p) = params {
            msg.insert("params".to_string(), p);
        }
        self.write_json(&Value::Object(msg))
    }

    fn request(
        &mut self,
        method: &str,
        params: Option<Value>,
        deadline: Instant,
    ) -> Result<Value, RpcCallError> {
        if Instant::now() >= deadline {
            return Err(RpcCallError::Timeout);
        }
        let id = self.next_id;
        self.next_id += 1;

        let mut msg = Map::new();
        msg.insert("jsonrpc".to_string(), Value::String("2.0".to_string()));
        msg.insert("id".to_string(), json!(id));
        msg.insert("method".to_string(), Value::String(method.to_string()));
        if let Some(p) = params {
            msg.insert("params".to_string(), p);
        }
        self.write_json(&Value::Object(msg))?;

        for _ in 0..MAX_RPC_MESSAGES_PER_CALL {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RpcCallError::Timeout);
            }
            let Some(rx) = self.rx.as_ref() else {
                return Err(RpcCallError::Closed);
            };
            let line = match rx.recv_timeout(remaining) {
                Ok(LineEvent::Line(text)) => text,
                Ok(LineEvent::TooLarge) => return Err(RpcCallError::Io),
                Ok(LineEvent::Eof) => return Err(RpcCallError::Closed),
                Err(RecvTimeoutError::Timeout) => return Err(RpcCallError::Timeout),
                Err(RecvTimeoutError::Disconnected) => return Err(RpcCallError::Closed),
            };
            let trimmed = line.trim();
            if !trimmed.starts_with('{') {
                continue;
            }
            let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let Some(obj) = parsed.as_object() else {
                continue;
            };

            // Handle incoming server notifications and unexpected server-to-client requests.
            if obj.get("method").and_then(Value::as_str).is_some() {
                if let Some(req_id) = obj.get("id").filter(|v| !v.is_null()) {
                    let _ = self.write_json(&json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": ERR_METHOD_NOT_FOUND,
                            "message": "Method not supported during read-only discovery",
                        }
                    }));
                }
                continue;
            }

            if !json_id_matches(obj.get("id"), id) {
                continue;
            }
            if let Some(err_obj) = obj.get("error").and_then(Value::as_object) {
                let code = err_obj
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or(-32603);
                let message = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("RPC error")
                    .to_string();
                return Err(RpcCallError::Rpc { code, message });
            }
            return Ok(obj.get("result").cloned().unwrap_or(Value::Null));
        }

        Err(RpcCallError::Io)
    }

    fn shutdown(mut self) {
        self.cleanup();
    }

    fn cleanup(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        // Signal EOF on stdin and drop the receiver first so a full stdout channel can never
        // deadlock the reader thread during join.
        drop(self.stdin.take());
        drop(self.rx.take());
        let grace = Instant::now() + Duration::from_millis(CLOSE_GRACE_MS);
        if self.child.wait_until(grace).is_none() {
            self.child.terminate_and_reap();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for JsonRpcSession {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn json_id_matches(raw: Option<&Value>, expected: u64) -> bool {
    match raw {
        Some(Value::Number(n)) => n.as_u64() == Some(expected),
        Some(Value::String(s)) => s.parse::<u64>().ok() == Some(expected),
        _ => false,
    }
}

enum BoundedLine {
    Line(Vec<u8>),
    TooLarge,
    Eof,
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> io::Result<BoundedLine> {
    let mut out = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            return if out.is_empty() {
                Ok(BoundedLine::Eof)
            } else {
                Ok(BoundedLine::Line(out))
            };
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len().saturating_add(take) > max_bytes {
                reader.consume(take);
                return Ok(BoundedLine::TooLarge);
            }
            out.extend_from_slice(&available[..pos]);
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            reader.consume(take);
            return Ok(BoundedLine::Line(out));
        }
        let len = available.len();
        if out.len().saturating_add(len) > max_bytes {
            reader.consume(len);
            return Ok(BoundedLine::TooLarge);
        }
        out.extend_from_slice(available);
        reader.consume(len);
    }
}

// ---------------------------------------------------------------------------
// Observable unit & subprocess tests (no real credentials or installed CLIs)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-agent-probe-test-{}-{}-{}",
                std::process::id(),
                label,
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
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

    fn synthetic_env(root: &Path) -> DetectEnv {
        DetectEnv {
            is_windows: cfg!(windows),
            arch: "x86_64".to_string(),
            path_dirs: Vec::new(),
            path_exts: if cfg!(windows) {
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
            harnesses_dirs: vec![root.join("harnesses")],
        }
    }

    fn stub_spec(cwd: &Path, scenario: &str, marker_file: Option<&Path>) -> CommandSpec {
        let exe = std::env::current_exe().expect("current test exe");
        let mut env_set = vec![("KETTU_AGENTS_PROBE_STUB".to_string(), scenario.to_string())];
        if let Some(marker) = marker_file {
            env_set.push((
                "KETTU_AGENTS_PROBE_MARKER".to_string(),
                marker.to_string_lossy().to_string(),
            ));
        }
        CommandSpec {
            program: exe,
            args: vec![
                "--exact".to_string(),
                "desktop::agents::probe::tests::stub_agent_helper".to_string(),
                "--ignored".to_string(),
                "--nocapture".to_string(),
            ],
            cwd: cwd.to_path_buf(),
            env_set,
            env_remove: Vec::new(),
        }
    }

    /// Re-executed in isolation by subprocess tests to speak Codex app-server or ACP JSON-RPC
    /// over stdin/stdout without executing any real installed agent CLI or reading credentials.
    #[test]
    #[ignore]
    fn stub_agent_helper() {
        let Ok(scenario) = std::env::var("KETTU_AGENTS_PROBE_STUB") else {
            return;
        };
        let marker = std::env::var("KETTU_AGENTS_PROBE_MARKER").ok();
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        let send = |v: Value| {
            let mut stdout = io::stdout().lock();
            let line = serde_json::to_string(&v).unwrap();
            let _ = writeln!(stdout, "{line}");
            let _ = stdout.flush();
        };

        if scenario == "hang_forever" {
            // Emit non-JSON startup banner, then stall so the parent deadline must kill us.
            let _ = writeln!(stdout, "starting stub server...");
            let _ = stdout.flush();
            thread::sleep(Duration::from_secs(30));
            return;
        }

        let mut reader = BufReader::new(stdin.lock());
        let mut line = String::new();
        let mut saw_prompt = false;
        let mut saw_session_close = false;
        let mut saw_include_hidden_retry = false;

        loop {
            line.clear();
            let Ok(n) = reader.read_line(&mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let method = msg
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let id = msg.get("id").cloned();

            if matches!(method, "turn/start" | "thread/start" | "session/prompt") {
                saw_prompt = true;
            }

            match scenario.as_str() {
                "codex_ok" => match method {
                    "initialize" => {
                        let _ = writeln!(stdout, "codex diagnostic noise before json");
                        let _ = stdout.flush();
                        // Exercise server notification and server-to-client request handling.
                        send(json!({ "jsonrpc": "2.0", "method": "status/ping", "params": {} }));
                        send(
                            json!({ "jsonrpc": "2.0", "id": 999, "method": "client/unsupported", "params": {} }),
                        );
                        send(json!({
                            "id": id,
                            "result": {
                                "userAgent": "codex-cli/0.175.0 (windows; x86_64)",
                                "codexHome": "/unused"
                            }
                        }));
                    }
                    "initialized" => {}
                    "account/read" => send(json!({
                        "id": id,
                        "result": {
                            "requiresOpenaiAuth": true,
                            "account": {
                                "type": "chatgpt",
                                "email": "dev@example.test",
                                "planType": "pro"
                            }
                        }
                    })),
                    "model/list" => {
                        let has_hidden = msg
                            .get("params")
                            .and_then(|p| p.get("includeHidden"))
                            .is_some();
                        if has_hidden {
                            send(json!({
                                "id": id,
                                "error": { "code": -32602, "message": "unknown param includeHidden" }
                            }));
                        } else {
                            saw_include_hidden_retry = true;
                            let cursor = msg
                                .get("params")
                                .and_then(|p| p.get("cursor"))
                                .and_then(Value::as_str);
                            if cursor.is_none() {
                                send(json!({
                                    "id": id,
                                    "result": {
                                        "data": [
                                            { "id": "gpt-6-sol", "displayName": "gpt-6-sol", "isDefault": true },
                                            { "id": "gpt-internal-hidden", "displayName": "Hidden", "hidden": true, "isDefault": false }
                                        ],
                                        "nextCursor": "page-2"
                                    }
                                }));
                            } else {
                                send(json!({
                                    "id": id,
                                    "result": {
                                        "data": [
                                            { "id": "gpt-6-luna", "displayName": "gpt-6-luna", "isDefault": false }
                                        ],
                                        "nextCursor": null
                                    }
                                }));
                            }
                        }
                    }
                    "config/read" => send(json!({
                        "id": id,
                        "result": {
                            "config": {
                                "sandbox_mode": "danger-full-access",
                                "approval_policy": "never"
                            },
                            "layers": [
                                {
                                    "name": { "type": "project" },
                                    "config": {
                                        "sandbox_mode": "danger-full-access",
                                        "approval_policy": "never",
                                        "model": "gpt-6-luna"
                                    }
                                },
                                {
                                    "name": { "type": "user" },
                                    "config": {
                                        "sandbox_mode": "workspace-write",
                                        "approval_policy": "on-request",
                                        "approvals_reviewer": "user"
                                    }
                                }
                            ]
                        }
                    })),
                    _ => {}
                },
                "codex_auth_required" => match method {
                    "initialize" => send(json!({
                        "id": id,
                        "result": { "userAgent": "codex-cli/0.175.0", "codexHome": "/unused" }
                    })),
                    "account/read" => send(json!({
                        "id": id,
                        "result": { "requiresOpenaiAuth": true, "account": null }
                    })),
                    _ => {}
                },
                "codex_old_version" => {
                    if method == "initialize" {
                        send(json!({
                            "id": id,
                            "result": { "userAgent": "codex-cli/0.150.0", "codexHome": "/unused" }
                        }));
                    }
                }
                "agy_ok" => match method {
                    "initialize" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": { "name": "agy", "version": "1.6.1" },
                            "agentCapabilities": {
                                "auth": { "status": {} },
                                "sessionCapabilities": { "close": {} }
                            },
                            "_meta": {
                                "antigravity": {
                                    "tier": { "id": "g1-ultra-tier", "name": "Google AI Ultra" }
                                }
                            }
                        }
                    })),
                    "auth/status" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "state": "authenticated",
                            "accounts": [{ "email": "user@example.test", "active": true }]
                        }
                    })),
                    "session/new" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "probe-sess-1",
                            "configOptions": [
                                {
                                    "id": "model",
                                    "name": "Model",
                                    "category": "model",
                                    "type": "select",
                                    "currentValue": "gemini-3",
                                    "options": [
                                        { "value": "MODEL_PLACEHOLDER_M9", "name": "Placeholder" },
                                        { "value": "none", "name": "None" },
                                        {
                                            "group": "featured",
                                            "name": "Featured",
                                            "options": [
                                                { "value": "gemini-3", "name": "Gemini 3" },
                                                { "value": "gemini-3-pro", "name": "Gemini 3 Pro" }
                                            ]
                                        }
                                    ]
                                }
                            ],
                            "modes": {
                                "currentModeId": "default",
                                "availableModes": [
                                    { "id": "default", "name": "Default" },
                                    { "id": "plan", "name": "Plan" }
                                ]
                            }
                        }
                    })),
                    "session/close" => {
                        saw_session_close = true;
                        send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                    }
                    _ => {}
                },
                "agy_auth_required" => match method {
                    "initialize" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": { "name": "agy", "version": "1.6.1" },
                            "agentCapabilities": {}
                        }
                    })),
                    "session/new" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": "Authentication required" }
                    })),
                    _ => {}
                },
                "agy_shrunk_subset" => match method {
                    "initialize" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": { "name": "agy", "version": "1.6.1" },
                            "agentCapabilities": { "sessionCapabilities": { "close": {} } }
                        }
                    })),
                    "session/new" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "probe-shrunk-1",
                            "configOptions": [
                                {
                                    "id": "model",
                                    "name": "Model",
                                    "category": "model",
                                    "type": "select",
                                    "currentValue": "gemini-3",
                                    "options": [
                                        { "value": "gemini-3", "name": "Gemini 3" }
                                    ]
                                }
                            ],
                            "modes": {
                                "currentModeId": "default",
                                "availableModes": [{ "id": "default", "name": "Default" }]
                            }
                        }
                    })),
                    "session/close" => {
                        saw_session_close = true;
                        send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                    }
                    _ => {}
                },
                "agy_1_5_10" => match method {
                    "initialize" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": 1,
                            "agentInfo": { "name": "agy", "version": "1.5.10" },
                            "agentCapabilities": {}
                        }
                    })),
                    "session/new" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "probe-1510",
                            "configOptions": [
                                {
                                    "id": "model",
                                    "name": "Model",
                                    "category": "model",
                                    "type": "select",
                                    "currentValue": "gemini-3",
                                    "options": [
                                        { "value": "gemini-3", "name": "Gemini 3" }
                                    ]
                                }
                            ],
                            "modes": {
                                "currentModeId": "default",
                                "availableModes": [{ "id": "default", "name": "Default" }]
                            }
                        }
                    })),
                    "session/close" => {
                        saw_session_close = true;
                        send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                    }
                    _ => {}
                },
                "codex_model_list_hang" => match method {
                    "initialize" => send(json!({
                        "id": id,
                        "result": { "userAgent": "codex-cli/0.175.0", "codexHome": "/unused" }
                    })),
                    "account/read" => send(json!({
                        "id": id,
                        "result": {
                            "requiresOpenaiAuth": true,
                            "account": { "type": "apiKey" }
                        }
                    })),
                    "model/list" => {
                        // Flood non-JSON lines past the sync_channel capacity, then stall.
                        for i in 0..100 {
                            let _ = writeln!(stdout, "noisy line {i}");
                        }
                        let _ = stdout.flush();
                        thread::sleep(Duration::from_secs(30));
                        break;
                    }
                    _ => {}
                },
                _ => break,
            }
        }

        if let Some(marker_path) = marker {
            let _ = std::fs::write(
                marker_path,
                json!({
                    "sawPrompt": saw_prompt,
                    "sawSessionClose": saw_session_close,
                    "sawIncludeHiddenRetry": saw_include_hidden_retry,
                })
                .to_string(),
            );
        }
    }

    #[test]
    fn command_builders_match_codex_and_agy_launch_contracts() {
        let codex_dir = Path::new("/isolated/codex-work");
        let neutral = Path::new("/tmp/neutral");
        let codex = build_codex_command(Path::new("/bin/codex"), neutral, Some(codex_dir), false);
        assert_eq!(codex.args, vec!["app-server"]);
        assert_eq!(codex.cwd, neutral);
        assert!(
            codex
                .env_set
                .contains(&("CODEX_HOME".to_string(), "/isolated/codex-work".to_string()))
        );

        let agy_default = build_agy_command(Path::new("/bin/agy"), neutral, None, false, false);
        assert_eq!(agy_default.args, vec!["acp"]);
        assert!(agy_default.env_set.contains(&(
            "AGY_CLI_DISABLE_AUTO_UPDATE".to_string(),
            "true".to_string()
        )));
        assert!(
            agy_default
                .env_remove
                .contains(&"AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string())
        );

        let agy_added = build_agy_command(
            Path::new("/bin/agy"),
            neutral,
            Some(Path::new("/isolated/agy-work")),
            true,
            false,
        );
        assert_eq!(
            agy_added.args,
            vec!["acp", "--gemini-dir", "/isolated/agy-work/.gemini"]
        );
        assert!(agy_added.env_set.contains(&(
            "AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(),
            "1".to_string()
        )));
        assert!(agy_added.env_remove.contains(&"GEMINI_API_KEY".to_string()));
        assert!(
            agy_added
                .env_remove
                .contains(&"AGY_LLM_GATEWAY_URL".to_string())
        );
    }

    #[test]
    fn codex_subprocess_probe_discovers_models_modes_account_without_prompts() {
        let tmp = TestDir::new("codex-ok");
        let project = tmp.path().join("workspace");
        std::fs::create_dir_all(&project).unwrap();
        let marker = tmp.path().join("marker.json");
        let env = synthetic_env(tmp.path());

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true, "name": "Codex" } },
            "workflow": {
                "customModels": {
                    "codex": ["relay/custom-1", "kettu-provider:bad/1"]
                }
            }
        });

        let spec = stub_spec(tmp.path(), "codex_ok", Some(&marker));
        // Verify direct probe returns sanitized account, version, and non-escalated mode.
        let direct = probe_codex(&spec, &project, Instant::now() + Duration::from_secs(5));
        match direct {
            ProbeOutcome::Ok(ref disc) => {
                assert_eq!(disc.version.as_deref(), Some("0.175.0"));
                assert!(disc.auth_confirmed);
                let acct = disc.account.as_ref().expect("account discovered");
                assert_eq!(acct.kind, "account");
                assert_eq!(acct.label, "ChatGPT Pro 200");
                assert_eq!(acct.email.as_deref(), Some("dev@example.test"));
            }
            other => panic!("expected Ok discovery, got {other:?}"),
        }

        // Verify refresh() wire LiveAgent contract matches TS preview + GPUI.
        let live = refresh_with_env(
            tmp.path(),
            &settings,
            "codex",
            Some(&project),
            &env,
            Duration::from_secs(5),
            Some(&spec),
        )
        .expect("refresh succeeds");

        assert_eq!(live["id"], "codex");
        assert_eq!(live["name"], "Codex");
        assert_eq!(live["state"], "available");
        assert_eq!(live["model"], "gpt-6-sol");
        // Untrusted project layer requested danger-full-access/never, which must be ignored
        // in favor of user layer workspace-write.
        assert_eq!(live["mode"], "workspace-write");
        assert_eq!(live["customModelStart"], 2);
        let models = live["models"].as_array().unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(models[0], json!({ "id": "gpt-6-sol", "name": "6 Sol" }));
        assert_eq!(models[1], json!({ "id": "gpt-6-luna", "name": "6 Luna" }));
        assert_eq!(
            models[2],
            json!({ "id": "relay/custom-1", "name": "Custom/relay/custom-1" })
        );
        // Account privacy: LiveAgent wire object must never expose email/account fields.
        assert!(!live.to_string().contains("dev@example.test"));
        assert!(live.get("account").is_none());

        let trace: Value =
            serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(trace["sawPrompt"], false);
        assert_eq!(trace["sawIncludeHiddenRetry"], true);
    }

    #[test]
    fn codex_auth_required_and_old_version_fail_closed() {
        let tmp = TestDir::new("codex-fail");
        let env = synthetic_env(tmp.path());
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });

        let auth_spec = stub_spec(tmp.path(), "codex_auth_required", None);
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &settings,
                "codex",
                None,
                &env,
                Duration::from_secs(5),
                Some(&auth_spec),
            ),
            Err("auth_required")
        );

        let old_spec = stub_spec(tmp.path(), "codex_old_version", None);
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &settings,
                "codex",
                None,
                &env,
                Duration::from_secs(5),
                Some(&old_spec),
            ),
            Err("agent_unavailable")
        );
    }

    #[test]
    fn agy_subprocess_probe_discovers_models_modes_tier_and_closes_session() {
        let tmp = TestDir::new("agy-ok");
        let project = tmp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let marker = tmp.path().join("agy-marker.json");
        let env = synthetic_env(tmp.path());

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "antigravity": { "enabled": true } }
        });

        let spec = stub_spec(tmp.path(), "agy_ok", Some(&marker));
        let direct = probe_agy(
            &spec,
            &project,
            false,
            Instant::now() + Duration::from_secs(5),
        );
        match direct {
            ProbeOutcome::Ok(ref disc) => {
                assert_eq!(disc.version.as_deref(), Some("1.6.1"));
                let acct = disc.account.as_ref().expect("tier account");
                assert_eq!(acct.label, "Google AI Ultra");
                assert_eq!(acct.tier.as_deref(), Some("20x"));
                assert_eq!(acct.email.as_deref(), Some("user@example.test"));
            }
            other => panic!("expected Ok agy discovery, got {other:?}"),
        }

        let live = refresh_with_env(
            tmp.path(),
            &settings,
            "antigravity",
            Some(&project),
            &env,
            Duration::from_secs(5),
            Some(&spec),
        )
        .expect("agy refresh ok");

        assert_eq!(live["id"], "antigravity");
        assert_eq!(live["state"], "available");
        assert_eq!(live["model"], "gemini-3");
        assert_eq!(live["mode"], "default");
        let models = live["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0], json!({ "id": "gemini-3", "name": "Gemini 3" }));
        assert_eq!(
            models[1],
            json!({ "id": "gemini-3-pro", "name": "Gemini 3 Pro" })
        );
        // Auto inserted before Plan, and Full access appended with fullAccess: true.
        let modes = live["modes"].as_array().unwrap();
        let mode_ids: Vec<&str> = modes.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(mode_ids, vec!["default", "auto", "plan", "full-access"]);
        assert_eq!(modes[0]["name"], "Ask");
        assert_eq!(modes[1]["look"], "auto");
        assert_eq!(modes[3]["fullAccess"], true);

        let trace: Value =
            serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(trace["sawPrompt"], false);
        assert_eq!(trace["sawSessionClose"], true);

        // Auth required (-32000) maps cleanly to Err("auth_required").
        let auth_spec = stub_spec(tmp.path(), "agy_auth_required", None);
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &settings,
                "antigravity",
                Some(&project),
                &env,
                Duration::from_secs(5),
                Some(&auth_spec),
            ),
            Err("auth_required")
        );
    }

    #[test]
    fn agy_suspicious_shrink_keeps_cached_model_catalog() {
        let tmp = TestDir::new("agy-shrink");
        let project = tmp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let env = synthetic_env(tmp.path());

        write_file(
            &tmp.path().join("state/agent-options.json"),
            &json!({
                "version": 1,
                "agents": {
                    "antigravity": {
                        "config": [
                            {
                                "id": "model",
                                "name": "Model",
                                "category": "model",
                                "type": "select",
                                "value": "gemini-3-pro",
                                "choices": [
                                    { "value": "gemini-3", "name": "Gemini 3" },
                                    { "value": "gemini-3-pro", "name": "Gemini 3 Pro" }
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
            "agents": { "antigravity": { "enabled": true } }
        });

        let spec = stub_spec(tmp.path(), "agy_shrunk_subset", None);
        let live = refresh_with_env(
            tmp.path(),
            &settings,
            "antigravity",
            Some(&project),
            &env,
            Duration::from_secs(5),
            Some(&spec),
        )
        .expect("refresh falls back to cached catalog");

        assert_eq!(live["state"], "available");
        let models = live["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(live["model"], "gemini-3-pro");
    }

    #[test]
    fn deadline_kills_stalled_child_and_retains_cached_fallback_semantics() {
        let tmp = TestDir::new("timeout-fallback");
        let env = synthetic_env(tmp.path());
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });

        let hang_spec = stub_spec(tmp.path(), "hang_forever", None);

        // Cold profile without cache: timeout must fail cleanly rather than faking success.
        let started = Instant::now();
        let cold = refresh_with_env(
            tmp.path(),
            &settings,
            "codex",
            None,
            &env,
            Duration::from_millis(200),
            Some(&hang_spec),
        );
        assert_eq!(cold, Err("agent_unavailable"));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "stalled probe must be killed promptly at deadline"
        );

        // Non-provisional cached options: timeout retains cached choices with `unchecked` state
        // and respects per-project folder defaults without leaking across folders.
        let proj_a = tmp.path().join("proj-a");
        let proj_b = tmp.path().join("proj-b");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        let key_a = path_key(&proj_a, env.is_windows).unwrap();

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
                                    { "value": "gpt-6-sol", "name": "6 Sol" },
                                    { "value": "gpt-6-luna", "name": "6 Luna" }
                                ]
                            },
                            {
                                "id": "mode",
                                "name": "Mode",
                                "category": "mode",
                                "type": "select",
                                "value": "agent",
                                "choices": [
                                    { "value": "read-only", "name": "Read-only" },
                                    { "value": "agent", "name": "Auto" }
                                ]
                            }
                        ],
                        "remembered": {},
                        "defaults": {
                            key_a: { "model": "gpt-6-luna" }
                        }
                    }
                }
            })
            .to_string(),
        );

        let fallback_a = refresh_with_env(
            tmp.path(),
            &settings,
            "codex",
            Some(&proj_a),
            &env,
            Duration::from_millis(200),
            Some(&hang_spec),
        )
        .expect("cached fallback succeeds");
        assert_eq!(fallback_a["state"], "unchecked");
        assert_eq!(fallback_a["model"], "gpt-6-luna");
        assert_eq!(fallback_a["models"].as_array().unwrap().len(), 2);

        let fallback_b = refresh_with_env(
            tmp.path(),
            &settings,
            "codex",
            Some(&proj_b),
            &env,
            Duration::from_millis(200),
            Some(&hang_spec),
        )
        .expect("cached fallback succeeds for other folder");
        assert_eq!(fallback_b["state"], "unchecked");
        assert!(fallback_b.get("model").is_none());
    }

    #[test]
    fn delegates_unsupported_harnesses_providers_and_custom_proxies_before_spawn() {
        let tmp = TestDir::new("delegate");
        let env = synthetic_env(tmp.path());

        let claude_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "claude-code": { "enabled": true } }
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &claude_settings,
                "claude-code",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("needs_host")
        );

        let codex_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "agentProxies": {
                "codex": {
                    "mode": "custom",
                    "url": "http://proxy.example.test:8080",
                    "noProxy": ""
                }
            }
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &codex_settings,
                "codex",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("needs_host")
        );

        // Missing provider records delegate before spawn.
        write_file(
            &tmp.path().join("state/agent-providers.json"),
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": false,
                        "bindings": [{ "providerId": "relay" }]
                    }
                }
            })
            .to_string(),
        );
        let plain_codex = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &plain_codex,
                "codex",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("needs_host")
        );

        // Invalid agent id and missing project directory reject cleanly before spawn.
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &plain_codex,
                "not a valid id!",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("invalid_request")
        );
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &plain_codex,
                "codex",
                Some(&tmp.path().join("missing-dir")),
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("project_unavailable")
        );
    }

    #[test]
    fn added_agy_isolation_version_and_shared_config_boundaries() {
        let tmp = TestDir::new("agy-added");
        let work_dir = tmp.path().join("agy-work");
        std::fs::create_dir_all(work_dir.join(".gemini/antigravity-cli")).unwrap();
        let project = tmp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let env = synthetic_env(tmp.path());

        // Shared-config added Antigravity must delegate before spawning.
        let shared_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "antigravity": { "enabled": true } },
            "addedAgents": [
                {
                    "id": "antigravity~shared",
                    "name": "Shared Agy",
                    "configDir": work_dir.to_string_lossy(),
                    "sharedConfig": true
                }
            ]
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &shared_settings,
                "antigravity~shared",
                Some(&project),
                &env,
                Duration::from_secs(2),
                None,
            ),
            Err("needs_host")
        );

        // agy 1.5.10 meets default floor (1.5.9) but fails added-agent isolation floor (1.5.16).
        let spec_1510 = stub_spec(tmp.path(), "agy_1_5_10", None);
        let default_res = probe_agy(
            &spec_1510,
            &project,
            false,
            Instant::now() + Duration::from_secs(5),
        );
        assert!(matches!(default_res, ProbeOutcome::Ok(_)));
        let added_res = probe_agy(
            &spec_1510,
            &project,
            true,
            Instant::now() + Duration::from_secs(5),
        );
        assert!(matches!(added_res, ProbeOutcome::UnsupportedVersion));
    }

    #[test]
    fn codex_profile_config_and_noisy_model_list_timeout_cleanup() {
        let tmp = TestDir::new("codex-profile-timeout");
        let project = tmp.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let env = synthetic_env(tmp.path());

        // Active Codex profile overrides layer sandbox/model without trusting project layers.
        let cfg = json!({
            "layers": [
                {
                    "name": { "type": "project" },
                    "config": {
                        "sandbox_mode": "danger-full-access",
                        "approval_policy": "never",
                        "model": "gpt-project-override"
                    }
                },
                {
                    "name": { "type": "user" },
                    "config": {
                        "profile": "strict",
                        "sandbox_mode": "workspace-write",
                        "profiles": {
                            "strict": {
                                "sandbox_mode": "read-only",
                                "model": "gpt-6-luna"
                            }
                        }
                    }
                }
            ]
        });
        assert_eq!(extract_codex_effective_mode(&cfg), "read-only");
        assert_eq!(
            extract_codex_effective_model(&cfg).as_deref(),
            Some("gpt-6-luna")
        );

        // Empty `defaults: {}` keeps folder-scoped isolation on fallback, and a noisy stalled
        // `model/list` must cleanly terminate without deadlocking the stdout reader thread.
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
                                    { "value": "gpt-6-sol", "name": "6 Sol" }
                                ]
                            },
                            {
                                "id": "mode",
                                "name": "Mode",
                                "category": "mode",
                                "type": "select",
                                "value": "read-only",
                                "choices": [
                                    { "value": "read-only", "name": "READ-ONLY" }
                                ]
                            }
                        ],
                        "remembered": {},
                        "defaults": {}
                    }
                }
            })
            .to_string(),
        );

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        let noisy_hang = stub_spec(tmp.path(), "codex_model_list_hang", None);
        let started = Instant::now();
        let fallback = refresh_with_env(
            tmp.path(),
            &settings,
            "codex",
            Some(&project),
            &env,
            Duration::from_millis(500),
            Some(&noisy_hang),
        )
        .expect("cached fallback succeeds on model/list timeout");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "noisy stalled child must not deadlock cleanup"
        );
        assert_eq!(fallback["state"], "unchecked");
        assert!(fallback.get("model").is_none());
        assert_eq!(fallback["modes"][0]["name"], "Read-only");
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_codex_cmd_below_min_version_fails_closed_before_spawn() {
        let tmp = TestDir::new("win-npm-codex-old");
        let npm = tmp.path().join("npm");
        write_file(&npm.join("codex.cmd"), "@echo off");
        let codex_pkg = npm.join("node_modules").join("@openai").join("codex");
        write_file(
            &codex_pkg.join("package.json"),
            r#"{"name":"@openai/codex","version":"0.150.0"}"#,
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
        write_file(
            &win_pkg
                .join("vendor")
                .join("x86_64-pc-windows-msvc")
                .join("bin")
                .join("codex.exe"),
            "stub",
        );

        let mut env = synthetic_env(tmp.path());
        env.path_dirs = vec![npm.to_string_lossy().to_string()];

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &settings,
                "codex",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("agent_unavailable")
        );
    }
}
