//! Process-free native agent launch resolution for `runtime::Turn`.
//!
//! Resolves trusted absolute binaries and actual launch arguments from settings
//! and read-only local installation discovery without spawning any program,
//! parsing arbitrary shell shims, widening permissions, or bypassing host-owned
//! proxy, provider, or account-isolation policies.

mod shim;

use std::path::PathBuf;

use serde_json::Value;

use super::cache::sanitize_agent_proxy;
use super::catalog::{
    AGY_MIN_VERSION, CODEX_MIN_VERSION, find_harness, harness_of, is_agent_id, is_default_agent,
    is_full_access_mode, is_retired_harness,
};
use super::detect::{
    DetectEnv, Detector, compare_versions, is_executable_file, is_strict_windows_absolute_path,
    is_windows_device_path, is_windows_native_program,
};
use super::{parse_settings, registered_agents};

const AGY_FULL_ACCESS_MODE: &str = "dangerously-skip-permissions";
const AGY_FULL_ACCESS_FLAG: &str = "--dangerously-skip-permissions";
const PI_MIN_VERSION: &str = "0.81.0";
const OPENCODE_SERVER_MIN_VERSION: &str = "2.3.2";
const OPENCODE_SERVER_MAX_EXCLUSIVE_VERSION: &str = "3.0.0";
const MAX_ID_CHARS: usize = 256;
const MAX_PATH_CHARS: usize = 32_767;

#[derive(Clone, Copy, Debug)]
enum LaunchTarget {
    CodexAppServer,
    AntigravityAcp,
    PiRpc,
    OpenCodeServe,
    Acp {
        args: &'static [&'static str],
        requires_explicit_binary: bool,
        delegate_if_managed_package: bool,
    },
}

/// Resolves `(program, args)` for a native `runtime::Turn` using the current process
/// environment without executing any binary or inspecting user profiles.
pub(super) fn launch(
    settings: &Value,
    agent: &str,
    mode: Option<&str>,
    resume: Option<&str>,
) -> Result<(PathBuf, Vec<String>), &'static str> {
    let env = DetectEnv::from_process_only();
    launch_with_env(settings, agent, mode, resume, &env)
}

pub(super) fn launch_with_env(
    settings_val: &Value,
    agent: &str,
    mode: Option<&str>,
    resume: Option<&str>,
    env: &DetectEnv,
) -> Result<(PathBuf, Vec<String>), &'static str> {
    let settings = parse_settings(settings_val)?;
    if settings_val
        .get("unread")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err("needs_host");
    }

    if !is_agent_id(agent) {
        return Err("invalid_request");
    }
    if harness_of(agent) == "external" {
        return Err("needs_host");
    }
    if harness_of(agent) == "fake-agent" || is_retired_harness(agent) {
        return Err("agent_unavailable");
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

    // Added accounts and custom config directories require host-managed env isolation
    // (such as CODEX_HOME or AGY_CLI_FORCE_FILE_TOKEN_STORAGE) that Turn does not carry.
    if !is_default_agent(agent) || info.config_dir.is_some() {
        return Err("needs_host");
    }

    check_proxy_policy(settings_val, settings.agent_proxies.get(agent))?;
    check_provider_and_agent_config(settings_val, agent, spec.id)?;

    let target = launch_target(spec.id).ok_or("needs_host")?;
    let args = build_launch_args(target, agent, mode, resume, settings.pi_permission_modes)?;

    let mut detector = Detector::new(env);
    let entry = settings.agents.get(spec.id);
    let uninstalled = entry.is_some_and(|e| e.uninstalled);
    let binary_override = entry.and_then(|e| e.binary_path.as_deref());
    let det = detector.detect(spec, binary_override, uninstalled);

    if det.missing_custom_program {
        return if det.ambiguous_shim {
            Err("needs_host")
        } else {
            Err("agent_unavailable")
        };
    }

    match target {
        LaunchTarget::Acp {
            delegate_if_managed_package: true,
            ..
        } if det.package_installed => {
            // Cline prefers its managed @cline/sdk package over ACP when installed by Kettu.
            return Err("needs_host");
        }
        LaunchTarget::Acp {
            requires_explicit_binary: true,
            ..
        } if !det.custom_program => {
            // uvx harnesses require host-side uv version checks and package pinning.
            return Err("needs_host");
        }
        _ => {}
    }

    check_known_version_floor(spec.id, &det)?;

    let raw_program = det
        .resolved_program
        .as_deref()
        .or(det.release_program.as_deref());
    let Some(program_str) = raw_program else {
        return if det.ambiguous_shim || det.package_installed || det.installed {
            Err("needs_host")
        } else {
            Err("agent_unavailable")
        };
    };

    validate_program_path_syntax(program_str, env.is_windows)?;

    if env.is_windows && !is_windows_native_program(program_str) {
        let resolved =
            shim::resolve_windows_npm_cli_shim(spec.id, program_str, env).ok_or("needs_host")?;
        if spec.id == "pi"
            && let Some(ver) = resolved.version.as_deref()
            && compare_versions(ver, PI_MIN_VERSION).is_lt()
        {
            return Err("unsupported_version");
        }
        let node_str = resolved.node_exe.to_str().ok_or("needs_host")?;
        let program = validate_trusted_binary(node_str, true)?;
        let script_str = resolved.script_path.to_str().ok_or("needs_host")?;
        let mut final_args = Vec::with_capacity(1 + args.len());
        final_args.push(script_str.to_string());
        final_args.extend(args);
        return Ok((program, final_args));
    }

    let program = validate_trusted_binary(program_str, env.is_windows)?;
    Ok((program, args))
}

fn check_proxy_policy(root: &Value, agent_proxy: Option<&Value>) -> Result<(), &'static str> {
    let sanitized_agent = sanitize_agent_proxy(agent_proxy).ok_or("needs_host")?;
    let agent_mode = sanitized_agent
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("needs_host")?;

    match agent_mode {
        "environment" => Ok(()),
        "custom" | "direct" => Err("needs_host"),
        "follow" => {
            let Some(global_proxy) = root.get("proxy").filter(|v| !v.is_null()) else {
                return Ok(());
            };
            let sanitized_global = sanitize_agent_proxy(Some(global_proxy)).ok_or("needs_host")?;
            match sanitized_global.get("mode").and_then(Value::as_str) {
                Some("environment") => Ok(()),
                _ => Err("needs_host"),
            }
        }
        _ => Err("needs_host"),
    }
}

fn check_provider_and_agent_config(
    root: &Value,
    agent: &str,
    harness_id: &str,
) -> Result<(), &'static str> {
    if let Some(raw_agent_providers) = root.get("agentProviders").filter(|v| !v.is_null()) {
        let map = raw_agent_providers.as_object().ok_or("needs_host")?;
        let entry = map.get(agent).or_else(|| map.get(harness_id));
        if let Some(raw_entry) = entry.filter(|v| !v.is_null()) {
            let obj = raw_entry.as_object().ok_or("needs_host")?;
            let has_bindings = match obj.get("bindings") {
                None | Some(Value::Null) => false,
                Some(Value::Array(items)) => !items.is_empty(),
                Some(_) => return Err("needs_host"),
            };
            let official_disabled = obj
                .get("officialDisabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if has_bindings {
                return Err("needs_host");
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
                return Err("needs_host");
            }
        }
    }

    if let Some(entry) = root
        .get("agents")
        .and_then(Value::as_object)
        .and_then(|agents| agents.get(harness_id))
        .and_then(Value::as_object)
    {
        for unsupported_key in [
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
        ] {
            if entry.get(unsupported_key).is_some_and(|v| !v.is_null()) {
                return Err("needs_host");
            }
        }
    }

    Ok(())
}

fn check_known_version_floor(
    harness_id: &str,
    det: &super::detect::HarnessDetection,
) -> Result<(), &'static str> {
    match harness_id {
        "codex" => {
            if let Some(ver) = det
                .npm_codex_version
                .as_deref()
                .or(det.managed_version.as_deref())
                && compare_versions(ver, CODEX_MIN_VERSION).is_lt()
            {
                return Err("unsupported_version");
            }
        }
        "antigravity" => {
            if let Some(ver) = det.managed_version.as_deref()
                && compare_versions(ver, AGY_MIN_VERSION).is_lt()
            {
                return Err("unsupported_version");
            }
        }
        "pi" => {
            if let Some(ver) = det.managed_version.as_deref()
                && compare_versions(ver, PI_MIN_VERSION).is_lt()
            {
                return Err("unsupported_version");
            }
        }
        "opencode" => {
            if let Some(ver) = det.managed_version.as_deref()
                && (compare_versions(ver, OPENCODE_SERVER_MIN_VERSION).is_lt()
                    || !compare_versions(ver, OPENCODE_SERVER_MAX_EXCLUSIVE_VERSION).is_lt())
            {
                return Err("needs_host");
            }
        }
        _ => {}
    }
    Ok(())
}

fn launch_target(harness_id: &str) -> Option<LaunchTarget> {
    match harness_id {
        "codex" => Some(LaunchTarget::CodexAppServer),
        "antigravity" => Some(LaunchTarget::AntigravityAcp),
        "pi" => Some(LaunchTarget::PiRpc),
        "opencode" => Some(LaunchTarget::OpenCodeServe),
        "cline" => Some(LaunchTarget::Acp {
            args: &["--acp"],
            requires_explicit_binary: false,
            delegate_if_managed_package: true,
        }),
        "fast-agent" => Some(LaunchTarget::Acp {
            args: &["-x"],
            requires_explicit_binary: true,
            delegate_if_managed_package: false,
        }),
        "minion" => Some(LaunchTarget::Acp {
            args: &["acp"],
            requires_explicit_binary: true,
            delegate_if_managed_package: false,
        }),
        // Known ACP harnesses aligned with src/agent-host/agents/*.ts and runtime/acp/preflight.rs.
        "amp" | "corust-agent" | "deepagents" | "glm" | "mistral-vibe" | "sigit" => {
            Some(LaunchTarget::Acp {
                args: &[],
                requires_explicit_binary: false,
                delegate_if_managed_package: false,
            })
        }
        "auggie" | "autohand" | "codebuddy" | "copilot" | "dirac" | "gemini" | "qoder"
        | "qoder-cn" | "qwen" => Some(LaunchTarget::Acp {
            args: &["--acp"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        "bob" | "crow-cli" | "cursor" | "deveco" | "devin" | "dimcode" | "gitlab-duo" | "goose"
        | "hermes" | "kilo" | "kimi" | "kiro" | "minimax" | "muse" | "nova" | "omp"
        | "poolside" | "stakpak" | "vtcode" => Some(LaunchTarget::Acp {
            args: &["acp"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        "codewhale" => Some(LaunchTarget::Acp {
            args: &["serve", "--acp"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        "cortex-code" | "doubao" | "trae" => Some(LaunchTarget::Acp {
            args: &["acp", "serve"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        "droid" => Some(LaunchTarget::Acp {
            args: &["exec", "--output-format", "acp-daemon"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        "grok" => Some(LaunchTarget::Acp {
            args: &["agent", "stdio"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        "junie" => Some(LaunchTarget::Acp {
            args: &["--acp=true"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        "kimchi" => Some(LaunchTarget::Acp {
            args: &["--mode", "acp"],
            requires_explicit_binary: false,
            delegate_if_managed_package: false,
        }),
        // Non-native SDK/custom protocols (`claude-code`, `deepseek`, `zcode`) delegate to host.
        _ => None,
    }
}

fn build_launch_args(
    target: LaunchTarget,
    agent: &str,
    mode: Option<&str>,
    resume: Option<&str>,
    pi_permission_modes: bool,
) -> Result<Vec<String>, &'static str> {
    match target {
        LaunchTarget::CodexAppServer => {
            if let Some(raw_mode) = mode {
                validate_token_str(raw_mode, false)?;
                if !matches!(
                    raw_mode,
                    "read-only"
                        | "workspace-write"
                        | "agent"
                        | "danger-full-access-ask"
                        | "agent-full-access"
                ) {
                    return Err("needs_host");
                }
            }
            if let Some(raw_resume) = resume {
                validate_token_str(raw_resume, false)?;
            }
            Ok(vec!["app-server".to_string()])
        }
        LaunchTarget::AntigravityAcp => {
            if let Some(raw_resume) = resume {
                validate_id_str(raw_resume)?;
            }
            let mut args = vec!["acp".to_string()];
            if let Some(raw_mode) = mode {
                validate_id_str(raw_mode)?;
                if raw_mode == AGY_FULL_ACCESS_MODE {
                    args.push(AGY_FULL_ACCESS_FLAG.to_string());
                } else if is_full_access_mode(raw_mode.trim(), agent) {
                    // Never widen permissions or emit the bypass flag for non-exact full modes.
                    return Err("needs_host");
                }
            }
            Ok(args)
        }
        LaunchTarget::PiRpc => {
            match mode {
                None if !pi_permission_modes => {}
                Some("full-access") => {}
                None => return Err("needs_host"),
                Some(raw_mode) => {
                    validate_id_str(raw_mode)?;
                    return Err("needs_host");
                }
            }
            let mut args = vec![
                "--mode".to_string(),
                "rpc".to_string(),
                "--no-themes".to_string(),
            ];
            if let Some(raw_resume) = resume {
                validate_pi_session_id(raw_resume)?;
                args.push("--session-id".to_string());
                args.push(raw_resume.to_string());
            }
            Ok(args)
        }
        LaunchTarget::OpenCodeServe => {
            if let Some(raw_mode) = mode {
                validate_id_str(raw_mode)?;
            }
            if let Some(raw_resume) = resume {
                validate_id_str(raw_resume)?;
            }
            Ok(vec![
                "serve".to_string(),
                "--stdio".to_string(),
                "--hostname".to_string(),
                "127.0.0.1".to_string(),
                "--port".to_string(),
                "0".to_string(),
            ])
        }
        LaunchTarget::Acp { args, .. } => {
            if let Some(raw_mode) = mode {
                validate_id_str(raw_mode)?;
            }
            if let Some(raw_resume) = resume {
                validate_id_str(raw_resume)?;
            }
            Ok(args.iter().map(|s| (*s).to_string()).collect())
        }
    }
}

fn validate_id_str(raw: &str) -> Result<(), &'static str> {
    if raw.chars().any(char::is_control) {
        return Err("invalid_request");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_ID_CHARS {
        return Err("invalid_request");
    }
    Ok(())
}

fn validate_token_str(raw: &str, allow_spaces: bool) -> Result<(), &'static str> {
    if raw.chars().any(char::is_control) {
        return Err("invalid_request");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_ID_CHARS {
        return Err("invalid_request");
    }
    if !allow_spaces && trimmed.chars().any(char::is_whitespace) {
        return Err("invalid_request");
    }
    Ok(())
}

fn validate_pi_session_id(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty()
        || raw.trim() != raw
        || raw.len() > MAX_ID_CHARS
        || raw.bytes().any(|b| b < 0x20 || b == 0x7F)
        || raw.starts_with('-')
    {
        return Err("invalid_request");
    }
    Ok(())
}

fn validate_program_path_syntax(raw: &str, is_windows: bool) -> Result<(), &'static str> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_CHARS
        || raw.chars().any(char::is_control)
        || raw.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err("invalid_request");
    }

    if is_windows {
        if is_windows_device_path(raw) || !is_strict_windows_absolute_path(raw) {
            return Err("invalid_request");
        }
    } else if !raw.starts_with('/') {
        return Err("invalid_request");
    }

    Ok(())
}

fn validate_trusted_binary(raw: &str, is_windows: bool) -> Result<PathBuf, &'static str> {
    validate_program_path_syntax(raw, is_windows)?;

    if is_windows && !is_windows_native_program(raw) {
        // Native runtime::stdio spawns directly without cmd.exe.
        return Err("needs_host");
    }

    let path = PathBuf::from(raw);
    if !path.is_absolute() || !is_executable_file(&path) {
        return Err("agent_unavailable");
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::runtime::Turn;
    use serde_json::json;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kettu-desktop-launch-test-{}-{}-{}",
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
            harnesses_dirs: vec![root.join("harnesses")],
        }
    }

    fn turn_for(
        agent: &str,
        program: PathBuf,
        args: Vec<String>,
        cwd: &Path,
        mode: Option<&str>,
        resume: Option<&str>,
    ) -> Turn {
        Turn {
            agent: agent.to_string(),
            program,
            args,
            cwd: cwd.to_path_buf(),
            resume: resume.map(ToString::to_string),
            model: None,
            mode: mode.map(ToString::to_string),
            effort: None,
            text: "hello".to_string(),
            images: Vec::new(),
            files: Vec::new(),
            provider: None,
            mcp_servers: Vec::new(),
        }
    }

    #[test]
    fn resolves_codex_agy_pi_opencode_and_acp_agents_matching_runtime_preflights() {
        let tmp = TempDir::new("native-targets");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };

        for cmd in [
            "codex",
            "agy",
            "pi",
            "opencode",
            "gemini",
            "droid",
            "grok",
            "junie",
            "traecli",
            "amp-acp",
            "kimchi",
            "codewhale",
            "cline",
        ] {
            make_exec(&bin.join(format!("{cmd}{ext}")));
        }

        let env = synthetic_env(tmp.path(), vec![bin.clone()], is_win);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "codex": { "enabled": true },
                "antigravity": { "enabled": true },
                "pi": { "enabled": true },
                "opencode": { "enabled": true },
                "gemini": { "enabled": true },
                "droid": { "enabled": true },
                "grok": { "enabled": true },
                "junie": { "enabled": true },
                "trae": { "enabled": true },
                "amp": { "enabled": true },
                "kimchi": { "enabled": true },
                "codewhale": { "enabled": true },
                "cline": { "enabled": true }
            }
        });

        let (codex_prog, codex_args) = launch_with_env(
            &settings,
            "codex",
            Some("workspace-write"),
            Some("thr-1"),
            &env,
        )
        .expect("codex resolves");
        assert_eq!(codex_prog, bin.join(format!("codex{ext}")));
        assert_eq!(codex_args, vec!["app-server"]);
        assert!(
            turn_for(
                "codex",
                codex_prog,
                codex_args,
                tmp.path(),
                Some("workspace-write"),
                Some("thr-1")
            )
            .supports()
        );

        let (agy_prog, agy_args) =
            launch_with_env(&settings, "antigravity", Some("default"), None, &env)
                .expect("agy default resolves");
        assert_eq!(agy_prog, bin.join(format!("agy{ext}")));
        assert_eq!(agy_args, vec!["acp"]);
        assert!(
            turn_for(
                "antigravity",
                agy_prog,
                agy_args,
                tmp.path(),
                Some("default"),
                None
            )
            .supports()
        );

        let (agy_full_prog, agy_full_args) = launch_with_env(
            &settings,
            "antigravity",
            Some("dangerously-skip-permissions"),
            None,
            &env,
        )
        .expect("agy exact full mode resolves");
        assert_eq!(agy_full_args, vec!["acp", "--dangerously-skip-permissions"]);
        assert!(
            turn_for(
                "antigravity",
                agy_full_prog,
                agy_full_args,
                tmp.path(),
                Some("dangerously-skip-permissions"),
                None
            )
            .supports()
        );

        let (pi_prog, pi_args) =
            launch_with_env(&settings, "pi", None, Some("sess-42"), &env).expect("pi rpc resolves");
        assert_eq!(pi_prog, bin.join(format!("pi{ext}")));
        assert_eq!(
            pi_args,
            vec!["--mode", "rpc", "--no-themes", "--session-id", "sess-42"]
        );
        assert!(turn_for("pi", pi_prog, pi_args, tmp.path(), None, Some("sess-42")).supports());

        let (oc_prog, oc_args) =
            launch_with_env(&settings, "opencode", None, None, &env).expect("opencode resolves");
        assert_eq!(oc_prog, bin.join(format!("opencode{ext}")));
        assert_eq!(
            oc_args,
            vec!["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"]
        );

        let acp_cases: &[(&str, &[&str])] = &[
            ("gemini", &["--acp"]),
            ("droid", &["exec", "--output-format", "acp-daemon"]),
            ("grok", &["agent", "stdio"]),
            ("junie", &["--acp=true"]),
            ("trae", &["acp", "serve"]),
            ("amp", &[]),
            ("kimchi", &["--mode", "acp"]),
            ("codewhale", &["serve", "--acp"]),
            ("cline", &["--acp"]),
        ];
        for &(agent_id, expected_args) in acp_cases {
            let (prog, args) = launch_with_env(&settings, agent_id, None, None, &env)
                .unwrap_or_else(|e| panic!("{agent_id} should resolve, got {e}"));
            let expected_vec: Vec<String> =
                expected_args.iter().map(|s| (*s).to_string()).collect();
            assert_eq!(args, expected_vec, "args mismatch for {agent_id}");
            assert!(
                turn_for(agent_id, prog, args, tmp.path(), None, None).supports(),
                "Turn::supports() must accept launched {agent_id}"
            );
        }
    }

    #[test]
    fn enforces_exact_full_mode_and_permission_policies() {
        let tmp = TempDir::new("modes");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        make_exec(&bin.join(format!("agy{ext}")));
        make_exec(&bin.join(format!("codex{ext}")));
        make_exec(&bin.join(format!("pi{ext}")));

        let env = synthetic_env(tmp.path(), vec![bin], is_win);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "antigravity": { "enabled": true },
                "codex": { "enabled": true },
                "pi": { "enabled": true, "permissionModes": true }
            },
            "startModes": {
                "antigravity": "dangerously-skip-permissions"
            }
        });

        // startModes must never silently widen mode=None to bypass permissions.
        let (_, agy_none_args) =
            launch_with_env(&settings, "antigravity", None, None, &env).expect("agy default ok");
        assert_eq!(agy_none_args, vec!["acp"]);

        // Non-exact full-access aliases for Antigravity must delegate, never emit bypass flag.
        for alias in [
            "full-access",
            "yolo",
            "bypassPermissions",
            "agent-full-access",
            " dangerously-skip-permissions ",
        ] {
            assert_eq!(
                launch_with_env(&settings, "antigravity", Some(alias), None, &env),
                Err("needs_host"),
                "antigravity alias {alias:?} must delegate"
            );
        }

        // Codex only accepts exact supported modes.
        assert!(launch_with_env(&settings, "codex", Some("agent-full-access"), None, &env).is_ok());
        assert_eq!(
            launch_with_env(&settings, "codex", Some("full-access"), None, &env),
            Err("needs_host")
        );
        assert_eq!(
            launch_with_env(&settings, "codex", Some(" agent-full-access "), None, &env),
            Err("needs_host")
        );

        // Pi with permissionModes=true delegates mode=None and restricted modes, allowing only exact full-access.
        assert_eq!(
            launch_with_env(&settings, "pi", None, None, &env),
            Err("needs_host")
        );
        assert_eq!(
            launch_with_env(&settings, "pi", Some("plan"), None, &env),
            Err("needs_host")
        );
        assert!(launch_with_env(&settings, "pi", Some("full-access"), None, &env).is_ok());
        assert_eq!(
            launch_with_env(&settings, "pi", Some("--flag-inject"), None, &env),
            Err("needs_host")
        );
        assert_eq!(
            launch_with_env(
                &settings,
                "pi",
                Some("full-access"),
                Some("--no-session"),
                &env
            ),
            Err("invalid_request")
        );
    }

    #[test]
    fn preserves_disabled_uninstalled_added_proxy_provider_and_unsupported_protocol_gates() {
        let tmp = TempDir::new("policies");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        for cmd in ["codex", "claude", "dsh", "zcode", "cline"] {
            make_exec(&bin.join(format!("{cmd}{ext}")));
        }

        // Install managed cline package to verify cline-sdk delegation precedence.
        let cline_pkg = tmp.path().join("harnesses/cline/3.0.74");
        write_file(
            &cline_pkg.join("installed.json"),
            r#"{"package":"cline","version":"3.0.74","installedAt":1}"#,
        );
        write_file(
            &cline_pkg.join("node_modules/cline/package.json"),
            r#"{"bin":"./bin/cline.js"}"#,
        );
        write_file(
            &cline_pkg.join("node_modules/cline/bin/cline.js"),
            "// stub",
        );

        let env = synthetic_env(tmp.path(), vec![bin], is_win);

        // Disabled, hidden, uninstalled, unregistered agents return agent_unavailable.
        let disabled = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "disabledAgents": ["codex"]
        });
        assert_eq!(
            launch_with_env(&disabled, "codex", None, None, &env),
            Err("agent_unavailable")
        );

        let hidden = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true, "hidden": true } }
        });
        assert_eq!(
            launch_with_env(&hidden, "codex", None, None, &env),
            Err("agent_unavailable")
        );

        // Added account & custom configDir delegate before spawn.
        let added = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "codex": { "enabled": true, "configDir": tmp.path().to_string_lossy() }
            },
            "addedAgents": [
                {
                    "id": "codex~work",
                    "name": "Work Codex",
                    "configDir": tmp.path().to_string_lossy()
                }
            ]
        });
        assert_eq!(
            launch_with_env(&added, "codex", None, None, &env),
            Err("needs_host")
        );
        assert_eq!(
            launch_with_env(&added, "codex~work", None, None, &env),
            Err("needs_host")
        );

        // Custom proxy and direct proxy (both global and per-agent) delegate.
        for proxy_cfg in [
            json!({ "proxy": { "mode": "custom", "url": "http://proxy.test:8080", "noProxy": "" } }),
            json!({ "proxy": { "mode": "direct" } }),
            json!({ "agentProxies": { "codex": { "mode": "custom", "url": "http://proxy.test:8080", "noProxy": "" } } }),
            json!({ "agentProxies": { "codex": { "mode": "direct" } } }),
        ] {
            let mut settings = json!({
                "version": 1,
                "agentRegistrationVersion": 1,
                "agents": { "codex": { "enabled": true } }
            });
            for (k, v) in proxy_cfg.as_object().unwrap() {
                settings[k] = v.clone();
            }
            assert_eq!(
                launch_with_env(&settings, "codex", None, None, &env),
                Err("needs_host"),
                "proxy config {proxy_cfg} must delegate"
            );
        }

        // Custom providers and officialDisabled in settings fail closed.
        let with_providers = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "agentProviders": {
                "codex": { "officialDisabled": false, "bindings": [{ "providerId": "p1" }] }
            }
        });
        assert_eq!(
            launch_with_env(&with_providers, "codex", None, None, &env),
            Err("needs_host")
        );

        let official_off = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } },
            "agentProviders": {
                "codex": { "officialDisabled": true, "bindings": [] }
            }
        });
        assert_eq!(
            launch_with_env(&official_off, "codex", None, None, &env),
            Err("agent_unavailable")
        );

        // Non-native protocols and managed cline-sdk delegate.
        let multi = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "claude-code": { "enabled": true },
                "deepseek": { "enabled": true },
                "zcode": { "enabled": true },
                "cline": { "enabled": true },
                "fast-agent": { "enabled": true }
            }
        });
        for id in ["claude-code", "deepseek", "zcode", "cline", "fast-agent"] {
            assert_eq!(
                launch_with_env(&multi, id, None, None, &env),
                Err("needs_host"),
                "{id} must delegate"
            );
        }

        // Unread fallback settings and custom agent env/endpoint fields fail closed.
        let unread = json!({
            "version": 1,
            "unread": true,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            launch_with_env(&unread, "codex", None, None, &env),
            Err("needs_host")
        );

        let custom_env = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true, "baseUrl": "https://relay.example.test" } }
        });
        assert_eq!(
            launch_with_env(&custom_env, "codex", None, None, &env),
            Err("needs_host")
        );
    }

    #[test]
    fn enforces_known_managed_version_floors_without_executing_binaries() {
        let tmp = TempDir::new("version-floors");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };

        // Managed OpenCode archive below 2.3.2 delegates to host (ACP fallback/check).
        let oc_old = tmp.path().join("harnesses").join("opencode").join("2.2.0");
        write_file(
            &oc_old.join("installed.json"),
            &format!(
                r#"{{"version":"2.2.0","url":"https://example.test/oc","sha256":"abc","cmd":"./opencode{ext}","installedAt":1}}"#
            ),
        );
        make_exec(&oc_old.join(format!("opencode{ext}")));

        let env = synthetic_env(tmp.path(), vec![], is_win);
        let oc_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "opencode": { "enabled": true } }
        });
        assert_eq!(
            launch_with_env(&oc_settings, "opencode", None, None, &env),
            Err("needs_host")
        );

        // Managed OpenCode archive 2.3.2 resolves to opencode serve.
        let oc_ok = tmp.path().join("harnesses").join("opencode").join("2.3.2");
        write_file(
            &oc_ok.join("installed.json"),
            &format!(
                r#"{{"version":"2.3.2","url":"https://example.test/oc","sha256":"def","cmd":"./opencode{ext}","installedAt":2}}"#
            ),
        );
        let oc_bin = oc_ok.join(format!("opencode{ext}"));
        make_exec(&oc_bin);
        let (prog, args) = launch_with_env(&oc_settings, "opencode", None, None, &env)
            .expect("opencode 2.3.2 resolves");
        assert_eq!(prog, oc_bin);
        assert_eq!(
            args,
            vec!["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"]
        );
    }

    #[test]
    fn rejects_relative_path_hijack_and_missing_custom_binary_override() {
        let tmp = TempDir::new("path-safety");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        make_exec(&bin.join(format!("codex{ext}")));

        // Relative PATH entries must be ignored (no cwd PATH hijack).
        let mut env = synthetic_env(tmp.path(), vec![], is_win);
        env.path_dirs = vec![".".to_string(), "bin".to_string()];
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            launch_with_env(&settings, "codex", None, None, &env),
            Err("agent_unavailable")
        );

        // Relative or missing binaryPath override must never fall back to PATH.
        let env_with_bin = synthetic_env(tmp.path(), vec![bin], is_win);
        let rel_override = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true, "binaryPath": "codex" } }
        });
        assert_eq!(
            launch_with_env(&rel_override, "codex", None, None, &env_with_bin),
            Err("agent_unavailable")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_codex_cmd_resolves_verified_vendor_exe_and_rejects_arbitrary_or_old_shims() {
        let tmp = TempDir::new("win-npm-codex");
        let npm = tmp.path().join("npm");
        let codex_pkg = npm.join("node_modules").join("@openai").join("codex");
        let nested_pkg = codex_pkg
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64");
        let hoisted_pkg = npm
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64");
        let hoisted_exe = hoisted_pkg
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin")
            .join("codex.exe");

        // Stale nested package without codex.exe falls through to verified hoisted package.
        write_file(&npm.join("codex.cmd"), "@echo off");
        write_file(
            &codex_pkg.join("package.json"),
            r#"{"name":"@openai/codex","version":"0.178.0"}"#,
        );
        write_file(&codex_pkg.join("bin").join("codex.js"), "// codex");
        write_file(
            &nested_pkg.join("package.json"),
            r#"{"name":"@openai/codex-win32-x64"}"#,
        );
        write_file(
            &hoisted_pkg.join("package.json"),
            r#"{"name":"@openai/codex-win32-x64"}"#,
        );
        make_exec(&hoisted_exe);

        let env = synthetic_env(tmp.path(), vec![npm.clone()], true);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });

        let (prog, args) = launch_with_env(&settings, "codex", Some("agent"), None, &env)
            .expect("official npm codex.cmd resolves to native exe");
        assert_eq!(prog, hoisted_exe);
        assert_eq!(args, vec!["app-server"]);
        assert!(turn_for("codex", prog, args, tmp.path(), Some("agent"), None).supports());

        // Explicit binaryPath pointing to official npm codex.cmd also resolves to vendor exe.
        let explicit_cmd = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "codex": {
                    "enabled": true,
                    "binaryPath": npm.join("codex.cmd").to_string_lossy()
                }
            }
        });
        let empty_path_env = synthetic_env(tmp.path(), vec![], true);
        let (prog_override, args_override) =
            launch_with_env(&explicit_cmd, "codex", None, None, &empty_path_env)
                .expect("explicit official codex.cmd resolves");
        assert_eq!(prog_override, hoisted_exe);
        assert_eq!(args_override, vec!["app-server"]);

        // npm installs the platform release under an alias with the original name.
        write_file(
            &codex_pkg.join("package.json"),
            r#"{"name":"@openai/codex","version":"0.180.0","optionalDependencies":{"@openai/codex-win32-x64":"npm:@openai/codex@0.180.0-win32-x64"}}"#,
        );
        let installed = nested_pkg.join("vendor/x86_64-pc-windows-msvc/bin/codex.exe");
        make_exec(&installed);
        for (cpu, version, expected) in [
            ("x64", "0.180.0-win32-x64", &installed),
            ("arm64", "0.180.0-win32-x64", &hoisted_exe),
            ("x64", "0.179.0-win32-x64", &hoisted_exe),
        ] {
            write_file(
                &nested_pkg.join("package.json"),
                &json!({"name":"@openai/codex","version":version,"os":["win32"],"cpu":[cpu]})
                    .to_string(),
            );
            let (resolved, args) = launch_with_env(&settings, "codex", None, None, &env).unwrap();
            assert_eq!(&resolved, expected);
            assert_eq!(args, ["app-server"]);
        }

        // Below-floor npm @openai/codex version fails version check without executing anything.
        write_file(
            &codex_pkg.join("package.json"),
            r#"{"name":"@openai/codex","version":"0.150.0"}"#,
        );
        assert_eq!(
            launch_with_env(&settings, "codex", None, None, &env),
            Err("unsupported_version")
        );

        // Tampered package name must not resolve; delegates as ambiguous shim.
        write_file(
            &codex_pkg.join("package.json"),
            r#"{"name":"@evil/codex","version":"0.178.0"}"#,
        );
        assert_eq!(
            launch_with_env(&settings, "codex", None, None, &env),
            Err("needs_host")
        );

        // Non-codex Windows .cmd shims without a verified package-local install (e.g. bare pi.cmd)
        // must delegate instead of launching cmd.exe.
        let pi_bin = tmp.path().join("pi-npm");
        write_file(&pi_bin.join("pi.cmd"), "@echo off");
        let pi_env = synthetic_env(tmp.path(), vec![pi_bin], true);
        let pi_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "pi": { "enabled": true } }
        });
        assert_eq!(
            launch_with_env(&pi_settings, "pi", None, None, &pi_env),
            Err("needs_host")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_pi_cmd_resolves_to_node_exe_with_verified_bin_and_enforces_policies() {
        let tmp = TempDir::new("win-npm-pi");
        let npm = tmp.path().join("npm");
        let nodejs = tmp.path().join("nodejs");
        let node_exe = nodejs.join("node.exe");
        make_exec(&node_exe);

        let pi_cmd = npm.join("pi.cmd");
        let pi_pkg = npm
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-coding-agent");
        let pi_js = pi_pkg.join("dist").join("cli.js");
        write_file(&pi_cmd, "@echo off\r\n");
        write_file(
            &pi_pkg.join("package.json"),
            r#"{"name":"@earendil-works/pi-coding-agent","version":"1.9.1","bin":{"pi":"./dist/cli.js"}}"#,
        );
        write_file(&pi_js, "// pi cli");

        let env = synthetic_env(tmp.path(), vec![npm.clone(), nodejs.clone()], true);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "pi": { "enabled": true } }
        });

        let (prog, args) = launch_with_env(&settings, "pi", None, Some("sess-42"), &env)
            .expect("trusted npm pi.cmd resolves to node.exe + cli.js");
        assert_eq!(prog, node_exe);
        assert_eq!(
            args,
            vec![
                pi_js.to_string_lossy().to_string(),
                "--mode".to_string(),
                "rpc".to_string(),
                "--no-themes".to_string(),
                "--session-id".to_string(),
                "sess-42".to_string(),
            ]
        );
        assert!(turn_for("pi", prog, args, tmp.path(), None, Some("sess-42")).supports());

        // Explicit binaryPath pointing to trusted npm pi.cmd resolves using PATH node.exe.
        let explicit_cmd = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "pi": {
                    "enabled": true,
                    "binaryPath": pi_cmd.to_string_lossy()
                }
            }
        });
        let node_only_env = synthetic_env(tmp.path(), vec![nodejs.clone()], true);
        let (override_prog, override_args) = launch_with_env(
            &explicit_cmd,
            "pi",
            Some("full-access"),
            None,
            &node_only_env,
        )
        .expect("explicit npm pi.cmd resolves");
        assert_eq!(override_prog, node_exe);
        assert_eq!(
            override_args,
            vec![
                pi_js.to_string_lossy().to_string(),
                "--mode".to_string(),
                "rpc".to_string(),
                "--no-themes".to_string(),
            ]
        );
        assert!(
            turn_for(
                "pi",
                override_prog,
                override_args,
                tmp.path(),
                Some("full-access"),
                None
            )
            .supports()
        );

        // Explicit binaryPath pointing to verified package-local dist/cli.js also resolves.
        let explicit_js = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "pi": {
                    "enabled": true,
                    "binaryPath": pi_js.to_string_lossy()
                }
            }
        });
        let (js_prog, js_args) = launch_with_env(&explicit_js, "pi", None, None, &node_only_env)
            .expect("explicit verified cli.js resolves");
        assert_eq!(js_prog, node_exe);
        assert_eq!(js_args[0], pi_js.to_string_lossy());

        // Permission modes remain enforced even when pi.cmd resolves cleanly.
        let perm_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "pi": { "enabled": true, "permissionModes": true } }
        });
        assert_eq!(
            launch_with_env(&perm_settings, "pi", None, None, &env),
            Err("needs_host")
        );
        assert_eq!(
            launch_with_env(&perm_settings, "pi", Some("plan"), None, &env),
            Err("needs_host")
        );
        assert!(launch_with_env(&perm_settings, "pi", Some("full-access"), None, &env).is_ok());

        // Below-floor npm Pi package version fails with unsupported_version without launching.
        write_file(
            &pi_pkg.join("package.json"),
            r#"{"name":"@earendil-works/pi-coding-agent","version":"0.80.9","bin":{"pi":"./dist/cli.js"}}"#,
        );
        assert_eq!(
            launch_with_env(&settings, "pi", None, None, &env),
            Err("unsupported_version")
        );

        // Tampered package name delegates as untrusted shim.
        write_file(
            &pi_pkg.join("package.json"),
            r#"{"name":"@evil/pi-coding-agent","version":"1.9.1","bin":{"pi":"./dist/cli.js"}}"#,
        );
        assert_eq!(
            launch_with_env(&settings, "pi", None, None, &env),
            Err("needs_host")
        );

        // Arbitrary JS binaryPath outside verified package fails closed.
        let evil_js = tmp.path().join("evil.js");
        write_file(&evil_js, "// evil");
        let bad_js_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "pi": {
                    "enabled": true,
                    "binaryPath": evil_js.to_string_lossy()
                }
            }
        });
        assert_eq!(
            launch_with_env(&bad_js_settings, "pi", None, None, &node_only_env),
            Err("needs_host")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_acp_shims_resolve_with_same_verified_pattern_and_keep_cline_sdk_gate() {
        let tmp = TempDir::new("win-npm-acp");
        let npm = tmp.path().join("npm");
        let nodejs = tmp.path().join("nodejs");
        let node_exe = nodejs.join("node.exe");
        make_exec(&node_exe);

        // Gemini (@google/gemini-cli)
        let gemini_pkg = npm.join("node_modules").join("@google").join("gemini-cli");
        let gemini_js = gemini_pkg.join("dist").join("index.js");
        write_file(&npm.join("gemini.cmd"), "@echo off\r\n");
        write_file(
            &gemini_pkg.join("package.json"),
            r#"{"name":"@google/gemini-cli","version":"0.70.0","bin":{"gemini":"dist/index.js"}}"#,
        );
        write_file(&gemini_js, "// gemini");

        // MiniMax (mcode.cmd -> @minimax-ai/code)
        let minimax_pkg = npm.join("node_modules").join("@minimax-ai").join("code");
        let minimax_js = minimax_pkg.join("bin").join("mcode.mjs");
        write_file(&npm.join("mcode.cmd"), "@echo off\r\n");
        write_file(
            &minimax_pkg.join("package.json"),
            r#"{"name":"@minimax-ai/code","version":"1.0.0","bin":{"mcode":"./bin/mcode.mjs"}}"#,
        );
        write_file(&minimax_js, "// mcode");

        // Cline (unscoped string bin)
        let cline_pkg = npm.join("node_modules").join("cline");
        let cline_js = cline_pkg.join("bin").join("cline.js");
        write_file(&npm.join("cline.cmd"), "@echo off\r\n");
        write_file(
            &cline_pkg.join("package.json"),
            r#"{"name":"cline","version":"3.0.74","bin":"./bin/cline.js"}"#,
        );
        write_file(&cline_js, "// cline");

        // Non-npm harness shim (junie.cmd) must continue delegating.
        write_file(&npm.join("junie.cmd"), "@echo off\r\n");

        let env = synthetic_env(tmp.path(), vec![npm, nodejs], true);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "gemini": { "enabled": true },
                "minimax": { "enabled": true },
                "cline": { "enabled": true },
                "junie": { "enabled": true }
            }
        });

        let (g_prog, g_args) =
            launch_with_env(&settings, "gemini", None, None, &env).expect("gemini.cmd resolves");
        assert_eq!(g_prog, node_exe);
        assert_eq!(
            g_args,
            vec![gemini_js.to_string_lossy().to_string(), "--acp".to_string()]
        );
        assert!(turn_for("gemini", g_prog, g_args, tmp.path(), None, None).supports());

        let (m_prog, m_args) =
            launch_with_env(&settings, "minimax", None, None, &env).expect("mcode.cmd resolves");
        assert_eq!(m_prog, node_exe);
        assert_eq!(
            m_args,
            vec![minimax_js.to_string_lossy().to_string(), "acp".to_string()]
        );
        assert!(turn_for("minimax", m_prog, m_args, tmp.path(), None, None).supports());

        let (c_prog, c_args) =
            launch_with_env(&settings, "cline", None, None, &env).expect("cline.cmd resolves");
        assert_eq!(c_prog, node_exe);
        assert_eq!(
            c_args,
            vec![cline_js.to_string_lossy().to_string(), "--acp".to_string()]
        );
        assert!(turn_for("cline", c_prog, c_args, tmp.path(), None, None).supports());

        assert_eq!(
            launch_with_env(&settings, "junie", None, None, &env),
            Err("needs_host")
        );

        // Once Kettu-managed cline SDK package exists, cline delegates to host even with cline.cmd.
        let managed_cline = tmp.path().join("harnesses/cline/3.0.74");
        write_file(
            &managed_cline.join("installed.json"),
            r#"{"package":"cline","version":"3.0.74","installedAt":1}"#,
        );
        write_file(
            &managed_cline.join("node_modules/cline/package.json"),
            r#"{"bin":"./bin/cline.js"}"#,
        );
        write_file(
            &managed_cline.join("node_modules/cline/bin/cline.js"),
            "// managed cline",
        );
        assert_eq!(
            launch_with_env(&settings, "cline", None, None, &env),
            Err("needs_host")
        );
    }
}
