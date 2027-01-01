//! Explicit, read-only local CLI discovery for Codex (`codex app-server`),
//! Google Antigravity (`agy acp`), Pi (`pi --mode rpc`), OpenCode (`opencode serve`),
//! and installed ACP CLIs, enforcing bounded deadlines, process-tree cleanup,
//! CLI version floors, credential-free sanitization, isolated config/proxy environment
//! propagation, custom provider-bound model projection, and cached fallback.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use reqwest::blocking::Client;
use reqwest::header::AUTHORIZATION;
use reqwest::redirect::Policy;
use serde_json::{Map, Value, json};

use super::cache::{
    CachedAgentOptions, CachedDefaultSelection, ConfigOption, OptionChoice,
    ProjectedProviderModels, ProjectedSelection, is_custom_proxy_configured, load_profile_cache,
    path_key, project_live_models_for_project, project_live_modes, project_models_from_config,
    project_modes_from_config, project_provider_models, safe_text, safe_version, valid_id,
};
use super::catalog::{
    AGY_ISOLATION_MIN_VERSION, AGY_MIN_VERSION, CODEX_MIN_VERSION, LaunchKind, find_harness,
    harness_of, is_agent_id, is_default_agent, is_valid_agy_model_id,
};
use super::detect::{
    DetectEnv, Detector, compare_versions, is_absolute_path, is_windows_device_path,
};
use super::{has_legacy_unmigrated_state, parse_settings, registered_agents};

/// Default end-to-end deadline for a single explicit CLI refresh probe.
pub(super) const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(12);

const CLOSE_GRACE_MS: u64 = 250;
const SESSION_CLOSE_TIMEOUT_MS: u64 = 1_000;
const MAX_RPC_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_RPC_MESSAGES_PER_CALL: usize = 256;
const MAX_MODEL_LIST_PAGES: usize = 16;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PI_MODELS: usize = 10_000;
const OPENCODE_LOADING_RETRY_MS: u64 = 100;
const PI_MIN_VERSION: &str = "0.81.0";
const OPENCODE_SERVER_MIN_VERSION: &str = "2.3.2";
const OPENCODE_SERVER_MAX_EXCLUSIVE_VERSION: &str = "3.0.0";

const ERR_AUTH_REQUIRED: i64 = -32000;
const ERR_UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProbeKind {
    Claude,
    Codex,
    Antigravity,
    Pi,
    OpenCode,
    Acp(&'static [&'static str]),
}

fn probe_kind(harness_id: &str) -> Option<ProbeKind> {
    match harness_id {
        "claude-code" => Some(ProbeKind::Claude),
        "codex" => Some(ProbeKind::Codex),
        "antigravity" => Some(ProbeKind::Antigravity),
        "pi" => Some(ProbeKind::Pi),
        "opencode" => Some(ProbeKind::OpenCode),
        "amp" | "corust-agent" | "deepagents" | "glm" | "mistral-vibe" | "sigit" => {
            Some(ProbeKind::Acp(&[]))
        }
        "auggie" | "autohand" | "cline" | "codebuddy" | "copilot" | "dirac" | "gemini"
        | "qoder" | "qoder-cn" | "qwen" => Some(ProbeKind::Acp(&["--acp"])),
        "bob" | "crow-cli" | "cursor" | "deveco" | "devin" | "dimcode" | "gitlab-duo" | "goose"
        | "hermes" | "kilo" | "kimi" | "kiro" | "minimax" | "minion" | "muse" | "nova" | "omp"
        | "poolside" | "stakpak" | "vtcode" => Some(ProbeKind::Acp(&["acp"])),
        "codewhale" => Some(ProbeKind::Acp(&["serve", "--acp"])),
        "cortex-code" | "doubao" | "trae" => Some(ProbeKind::Acp(&["acp", "serve"])),
        "droid" => Some(ProbeKind::Acp(&["exec", "--output-format", "acp-daemon"])),
        "fast-agent" => Some(ProbeKind::Acp(&["-x"])),
        "grok" => Some(ProbeKind::Acp(&["agent", "stdio"])),
        "junie" => Some(ProbeKind::Acp(&["--acp=true"])),
        "kimchi" => Some(ProbeKind::Acp(&["--mode", "acp"])),
        // DeepSeek and ZCode have no supported native SDK yet.
        _ => None,
    }
}

/// Applies isolated agent config and proxy environment overrides from `launch::environment`
/// onto `spec` (`Some` sets the variable, `None` removes it).
pub(crate) fn apply_env_map(
    spec: &mut CommandSpec,
    env_map: &BTreeMap<String, Option<String>>,
    is_windows: bool,
) {
    let key_eq = |a: &str, b: &str| {
        if is_windows {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    for (key, value) in env_map {
        spec.env_set.retain(|(existing, _)| !key_eq(existing, key));
        spec.env_remove.retain(|existing| !key_eq(existing, key));
        match value {
            Some(val) => spec.env_set.push((key.clone(), val.clone())),
            None => spec.env_remove.push(key.clone()),
        }
    }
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
    if settings.invalid_default {
        return Err("invalid_settings");
    }
    if has_legacy_unmigrated_state(profile, &settings) {
        return Err("migration_required");
    }

    if !is_agent_id(agent) {
        return Err("invalid_request");
    }
    if harness_of(agent) == "external" {
        return Err("unsupported_agent");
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

    // Validate agent and inherited global proxy configuration before any child spawn.
    let _ = is_custom_proxy_configured(settings_val, settings.agent_proxies.get(agent))?;

    let cache = load_profile_cache(profile)?;
    let provider_cfg = cache.providers.get(agent);
    let official_disabled = provider_cfg.is_some_and(|p| p.official_disabled);
    let has_bindings = provider_cfg.is_some_and(|p| p.has_bindings);

    if official_disabled && !has_bindings {
        return Err("agent_unavailable");
    }

    let projected_providers = if has_bindings {
        let cfg = provider_cfg.expect("has_bindings implies provider_cfg");
        let projected = project_provider_models(spec.id, cfg, &cache.provider_records, false);
        if projected.resolved_bindings == 0 || projected.default_provider_missing {
            // Never ignore dangling/unavailable custom provider bindings or implicitly switch
            // back to the official account.
            return Err("provider_unavailable");
        }
        Some(projected)
    } else {
        None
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
    let explicit_provider_default = matches!(
        provider_cfg.and_then(|p| p.default_selection.as_ref()),
        Some(CachedDefaultSelection::Provider { .. })
    );
    if explicit_provider_default && !has_bindings {
        return Err("provider_unavailable");
    }

    // Provider-only agents (`officialDisabled: true`) are defined by profile bindings; never run
    // an official sign-in probe or expose official choices.
    if official_disabled {
        if spec_override.is_none() {
            let mut detector = Detector::new(env);
            let entry = settings.agents.get(spec.id);
            let uninstalled = entry.is_some_and(|e| e.uninstalled);
            let binary_override = entry.and_then(|e| e.binary_path.as_deref());
            let det = detector.detect(spec, binary_override, uninstalled);
            if !det.installed {
                if det.ambiguous_shim {
                    return Err("unsupported_executable");
                }
                return Err("agent_unavailable");
            }
        }
        let proj = projected_providers.ok_or("provider_unavailable")?;
        if proj.choices.is_empty() {
            return Err("provider_unavailable");
        }
        let cached_modes =
            project_live_modes(agent, cached_opts, start_mode, settings.pi_permission_modes);
        return Ok(build_provider_only_live_agent(
            agent,
            &display_name,
            proj,
            cached_modes,
        ));
    }

    let Some(kind) = probe_kind(spec.id) else {
        if explicit_provider_default {
            if spec_override.is_none() {
                let mut detector = Detector::new(env);
                let entry = settings.agents.get(spec.id);
                let uninstalled = entry.is_some_and(|e| e.uninstalled);
                let binary_override = entry.and_then(|e| e.binary_path.as_deref());
                let det = detector.detect(spec, binary_override, uninstalled);
                if !det.installed {
                    if det.ambiguous_shim {
                        return Err("unsupported_executable");
                    }
                    return Err("agent_unavailable");
                }
            }
            let proj = projected_providers.ok_or("provider_unavailable")?;
            if proj.choices.is_empty() {
                return Err("provider_unavailable");
            }
            let cached_modes =
                project_live_modes(agent, cached_opts, start_mode, settings.pi_permission_modes);
            return Ok(build_provider_only_live_agent(
                agent,
                &display_name,
                proj,
                cached_modes,
            ));
        }
        return Err("unsupported_agent");
    };

    let is_added = !is_default_agent(agent);
    if spec.id == "antigravity" && is_added && info.shared_config {
        // Shared-config isolated Antigravity agents rely on config sync before launch;
        // read-only probes never mutate or bypass shared config isolation.
        return Err("unsupported_agent_config");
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
        return Err("invalid_agent_config");
    }

    // Resolve isolated config and proxy environment variables; never bypass proxy/isolation.
    let launch_env = crate::desktop::agents::launch::environment(settings_val, agent)?;

    let (resolved_program, prefix_args, npm_codex_root) = if let Some(override_spec) = spec_override
    {
        (override_spec.program.clone(), Vec::new(), None)
    } else {
        let mut detector = Detector::new(env);
        let entry = settings.agents.get(spec.id);
        let uninstalled = entry.is_some_and(|e| e.uninstalled);
        let binary_override = entry.and_then(|e| e.binary_path.as_deref());
        let det = detector.detect(spec, binary_override, uninstalled);
        if !det.installed {
            if det.ambiguous_shim {
                return Err("unsupported_executable");
            }
            return Err("agent_unavailable");
        }
        match spec.id {
            "codex" => {
                if let Some(ver) = det
                    .npm_codex_version
                    .as_deref()
                    .or(det.managed_version.as_deref())
                    && compare_versions(ver, CODEX_MIN_VERSION).is_lt()
                {
                    return Err("agent_unavailable");
                }
            }
            "antigravity" => {
                let min_ver = if is_added {
                    AGY_ISOLATION_MIN_VERSION
                } else {
                    AGY_MIN_VERSION
                };
                if let Some(ver) = det.managed_version.as_deref()
                    && compare_versions(ver, min_ver).is_lt()
                {
                    return Err("agent_unavailable");
                }
            }
            "pi" => {
                if let Some(ver) = det.managed_version.as_deref()
                    && compare_versions(ver, PI_MIN_VERSION).is_lt()
                {
                    return Err("agent_unavailable");
                }
            }
            "opencode" => {
                if let Some(ver) = det.managed_version.as_deref()
                    && (compare_versions(ver, OPENCODE_SERVER_MIN_VERSION).is_lt()
                        || !compare_versions(ver, OPENCODE_SERVER_MAX_EXCLUSIVE_VERSION).is_lt())
                {
                    return Err("agent_unavailable");
                }
            }
            _ => {}
        }
        if matches!(spec.launch, LaunchKind::Uvx { .. }) && !det.custom_program {
            return Err("unsupported_agent");
        }
        let (program, args) = super::launch::resolve_program(spec.id, &det, env, Vec::new())
            .map_err(|err| match err {
                "unsupported_shim" => "unsupported_executable",
                other => other,
            })?;
        (program, args, det.npm_codex_package_root.map(PathBuf::from))
    };

    // Keep Codex, Pi, and OpenCode cwd in a neutral empty directory so untrusted project
    // configs or extensions are never loaded; ACP CLIs use the validated project when given.
    let neutral_dir = tempfile::Builder::new()
        .prefix("kettu-agent-probe-")
        .tempdir()
        .map_err(|_| "agent_unavailable")?;
    let deadline = Instant::now() + timeout;

    let outcome = match kind {
        ProbeKind::Claude => {
            probe_claude(&resolved_program, neutral_dir.path(), &launch_env, deadline)
        }
        ProbeKind::Codex => {
            let mut cmd_spec = match spec_override {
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
            apply_env_map(&mut cmd_spec, &launch_env, env.is_windows);
            let config_cwd = validated_project.as_deref().unwrap_or(neutral_dir.path());
            probe_codex(&cmd_spec, config_cwd, deadline)
        }
        ProbeKind::Antigravity => {
            let session_cwd = validated_project.as_deref().unwrap_or(neutral_dir.path());
            let mut cmd_spec = match spec_override {
                Some(over) => over.clone(),
                None => build_agy_command(
                    &resolved_program,
                    session_cwd,
                    config_dir.as_deref(),
                    is_added,
                    env.is_windows,
                ),
            };
            apply_env_map(&mut cmd_spec, &launch_env, env.is_windows);
            probe_agy(&cmd_spec, session_cwd, is_added, deadline)
        }
        ProbeKind::Pi => {
            let mut cmd_spec = match spec_override {
                Some(over) => over.clone(),
                None => build_pi_command(
                    &resolved_program,
                    &prefix_args,
                    neutral_dir.path(),
                    env.is_windows,
                ),
            };
            apply_env_map(&mut cmd_spec, &launch_env, env.is_windows);
            probe_pi(&cmd_spec, settings.pi_permission_modes, deadline)
        }
        ProbeKind::OpenCode => {
            let mut cmd_spec = match spec_override {
                Some(over) => over.clone(),
                None => build_opencode_command(
                    &resolved_program,
                    &prefix_args,
                    neutral_dir.path(),
                    env.is_windows,
                ),
            };
            apply_env_map(&mut cmd_spec, &launch_env, env.is_windows);
            let config_cwd = validated_project.as_deref().unwrap_or(neutral_dir.path());
            probe_opencode(&cmd_spec, config_cwd, deadline)
        }
        ProbeKind::Acp(acp_args) => {
            let session_cwd = validated_project.as_deref().unwrap_or(neutral_dir.path());
            let mut cmd_spec = match spec_override {
                Some(over) => over.clone(),
                None => build_acp_command(
                    &resolved_program,
                    &prefix_args,
                    acp_args,
                    session_cwd,
                    env.is_windows,
                ),
            };
            apply_env_map(&mut cmd_spec, &launch_env, env.is_windows);
            probe_acp(&cmd_spec, session_cwd, deadline)
        }
    };

    resolve_live_agent_with_providers(
        agent,
        &display_name,
        cached_opts,
        custom_models,
        start_mode,
        settings.pi_permission_modes,
        project_key.as_deref(),
        outcome,
        projected_providers,
        explicit_provider_default,
    )
}

fn probe_claude(
    program: &Path,
    cwd: &Path,
    env: &crate::desktop::runtime::Environment,
    deadline: Instant,
) -> ProbeOutcome {
    use claude_agent_sdk::ClaudeClient;
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ProbeOutcome::TransientFailure;
    };
    let options = crate::desktop::runtime::claude::options(program, cwd, env)
        .no_session_persistence(true)
        .tools(Vec::<String>::new())
        .build();
    let result = rt.block_on(async {
        tokio::time::timeout_at(deadline.into(), async {
            let client = ClaudeClient::connect(options).await?;
            let models = client.supported_models();
            let account = client.account_info();
            client.close().await?;
            claude_agent_sdk::Result::Ok((models?, account?))
        })
        .await
    });
    let Ok(Ok((models, account))) = result else {
        return ProbeOutcome::TransientFailure;
    };
    let mut choices = Vec::new();
    let mut seen = HashSet::new();
    let mut levels = Map::new();
    let mut auto = false;
    for model in models {
        let id = model.value;
        if !valid_id(&id)
            || id.starts_with('-')
            || id.starts_with("kettu-provider:")
            || id.chars().any(char::is_whitespace)
            || !seen.insert(id.clone())
        {
            continue;
        }
        auto |= model.supports_auto_mode == Some(true);
        let offered: Vec<_> = model
            .supported_effort_levels
            .into_iter()
            .flatten()
            .filter(|level| !matches!(level, claude_agent_sdk::Effort::Numeric(_)))
            .map(|level| json!({"value":level, "name":level.as_str()}))
            .collect();
        if !offered.is_empty() {
            levels.insert(id.clone(), json!({"choices":offered}));
        }
        choices.push(OptionChoice {
            name: safe_text(&model.display_name, 128).unwrap_or_else(|| id.clone()),
            value: id,
            shown_as: None,
        });
    }
    let Some(first) = choices.first() else {
        return ProbeOutcome::TransientFailure;
    };
    let default = if seen.contains("default") {
        "default".to_owned()
    } else {
        first.value.clone()
    };
    let mut modes = claude_modes();
    if auto {
        modes.choices.insert(
            2,
            OptionChoice {
                value: "auto".into(),
                name: "Auto".into(),
                shown_as: None,
            },
        );
    }
    ProbeOutcome::Ok(ProbedDiscovery {
        auth_confirmed: account.is_some_and(|a| {
            a.email.is_some()
                || [a.token_source, a.api_key_source]
                    .into_iter()
                    .flatten()
                    .any(|s| !s.is_empty() && s != "none")
        }),
        config: vec![
            modes,
            ConfigOption {
                id: "model".into(),
                category: "model".into(),
                value: default,
                choices,
            },
        ],
        levels,
        version: None,
        account: None,
    })
}

pub(super) fn claude_modes() -> ConfigOption {
    ConfigOption {
        id: "mode".into(),
        category: "mode".into(),
        value: "default".into(),
        choices: [
            ("default", "Ask"),
            ("acceptEdits", "Accept edits"),
            ("plan", "Plan"),
            ("bypassPermissions", "Full access"),
        ]
        .into_iter()
        .map(|(id, name)| OptionChoice {
            value: id.into(),
            name: name.into(),
            shown_as: None,
        })
        .collect(),
    }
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
            Err("invalid_agent_config")
        } else {
            Ok(None)
        };
    };
    if dir.chars().any(char::is_control)
        || !is_absolute_path(dir, is_windows)
        || dir.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err("invalid_agent_config");
    }
    if is_windows && is_windows_device_path(dir) {
        return Err("invalid_agent_config");
    }
    let path = PathBuf::from(dir);
    if !path.is_dir() {
        return Err("invalid_agent_config");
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

pub(crate) fn build_pi_command(
    program: &Path,
    prefix_args: &[String],
    neutral_cwd: &Path,
    is_windows: bool,
) -> CommandSpec {
    let mut args = prefix_args.to_vec();
    args.push("--mode".to_string());
    args.push("rpc".to_string());
    args.push("--no-themes".to_string());
    let mut env_set = Vec::new();
    if is_windows {
        env_set.push((
            "NoDefaultCurrentDirectoryInExePath".to_string(),
            "1".to_string(),
        ));
    }
    CommandSpec {
        program: program.to_path_buf(),
        args,
        cwd: neutral_cwd.to_path_buf(),
        env_set,
        env_remove: Vec::new(),
    }
}

pub(crate) fn build_opencode_command(
    program: &Path,
    prefix_args: &[String],
    neutral_cwd: &Path,
    is_windows: bool,
) -> CommandSpec {
    let mut args = prefix_args.to_vec();
    args.extend([
        "serve".to_string(),
        "--stdio".to_string(),
        "--hostname".to_string(),
        "127.0.0.1".to_string(),
        "--port".to_string(),
        "0".to_string(),
    ]);
    let mut env_set = vec![(
        "OPENCODE_DISABLE_PROJECT_CONFIG".to_string(),
        "1".to_string(),
    )];
    if is_windows {
        env_set.push((
            "NoDefaultCurrentDirectoryInExePath".to_string(),
            "1".to_string(),
        ));
    }
    CommandSpec {
        program: program.to_path_buf(),
        args,
        cwd: neutral_cwd.to_path_buf(),
        env_set,
        env_remove: Vec::new(),
    }
}

pub(crate) fn build_acp_command(
    program: &Path,
    prefix_args: &[String],
    acp_args: &[&str],
    cwd: &Path,
    is_windows: bool,
) -> CommandSpec {
    let mut args = prefix_args.to_vec();
    args.extend(acp_args.iter().map(|a| (*a).to_string()));
    let mut env_set = Vec::new();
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
        env_remove: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// LiveAgent merge & cached fallback semantics
// ---------------------------------------------------------------------------

fn build_provider_only_live_agent(
    agent_id: &str,
    name: &str,
    projected: ProjectedProviderModels,
    modes: ProjectedSelection,
) -> Value {
    let models = ProjectedSelection {
        choices: projected.choices,
        value: projected.default_model,
        custom_model_start: None,
    };
    build_live_agent_value(agent_id, name, "unchecked", models, modes)
}

fn merge_provider_models(
    mut models: ProjectedSelection,
    projected: ProjectedProviderModels,
) -> ProjectedSelection {
    if projected.choices.is_empty() {
        return models;
    }
    let mut seen: HashSet<String> = models
        .choices
        .iter()
        .filter_map(|c| c.get("id").and_then(Value::as_str).map(ToString::to_string))
        .collect();
    for choice in projected.choices {
        if let Some(cid) = choice.get("id").and_then(Value::as_str)
            && seen.insert(cid.to_string())
        {
            models.choices.push(choice);
        }
    }
    if let Some(def_val) = projected.default_model {
        models.value = Some(def_val);
    } else if models.value.is_none() {
        models.value = models
            .choices
            .first()
            .and_then(|c| c.get("id").and_then(Value::as_str))
            .map(ToString::to_string);
    }
    models
}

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
    resolve_live_agent_with_providers(
        agent_id,
        name,
        cached_opts,
        custom_models,
        start_mode,
        pi_permission_modes,
        project_key,
        outcome,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve_live_agent_with_providers(
    agent_id: &str,
    name: &str,
    cached_opts: Option<&CachedAgentOptions>,
    custom_models: &[String],
    start_mode: Option<&str>,
    pi_permission_modes: bool,
    project_key: Option<&str>,
    outcome: ProbeOutcome,
    projected_providers: Option<ProjectedProviderModels>,
    explicit_provider_default: bool,
) -> Result<Value, &'static str> {
    let cached_models =
        project_live_models_for_project(agent_id, cached_opts, false, custom_models, project_key);
    let cached_modes = project_live_modes(agent_id, cached_opts, start_mode, pi_permission_modes);

    match outcome {
        ProbeOutcome::AuthRequired => {
            if explicit_provider_default
                && let Some(proj) = projected_providers
                && !proj.choices.is_empty()
            {
                return Ok(build_provider_only_live_agent(
                    agent_id,
                    name,
                    proj,
                    cached_modes,
                ));
            }
            Err("auth_required")
        }
        ProbeOutcome::UnsupportedVersion => Err("agent_unavailable"),
        ProbeOutcome::TransientFailure => {
            if cached_opts.is_some_and(|c| !c.provisional) && !cached_models.choices.is_empty() {
                let models = match projected_providers {
                    Some(proj) => merge_provider_models(cached_models, proj),
                    None => cached_models,
                };
                Ok(build_live_agent_value(
                    agent_id,
                    name,
                    "unchecked",
                    models,
                    cached_modes,
                ))
            } else if explicit_provider_default
                && let Some(proj) = projected_providers
                && !proj.choices.is_empty()
            {
                Ok(build_provider_only_live_agent(
                    agent_id,
                    name,
                    proj,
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

            let base_models = if use_cached_models {
                if !cached_models.choices.is_empty() {
                    cached_models
                } else {
                    ProjectedSelection {
                        choices: Vec::new(),
                        value: None,
                        custom_model_start: None,
                    }
                }
            } else {
                live_models
            };

            let models = match projected_providers {
                Some(proj) => merge_provider_models(base_models, proj),
                None => base_models,
            };
            if models.choices.is_empty() {
                return Err("agent_unavailable");
            }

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

/// Maps ACP `configOptions`, legacy `modes`, and legacy `models` into Kettu `ConfigOption`s.
pub(crate) fn map_acp_config(
    raw_options: Option<&Value>,
    raw_modes: Option<&Value>,
) -> Vec<ConfigOption> {
    map_acp_config_with_models(raw_options, raw_modes, None)
}

pub(crate) fn map_acp_config_with_models(
    raw_options: Option<&Value>,
    raw_modes: Option<&Value>,
    raw_models: Option<&Value>,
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

    if !mapped.iter().any(|o| o.category == "model")
        && let Some(models_obj) = raw_models.and_then(Value::as_object)
        && let Some(avail) = models_obj.get("availableModels").and_then(Value::as_array)
        && !avail.is_empty()
    {
        let mut model_choices = Vec::new();
        for item in avail {
            let Some(mobj) = item.as_object() else {
                continue;
            };
            let Some(id) = mobj
                .get("modelId")
                .or_else(|| mobj.get("id"))
                .or_else(|| mobj.get("value"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = mobj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            model_choices.push(OptionChoice {
                value: id.to_string(),
                name: name.to_string(),
                shown_as: None,
            });
        }
        if !model_choices.is_empty() {
            let current = models_obj
                .get("currentModelId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| model_choices[0].value.clone());
            mapped.push(ConfigOption {
                id: "__model".to_string(),
                category: "model".to_string(),
                value: current,
                choices: model_choices,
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
// Generic ACP (`--acp` / `acp`) read-only probe
// ---------------------------------------------------------------------------

pub(crate) fn probe_acp(spec: &CommandSpec, session_cwd: &Path, deadline: Instant) -> ProbeOutcome {
    let Ok(mut rpc) = JsonRpcSession::spawn(spec) else {
        return ProbeOutcome::TransientFailure;
    };

    let client_info = json!({
        "name": "Oinas",
        "title": "Oinas",
        "version": APP_VERSION,
    });
    let dual_params = json!({
        "protocolVersion": 2,
        "info": client_info,
        "capabilities": {},
        "clientInfo": {
            "name": "Oinas",
            "title": "Oinas",
            "version": APP_VERSION,
        },
        "clientCapabilities": {},
    });
    let init = match rpc.request("initialize", Some(dual_params), deadline) {
        Ok(val) => val,
        Err(RpcCallError::Rpc {
            code: ERR_AUTH_REQUIRED,
            ..
        }) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(RpcCallError::Rpc { code, .. })
            if matches!(
                code,
                ERR_UNSUPPORTED_PROTOCOL_VERSION | ERR_INVALID_PARAMS | ERR_INVALID_REQUEST
            ) =>
        {
            match rpc.request(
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
            ) {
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
            }
        }
        Err(_) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
    };

    let proto = init.get("protocolVersion").and_then(Value::as_u64);
    if !matches!(proto, Some(1 | 2)) {
        rpc.shutdown();
        return ProbeOutcome::TransientFailure;
    }

    let version = init
        .get("agentInfo")
        .or_else(|| init.get("info"))
        .and_then(Value::as_object)
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str)
        .and_then(safe_version);

    let caps = init
        .get("agentCapabilities")
        .or_else(|| init.get("capabilities"))
        .and_then(Value::as_object);
    let has_auth_status = caps
        .and_then(|c| c.get("auth"))
        .and_then(Value::as_object)
        .and_then(|a| a.get("status"))
        .is_some_and(|v| !v.is_null());

    let mut account = None;
    if has_auth_status {
        match rpc.request("auth/status", Some(json!({})), deadline) {
            Ok(status_val) => {
                if let Some((state, status_account)) = map_reported_auth_status(&status_val) {
                    if state == "unauthenticated" {
                        rpc.shutdown();
                        return ProbeOutcome::AuthRequired;
                    }
                    account = status_account;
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

    let session = match rpc.request(
        "session/new",
        Some(json!({
            "cwd": session_cwd.to_string_lossy(),
            "mcpServers": [],
        })),
        deadline,
    ) {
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

    let config = map_acp_config_with_models(
        session.get("configOptions"),
        session.get("modes"),
        session.get("models"),
    );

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
        levels: Map::new(),
        version,
        account,
        config,
        auth_confirmed: true,
    })
}

// ---------------------------------------------------------------------------
// Pi (`pi --mode rpc`) read-only probe
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct PiProbeModel {
    provider: String,
    id: String,
    name: String,
    reasoning: Option<bool>,
}

enum PiRpcError {
    AuthRequired,
    Transient,
}

fn pi_needs_sign_in(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("api key")
        || lower.contains("not configured")
        || lower.contains("unauthorized")
        || lower.contains("authentication")
        || lower.contains("/login")
}

fn parse_pi_probe_model(raw: &Value) -> Option<PiProbeModel> {
    let obj = raw.as_object()?;
    let provider = obj.get("provider").and_then(Value::as_str)?.trim();
    let id = obj.get("id").and_then(Value::as_str)?.trim();
    if provider.is_empty()
        || id.is_empty()
        || provider.starts_with("kettu_")
        || (provider.eq_ignore_ascii_case("unknown") && id.eq_ignore_ascii_case("unknown"))
    {
        return None;
    }
    let full = format!("{provider}/{id}");
    if !valid_id(&full) {
        return None;
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    let reasoning = obj.get("reasoning").and_then(Value::as_bool);
    Some(PiProbeModel {
        provider: provider.to_string(),
        id: id.to_string(),
        name: name.to_string(),
        reasoning,
    })
}

pub(crate) fn probe_pi(
    spec: &CommandSpec,
    pi_permission_modes: bool,
    deadline: Instant,
) -> ProbeOutcome {
    let Ok(mut rpc) = JsonRpcSession::spawn(spec) else {
        return ProbeOutcome::TransientFailure;
    };

    let state_data = match rpc.request_pi("get_state", deadline) {
        Ok(data) => data,
        Err(PiRpcError::AuthRequired) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(PiRpcError::Transient) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
    };

    let active_model = state_data
        .as_ref()
        .and_then(|d| d.get("model"))
        .and_then(parse_pi_probe_model);

    let models_data = match rpc.request_pi("get_available_models", deadline) {
        Ok(data) => data,
        Err(PiRpcError::AuthRequired) => {
            rpc.shutdown();
            return ProbeOutcome::AuthRequired;
        }
        Err(PiRpcError::Transient) => {
            rpc.shutdown();
            return ProbeOutcome::TransientFailure;
        }
    };

    rpc.shutdown();

    let mut raw_models: Vec<PiProbeModel> = models_data
        .as_ref()
        .and_then(|d| d.get("models"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(MAX_PI_MODELS)
                .filter_map(parse_pi_probe_model)
                .collect()
        })
        .unwrap_or_default();

    if raw_models.is_empty() && active_model.is_none() {
        return ProbeOutcome::AuthRequired;
    }

    if let Some(active) = active_model.as_ref()
        && !raw_models
            .iter()
            .any(|m| m.provider == active.provider && m.id == active.id)
    {
        raw_models.insert(0, active.clone());
    }

    // Group models by provider while preserving first-seen order.
    let mut provider_order: Vec<String> = Vec::new();
    for m in &raw_models {
        if !provider_order.contains(&m.provider) {
            provider_order.push(m.provider.clone());
        }
    }

    let mut model_choices = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut levels = Map::new();
    for prov in &provider_order {
        for m in raw_models.iter().filter(|item| &item.provider == prov) {
            let value = format!("{}/{}", m.provider, m.id);
            if !seen_ids.insert(value.clone()) {
                continue;
            }
            if m.reasoning == Some(true) {
                levels.insert(
                    value.clone(),
                    json!({
                        "value": "medium",
                        "choices": [
                            { "value": "low", "name": "low" },
                            { "value": "medium", "name": "medium" },
                            { "value": "high", "name": "high" }
                        ]
                    }),
                );
            }
            model_choices.push(OptionChoice {
                value,
                name: format!("{}/{}", m.provider, m.name),
                shown_as: None,
            });
        }
    }

    let mut config = Vec::new();
    if pi_permission_modes {
        config.push(ConfigOption {
            id: "mode".to_string(),
            category: "mode".to_string(),
            value: "auto".to_string(),
            choices: vec![
                OptionChoice {
                    value: "default".to_string(),
                    name: "Ask".to_string(),
                    shown_as: None,
                },
                OptionChoice {
                    value: "accept-edits".to_string(),
                    name: "Accept edits".to_string(),
                    shown_as: None,
                },
                OptionChoice {
                    value: "auto".to_string(),
                    name: "Auto".to_string(),
                    shown_as: None,
                },
                OptionChoice {
                    value: "plan".to_string(),
                    name: "Plan".to_string(),
                    shown_as: None,
                },
                OptionChoice {
                    value: "full-access".to_string(),
                    name: "Full access".to_string(),
                    shown_as: None,
                },
            ],
        });
    }

    if !model_choices.is_empty() {
        let default_model = active_model
            .map(|m| format!("{}/{}", m.provider, m.id))
            .unwrap_or_else(|| model_choices[0].value.clone());
        config.push(ConfigOption {
            id: "model".to_string(),
            category: "model".to_string(),
            value: default_model,
            choices: model_choices,
        });
    }

    ProbeOutcome::Ok(ProbedDiscovery {
        levels,
        version: None,
        account: None,
        config,
        auth_confirmed: true,
    })
}

// ---------------------------------------------------------------------------
// OpenCode (`opencode serve --stdio`) read-only loopback HTTP probe
// ---------------------------------------------------------------------------

enum OpenCodeHttpErr {
    AuthRequired,
    Transient,
}

fn validate_loopback_base_url(url: &str) -> Option<&str> {
    let port_str = url.strip_prefix("http://127.0.0.1:")?;
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(url)
}

fn opencode_listening_url(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let url = value.get("url").and_then(Value::as_str)?;
    validate_loopback_base_url(url).map(ToString::to_string)
}

pub(crate) fn probe_opencode(
    spec: &CommandSpec,
    config_cwd: &Path,
    deadline: Instant,
) -> ProbeOutcome {
    let mut pass_bytes = [0u8; 32];
    if getrandom::fill(&mut pass_bytes).is_err() {
        return ProbeOutcome::TransientFailure;
    }
    let password = URL_SAFE_NO_PAD.encode(pass_bytes);

    let mut oc_spec = spec.clone();
    oc_spec
        .env_set
        .retain(|(k, _)| !k.eq_ignore_ascii_case("OPENCODE_PASSWORD"));
    oc_spec
        .env_remove
        .retain(|k| !k.eq_ignore_ascii_case("OPENCODE_PASSWORD"));
    oc_spec
        .env_set
        .push(("OPENCODE_PASSWORD".to_string(), password.clone()));

    let Ok(mut rpc) = JsonRpcSession::spawn(&oc_spec) else {
        return ProbeOutcome::TransientFailure;
    };

    let mut base_url = None;
    for _ in 0..MAX_RPC_MESSAGES_PER_CALL {
        match rpc.recv_line(deadline) {
            Ok(line) => {
                if let Some(url) = opencode_listening_url(&line) {
                    base_url = Some(url);
                    break;
                }
            }
            Err(_) => break,
        }
    }

    let outcome = match base_url {
        Some(url) => probe_opencode_http(&url, &password, config_cwd, deadline),
        None => ProbeOutcome::TransientFailure,
    };

    rpc.shutdown();
    outcome
}

fn opencode_http_get(
    client: &Client,
    base_url: &str,
    auth_header: &str,
    path: &str,
    deadline: Instant,
) -> Result<Option<Value>, OpenCodeHttpErr> {
    let url = format!("{base_url}{path}");
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(OpenCodeHttpErr::Transient);
        }
        let resp = client
            .get(&url)
            .header(AUTHORIZATION, auth_header)
            .timeout(remaining)
            .send()
            .map_err(|_| OpenCodeHttpErr::Transient)?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(OpenCodeHttpErr::Transient);
        }
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(OpenCodeHttpErr::AuthRequired);
        }
        if status.as_u16() == 503 {
            let sleep_for = remaining.min(Duration::from_millis(OPENCODE_LOADING_RETRY_MS));
            if sleep_for.is_zero() {
                return Err(OpenCodeHttpErr::Transient);
            }
            thread::sleep(sleep_for);
            continue;
        }
        if !status.is_success() {
            return Err(OpenCodeHttpErr::Transient);
        }
        let mut raw = Vec::new();
        resp.take((MAX_HTTP_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|_| OpenCodeHttpErr::Transient)?;
        if raw.len() > MAX_HTTP_RESPONSE_BYTES {
            return Err(OpenCodeHttpErr::Transient);
        }
        if raw.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        let parsed =
            serde_json::from_slice::<Value>(&raw).map_err(|_| OpenCodeHttpErr::Transient)?;
        return Ok(Some(parsed));
    }
}

pub(crate) fn probe_opencode_http(
    base_url: &str,
    password: &str,
    config_cwd: &Path,
    deadline: Instant,
) -> ProbeOutcome {
    if validate_loopback_base_url(base_url).is_none() || password.is_empty() {
        return ProbeOutcome::TransientFailure;
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return ProbeOutcome::TransientFailure;
    }
    let Ok(client) = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(remaining.min(Duration::from_secs(5)))
        .timeout(remaining)
        .build()
    else {
        return ProbeOutcome::TransientFailure;
    };
    let auth_header = format!(
        "Basic {}",
        BASE64_STANDARD.encode(format!("opencode:{password}").as_bytes())
    );

    let info = match opencode_http_get(&client, base_url, &auth_header, "/api/info", deadline) {
        Ok(Some(val)) => val,
        Ok(None) => return ProbeOutcome::TransientFailure,
        Err(OpenCodeHttpErr::AuthRequired) => return ProbeOutcome::AuthRequired,
        Err(OpenCodeHttpErr::Transient) => return ProbeOutcome::TransientFailure,
    };
    let version = info
        .get("version")
        .and_then(Value::as_str)
        .and_then(safe_version);
    let Some(ver) = version.as_deref() else {
        return ProbeOutcome::UnsupportedVersion;
    };
    if compare_versions(ver, OPENCODE_SERVER_MIN_VERSION).is_lt()
        || !compare_versions(ver, OPENCODE_SERVER_MAX_EXCLUSIVE_VERSION).is_lt()
    {
        return ProbeOutcome::UnsupportedVersion;
    }

    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("directory", &config_cwd.to_string_lossy())
        .finish();
    let models_val = match opencode_http_get(
        &client,
        base_url,
        &auth_header,
        &format!("/api/model?{query}"),
        deadline,
    ) {
        Ok(val) => val,
        Err(OpenCodeHttpErr::AuthRequired) => return ProbeOutcome::AuthRequired,
        Err(OpenCodeHttpErr::Transient) => return ProbeOutcome::TransientFailure,
    };
    let agents_val = match opencode_http_get(
        &client,
        base_url,
        &auth_header,
        &format!("/api/agent?{query}"),
        deadline,
    ) {
        Ok(val) => val,
        Err(OpenCodeHttpErr::AuthRequired) => return ProbeOutcome::AuthRequired,
        Err(OpenCodeHttpErr::Transient) => return ProbeOutcome::TransientFailure,
    };
    let default_val = opencode_http_get(
        &client,
        base_url,
        &auth_header,
        &format!("/api/model/default?{query}"),
        deadline,
    )
    .ok()
    .flatten();

    let mut raw_models: Vec<(String, String, String, Vec<String>)> = Vec::new();
    if let Some(items) = models_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_array)
    {
        for item in items.iter().take(2048) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let (Some(provider_id), Some(id)) = (
                obj.get("providerID")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.starts_with("kettu_")),
                obj.get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) else {
                continue;
            };
            let display = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let variants: Vec<String> = obj
                .get("variants")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.get("id").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && valid_id(s))
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            raw_models.push((
                provider_id.to_string(),
                id.to_string(),
                display.to_string(),
                variants,
            ));
        }
    }
    raw_models.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));

    let mut model_choices = Vec::new();
    let mut seen_models = HashSet::new();
    let mut levels = Map::new();
    for (provider_id, id, display, variants) in &raw_models {
        let value = format!("{provider_id}/{id}");
        if !valid_id(&value) || !seen_models.insert(value.clone()) {
            continue;
        }
        if !variants.is_empty() {
            let mut effort_choices: Vec<Value> = variants
                .iter()
                .map(|v| json!({ "value": v, "name": capitalize_first(v) }))
                .collect();
            effort_choices.push(json!({ "value": "default", "name": "Default" }));
            levels.insert(
                value.clone(),
                json!({ "value": "default", "choices": effort_choices }),
            );
        }
        model_choices.push(OptionChoice {
            value,
            name: format!("{provider_id}/{display}"),
            shown_as: None,
        });
    }

    let default_model = default_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_object)
        .and_then(|d| {
            let pid = d.get("providerID").and_then(Value::as_str)?.trim();
            let mid = d.get("id").and_then(Value::as_str)?.trim();
            if pid.is_empty() || mid.is_empty() || pid.starts_with("kettu_") {
                return None;
            }
            Some(format!("{pid}/{mid}"))
        });

    let mut mode_choices = Vec::new();
    if let Some(items) = agents_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_array)
    {
        let mut seen_modes = HashSet::new();
        for item in items.iter().take(256) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if obj.get("mode").and_then(Value::as_str) != Some("primary")
                || obj.get("hidden").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            let Some(id) = obj
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !seen_modes.insert(id.to_string()) {
                continue;
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            mode_choices.push(OptionChoice {
                value: id.to_string(),
                name: name.to_string(),
                shown_as: None,
            });
        }
    }

    let mut config = Vec::new();
    if !model_choices.is_empty() {
        let value = default_model
            .filter(|v| model_choices.iter().any(|c| c.value == *v))
            .unwrap_or_else(|| model_choices[0].value.clone());
        config.push(ConfigOption {
            id: "model".to_string(),
            category: "model".to_string(),
            value,
            choices: model_choices,
        });
    }
    if !mode_choices.is_empty() {
        let value = if mode_choices.iter().any(|c| c.value == "build") {
            "build".to_string()
        } else {
            mode_choices[0].value.clone()
        };
        config.push(ConfigOption {
            id: "mode".to_string(),
            category: "mode".to_string(),
            value,
            choices: mode_choices,
        });
    }

    ProbeOutcome::Ok(ProbedDiscovery {
        levels,
        version,
        account: None,
        config,
        auth_confirmed: true,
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

    fn recv_line(&mut self, deadline: Instant) -> Result<String, RpcCallError> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(RpcCallError::Timeout);
        }
        let Some(rx) = self.rx.as_ref() else {
            return Err(RpcCallError::Closed);
        };
        match rx.recv_timeout(remaining) {
            Ok(LineEvent::Line(text)) => Ok(text),
            Ok(LineEvent::TooLarge) => Err(RpcCallError::Io),
            Ok(LineEvent::Eof) => Err(RpcCallError::Closed),
            Err(RecvTimeoutError::Timeout) => Err(RpcCallError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(RpcCallError::Closed),
        }
    }

    fn request_pi(
        &mut self,
        cmd_type: &str,
        deadline: Instant,
    ) -> Result<Option<Value>, PiRpcError> {
        if Instant::now() >= deadline {
            return Err(PiRpcError::Transient);
        }
        let req_id = format!("p{}", self.next_id);
        self.next_id += 1;
        self.write_json(&json!({ "id": req_id, "type": cmd_type }))
            .map_err(|_| PiRpcError::Transient)?;

        for _ in 0..MAX_RPC_MESSAGES_PER_CALL {
            let line = self
                .recv_line(deadline)
                .map_err(|_| PiRpcError::Transient)?;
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
            if obj.get("type").and_then(Value::as_str) != Some("response") {
                continue;
            }
            if obj.get("id").and_then(Value::as_str) != Some(req_id.as_str()) {
                continue;
            }
            if obj.get("success").and_then(Value::as_bool) == Some(true) {
                return Ok(obj.get("data").cloned());
            }
            let err_msg = obj.get("error").and_then(Value::as_str).unwrap_or("");
            return if pi_needs_sign_in(err_msg) {
                Err(PiRpcError::AuthRequired)
            } else {
                Err(PiRpcError::Transient)
            };
        }
        Err(PiRpcError::Transient)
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
            let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or_default();
            let id = msg.get("id").cloned();

            if matches!(method, "turn/start" | "thread/start" | "session/prompt")
                || msg_type == "prompt"
            {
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
                "pi_ok" => match msg_type {
                    "get_state" => send(json!({
                        "type": "response",
                        "id": id,
                        "success": true,
                        "data": {
                            "sessionId": "pi-probe-1",
                            "model": {
                                "provider": "anthropic",
                                "id": "claude-sonnet-4",
                                "name": "Claude Sonnet 4",
                                "reasoning": true
                            },
                            "thinkingLevel": "medium",
                            "isStreaming": false
                        }
                    })),
                    "get_available_models" => send(json!({
                        "type": "response",
                        "id": id,
                        "success": true,
                        "data": {
                            "models": [
                                {
                                    "provider": "anthropic",
                                    "id": "claude-sonnet-4",
                                    "name": "Claude Sonnet 4",
                                    "reasoning": true
                                },
                                {
                                    "provider": "openai",
                                    "id": "gpt-6-sol",
                                    "name": "GPT-6 Sol",
                                    "reasoning": false
                                },
                                {
                                    "provider": "kettu_relay",
                                    "id": "hidden-managed",
                                    "name": "Managed"
                                }
                            ]
                        }
                    })),
                    _ => {}
                },
                "pi_auth_required" => match msg_type {
                    "get_state" => send(json!({
                        "type": "response",
                        "id": id,
                        "success": true,
                        "data": {
                            "sessionId": "pi-probe-empty",
                            "model": null,
                            "thinkingLevel": "off",
                            "isStreaming": false
                        }
                    })),
                    "get_available_models" => send(json!({
                        "type": "response",
                        "id": id,
                        "success": true,
                        "data": { "models": [] }
                    })),
                    _ => {}
                },
                "acp_v1_fallback_ok" => match method {
                    "initialize" => {
                        let req_ver = msg
                            .get("params")
                            .and_then(|p| p.get("protocolVersion"))
                            .and_then(Value::as_u64);
                        if req_ver == Some(2) {
                            send(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {
                                    "code": -32022,
                                    "message": "Unsupported protocol version"
                                }
                            }));
                        } else {
                            send(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "protocolVersion": 1,
                                    "agentInfo": { "name": "gemini", "version": "0.5.0" },
                                    "agentCapabilities": {}
                                }
                            }));
                        }
                    }
                    "session/new" => send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "sessionId": "acp-probe-1",
                            "models": {
                                "currentModelId": "gemini-2.5-pro",
                                "availableModels": [
                                    { "modelId": "gemini-2.5-pro", "name": "Gemini 2.5 Pro" },
                                    { "modelId": "gemini-2.5-flash", "name": "Gemini 2.5 Flash" }
                                ]
                            },
                            "modes": {
                                "currentModeId": "default",
                                "availableModes": [
                                    { "id": "default", "name": "Default" },
                                    { "id": "auto", "name": "Auto" }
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
                "codex_proxy_env" => match method {
                    "initialize" => send(json!({
                        "id": id,
                        "result": {
                            "userAgent": "codex-cli/0.175.0",
                            "codexHome": "/unused"
                        }
                    })),
                    "initialized" => {}
                    "account/read" => send(json!({
                        "id": id,
                        "result": {
                            "requiresOpenaiAuth": true,
                            "account": { "type": "apiKey" }
                        }
                    })),
                    "model/list" => send(json!({
                        "id": id,
                        "result": {
                            "data": [
                                { "id": "gpt-6-sol", "displayName": "gpt-6-sol", "isDefault": true }
                            ],
                            "nextCursor": null
                        }
                    })),
                    "config/read" => send(json!({
                        "id": id,
                        "result": { "config": {}, "layers": [] }
                    })),
                    _ => {}
                },
                _ => break,
            }
        }

        if let Some(marker_path) = marker {
            let http_proxy = std::env::var("HTTP_PROXY")
                .ok()
                .or_else(|| std::env::var("http_proxy").ok());
            let _ = std::fs::write(
                marker_path,
                json!({
                    "sawPrompt": saw_prompt,
                    "sawSessionClose": saw_session_close,
                    "sawIncludeHiddenRetry": saw_include_hidden_retry,
                    "httpProxy": http_proxy,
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
    fn rejects_unsupported_harnesses_missing_providers_and_malformed_inputs_before_spawn() {
        let tmp = TestDir::new("reject-boundaries");
        let env = synthetic_env(tmp.path());

        let deepseek_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "deepseek": { "enabled": true } }
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &deepseek_settings,
                "deepseek",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("unsupported_agent")
        );

        let external_default = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "general": { "defaultAgent": "external~muse-0123456789ab" },
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &external_default,
                "codex",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("invalid_settings")
        );

        let bad_proxy_settings = json!({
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
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &bad_proxy_settings,
                "codex",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("invalid_proxy")
        );

        // External agent id is explicitly unsupported by local CLI refresh.
        let plain_codex = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &plain_codex,
                "external~muse-0123456789ab",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("unsupported_agent")
        );

        // Missing provider records fail closed before spawn without switching to official.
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
            Err("provider_unavailable")
        );

        // Corrupt agent-providers.json fails closed before spawn.
        write_file(&tmp.path().join("state/agent-providers.json"), "{broken");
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
            Err("invalid_provider_state")
        );
        let _ = std::fs::remove_file(tmp.path().join("state/agent-providers.json"));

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

        // Legacy unmigrated profile state returns migration_required before spawn.
        let legacy_dir = TestDir::new("legacy-migration");
        write_file(
            &legacy_dir.path().join("state/sessions.json"),
            r#"{"version":1,"sessions":[]}"#,
        );
        assert_eq!(
            refresh_with_env(
                legacy_dir.path(),
                &json!({ "version": 1 }),
                "codex",
                None,
                &env,
                Duration::from_secs(1),
                None,
            ),
            Err("migration_required")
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

        // Shared-config added Antigravity fails closed before spawning.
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
            Err("unsupported_agent_config")
        );

        // Missing or traversal configDir on an added agent fails closed with invalid_agent_config.
        let bad_dir_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "addedAgents": [
                {
                    "id": "codex~bad",
                    "name": "Bad Codex",
                    "configDir": tmp.path().join("does-not-exist").to_string_lossy()
                }
            ]
        });
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &bad_dir_settings,
                "codex~bad",
                Some(&project),
                &env,
                Duration::from_secs(2),
                None,
            ),
            Err("invalid_agent_config")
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

    #[test]
    fn pi_and_acp_subprocess_probes_discover_models_modes_and_auth() {
        let tmp = TestDir::new("pi-acp-probes");
        let project = tmp.path().join("repo");
        std::fs::create_dir_all(&project).unwrap();
        let pi_marker = tmp.path().join("pi-marker.json");
        let acp_marker = tmp.path().join("acp-marker.json");
        let env = synthetic_env(tmp.path());

        let pi_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "pi": { "enabled": true, "permissionModes": true } }
        });
        let pi_spec = stub_spec(tmp.path(), "pi_ok", Some(&pi_marker));
        let pi_live = refresh_with_env(
            tmp.path(),
            &pi_settings,
            "pi",
            Some(&project),
            &env,
            Duration::from_secs(5),
            Some(&pi_spec),
        )
        .expect("pi refresh succeeds");
        assert_eq!(pi_live["id"], "pi");
        assert_eq!(pi_live["state"], "available");
        assert_eq!(pi_live["model"], "anthropic/claude-sonnet-4");
        assert_eq!(pi_live["mode"], "auto");
        let pi_models = pi_live["models"].as_array().unwrap();
        assert_eq!(pi_models.len(), 2);
        assert_eq!(pi_models[0]["id"], "anthropic/claude-sonnet-4");
        assert_eq!(pi_models[1]["id"], "openai/gpt-6-sol");
        assert!(pi_live["levels"]["anthropic/claude-sonnet-4"].is_object());
        let pi_trace: Value =
            serde_json::from_str(&std::fs::read_to_string(&pi_marker).unwrap()).unwrap();
        assert_eq!(pi_trace["sawPrompt"], false);

        let pi_auth_spec = stub_spec(tmp.path(), "pi_auth_required", None);
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &pi_settings,
                "pi",
                None,
                &env,
                Duration::from_secs(5),
                Some(&pi_auth_spec),
            ),
            Err("auth_required")
        );

        let gemini_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "gemini": { "enabled": true } }
        });
        let acp_spec = stub_spec(tmp.path(), "acp_v1_fallback_ok", Some(&acp_marker));
        let acp_live = refresh_with_env(
            tmp.path(),
            &gemini_settings,
            "gemini",
            Some(&project),
            &env,
            Duration::from_secs(5),
            Some(&acp_spec),
        )
        .expect("acp v1 fallback refresh succeeds");
        assert_eq!(acp_live["id"], "gemini");
        assert_eq!(acp_live["state"], "available");
        assert_eq!(acp_live["model"], "gemini-2.5-pro");
        assert_eq!(acp_live["mode"], "default");
        assert_eq!(acp_live["models"].as_array().unwrap().len(), 2);
        let acp_trace: Value =
            serde_json::from_str(&std::fs::read_to_string(&acp_marker).unwrap()).unwrap();
        assert_eq!(acp_trace["sawPrompt"], false);
        assert_eq!(acp_trace["sawSessionClose"], true);
    }

    #[test]
    fn opencode_loopback_http_probe_discovers_models_and_enforces_version_and_auth() {
        use std::io::{BufRead as _, BufReader as StdBufReader, Write as _};
        use std::net::TcpListener;

        let tmp = TestDir::new("opencode-http");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let expected_auth = format!(
            "Basic {}",
            BASE64_STANDARD.encode(b"opencode:test-secret-pass")
        );

        let server = thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = StdBufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                let _ = reader.read_line(&mut request_line);
                let mut auth_ok = false;
                loop {
                    let mut hdr = String::new();
                    if reader.read_line(&mut hdr).unwrap_or(0) == 0 || hdr == "\r\n" || hdr == "\n"
                    {
                        break;
                    }
                    if let Some((k, v)) = hdr.split_once(':')
                        && k.eq_ignore_ascii_case("authorization")
                        && v.trim() == expected_auth
                    {
                        auth_ok = true;
                    }
                }
                let path = request_line.split_whitespace().nth(1).unwrap_or("/");
                let (status, body) = if !auth_ok {
                    ("401 Unauthorized", json!({ "error": "unauthorized" }))
                } else if path == "/api/info" {
                    ("200 OK", json!({ "version": "2.4.0" }))
                } else if path.starts_with("/api/model/default") {
                    (
                        "200 OK",
                        json!({ "data": { "providerID": "openai", "id": "gpt-6-sol" } }),
                    )
                } else if path.starts_with("/api/model") {
                    (
                        "200 OK",
                        json!({
                            "data": [
                                {
                                    "providerID": "openai",
                                    "id": "gpt-6-sol",
                                    "name": "GPT-6 Sol",
                                    "enabled": true,
                                    "variants": [{ "id": "high" }]
                                },
                                {
                                    "providerID": "kettu_relay",
                                    "id": "internal-model",
                                    "name": "Managed",
                                    "enabled": true
                                }
                            ]
                        }),
                    )
                } else if path.starts_with("/api/agent") {
                    (
                        "200 OK",
                        json!({
                            "data": [
                                { "id": "build", "name": "Build", "mode": "primary", "hidden": false },
                                { "id": "plan", "name": "Plan", "mode": "primary", "hidden": false },
                                { "id": "sub", "name": "Subagent", "mode": "subagent", "hidden": false }
                            ]
                        }),
                    )
                } else {
                    ("404 Not Found", json!({}))
                };
                let body_str = body.to_string();
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_str}",
                    body_str.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let base_url = format!("http://127.0.0.1:{port}");
        let outcome = probe_opencode_http(
            &base_url,
            "test-secret-pass",
            tmp.path(),
            Instant::now() + Duration::from_secs(5),
        );
        let _ = server.join();

        match outcome {
            ProbeOutcome::Ok(disc) => {
                assert_eq!(disc.version.as_deref(), Some("2.4.0"));
                let model_opt = disc.config.iter().find(|o| o.category == "model").unwrap();
                assert_eq!(model_opt.value, "openai/gpt-6-sol");
                assert_eq!(model_opt.choices.len(), 1);
                assert!(disc.levels.contains_key("openai/gpt-6-sol"));
                let mode_opt = disc.config.iter().find(|o| o.category == "mode").unwrap();
                assert_eq!(mode_opt.value, "build");
                assert_eq!(mode_opt.choices.len(), 2);
            }
            other => panic!("expected Ok opencode discovery, got {other:?}"),
        }
    }

    #[test]
    fn custom_provider_projection_and_no_implicit_account_switch() {
        let tmp = TestDir::new("provider-refresh");
        let env = synthetic_env(tmp.path());

        write_file(
            &tmp.path().join("state/providers.json"),
            &json!({
                "version": 1,
                "providers": [
                    {
                        "id": "relay",
                        "name": "Relay",
                        "disabled": false,
                        "modelsPicked": true,
                        "endpoints": { "responses": "https://relay.example.test/v1" },
                        "models": [
                            { "id": "m1", "name": "Relay M1", "enabled": true, "recommended": true }
                        ]
                    },
                    {
                        "id": "disabled_relay",
                        "name": "Disabled",
                        "disabled": true,
                        "endpoints": { "responses": "https://disabled.example.test/v1" },
                        "models": [
                            { "id": "m2", "name": "M2", "enabled": true }
                        ]
                    }
                ]
            })
            .to_string(),
        );

        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true, "name": "Codex" } },
            "workflow": {
                "customModels": { "codex": ["local/custom-1"] }
            }
        });

        // 1. officialDisabled: true projects only custom provider models without spawning CLI.
        write_file(
            &tmp.path().join("state/agent-providers.json"),
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": true,
                        "bindings": [{ "providerId": "relay", "mainModel": "m1" }]
                    }
                }
            })
            .to_string(),
        );
        let hang_spec = stub_spec(tmp.path(), "hang_forever", None);
        let provider_only = refresh_with_env(
            tmp.path(),
            &settings,
            "codex",
            None,
            &env,
            Duration::from_millis(200),
            Some(&hang_spec),
        )
        .expect("provider-only refresh succeeds without official probe");
        assert_eq!(provider_only["state"], "unchecked");
        assert_eq!(provider_only["model"], "kettu-provider:relay/m1");
        assert!(provider_only.get("customModelStart").is_none());
        assert_eq!(provider_only["models"].as_array().unwrap().len(), 1);

        // 2. officialDisabled: false with provider default merges official + provider + custom models.
        write_file(
            &tmp.path().join("state/agent-providers.json"),
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": false,
                        "defaultSelection": {
                            "kind": "provider",
                            "providerId": "relay",
                            "model": "m1"
                        },
                        "bindings": [{ "providerId": "relay", "mainModel": "m1" }]
                    }
                }
            })
            .to_string(),
        );
        let ok_spec = stub_spec(tmp.path(), "codex_ok", None);
        let merged = refresh_with_env(
            tmp.path(),
            &settings,
            "codex",
            None,
            &env,
            Duration::from_secs(5),
            Some(&ok_spec),
        )
        .expect("merged official + provider refresh succeeds");
        assert_eq!(merged["state"], "available");
        assert_eq!(merged["model"], "kettu-provider:relay/m1");
        assert_eq!(merged["customModelStart"], 2);
        let models = merged["models"].as_array().unwrap();
        assert_eq!(models.len(), 4);
        assert_eq!(models[2]["id"], "local/custom-1");
        assert_eq!(models[3]["id"], "kettu-provider:relay/m1");

        // 3. Explicit provider default that is disabled must fail closed (no switch to official).
        write_file(
            &tmp.path().join("state/agent-providers.json"),
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": false,
                        "defaultSelection": {
                            "kind": "provider",
                            "providerId": "disabled_relay",
                            "model": "m2"
                        },
                        "bindings": [{ "providerId": "disabled_relay", "mainModel": "m2" }]
                    }
                }
            })
            .to_string(),
        );
        assert_eq!(
            refresh_with_env(
                tmp.path(),
                &settings,
                "codex",
                None,
                &env,
                Duration::from_secs(5),
                Some(&ok_spec),
            ),
            Err("provider_unavailable")
        );

        // 4. Explicit official default with signed-out CLI must fail with auth_required
        // (no implicit switch to bound custom provider).
        write_file(
            &tmp.path().join("state/agent-providers.json"),
            &json!({
                "version": 1,
                "agents": {
                    "codex": {
                        "officialDisabled": false,
                        "defaultSelection": { "kind": "official" },
                        "bindings": [{ "providerId": "relay", "mainModel": "m1" }]
                    }
                }
            })
            .to_string(),
        );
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
    }

    #[test]
    fn apply_env_map_sets_and_removes_variables_and_custom_proxy_runs_natively() {
        let mut spec = CommandSpec {
            program: PathBuf::from("/bin/codex"),
            args: vec!["app-server".to_string()],
            cwd: PathBuf::from("/tmp"),
            env_set: vec![("GEMINI_API_KEY".to_string(), "stale".to_string())],
            env_remove: vec!["HTTP_PROXY".to_string()],
        };
        let mut env_map = BTreeMap::new();
        env_map.insert(
            "HTTP_PROXY".to_string(),
            Some("http://proxy.example.test:8080".to_string()),
        );
        env_map.insert("GEMINI_API_KEY".to_string(), None);
        apply_env_map(&mut spec, &env_map, false);
        assert!(spec.env_set.contains(&(
            "HTTP_PROXY".to_string(),
            "http://proxy.example.test:8080".to_string()
        )));
        assert!(!spec.env_remove.contains(&"HTTP_PROXY".to_string()));
        assert!(!spec.env_set.iter().any(|(k, _)| k == "GEMINI_API_KEY"));
        assert!(spec.env_remove.contains(&"GEMINI_API_KEY".to_string()));

        // Custom proxy configuration runs natively through launch::environment without rejection.
        let tmp = TestDir::new("custom-proxy");
        let marker = tmp.path().join("proxy-marker.json");
        let env = synthetic_env(tmp.path());
        let proxy_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "agentProxies": {
                "codex": {
                    "mode": "custom",
                    "url": "http://proxy.example.test:8080",
                    "noProxy": "localhost"
                }
            }
        });
        let proxy_spec = stub_spec(tmp.path(), "codex_proxy_env", Some(&marker));
        let live = refresh_with_env(
            tmp.path(),
            &proxy_settings,
            "codex",
            None,
            &env,
            Duration::from_secs(5),
            Some(&proxy_spec),
        )
        .expect("custom proxy refresh succeeds natively");
        assert_eq!(live["state"], "available");
        let trace: Value =
            serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(trace["httpProxy"], "http://proxy.example.test:8080");
    }
}
