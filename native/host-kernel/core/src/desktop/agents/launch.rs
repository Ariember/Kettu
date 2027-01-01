//! Process-free native agent launch and environment resolution for `runtime::Turn`.
//!
//! Resolves trusted absolute binaries, managed profile packages, safe Windows npm shims,
//! launch arguments, and isolated process environment deltas from settings and read-only
//! local installation discovery without spawning programs, performing network I/O,
//! installing packages, parsing arbitrary shell shims, widening permissions, or bypassing
//! account, provider, or proxy settings.

mod env;
mod shim;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use super::catalog::{
    AGY_ISOLATION_MIN_VERSION, AGY_MIN_VERSION, CODEX_MIN_VERSION, is_full_access_mode,
};
use super::detect::{
    DetectEnv, Detector, compare_versions, is_executable_file, is_strict_windows_absolute_path,
    is_windows_device_path, is_windows_native_program,
};

const AGY_FULL_ACCESS_MODE: &str = "dangerously-skip-permissions";
const AGY_FULL_ACCESS_FLAG: &str = "--dangerously-skip-permissions";
const PI_MIN_VERSION: &str = "0.81.0";
const OPENCODE_SERVER_MIN_VERSION: &str = "2.3.2";
const OPENCODE_SERVER_MAX_EXCLUSIVE_VERSION: &str = "3.0.0";
const MAX_ID_CHARS: usize = 256;
const MAX_PATH_CHARS: usize = 32_767;

#[derive(Clone, Copy, Debug)]
enum LaunchTarget {
    Claude,
    CodexAppServer,
    AntigravityAcp,
    PiRpc,
    OpenCodeServe,
    Acp {
        args: &'static [&'static str],
        requires_explicit_binary: bool,
    },
}

/// Computes the exact environment delta (`Some(value)` to set, `None` to remove) to apply
/// to the spawned `Command` for `agent` under `settings`, including custom `configDir`
/// isolation, added-agent isolation, per-harness flags, and proxy env handling.
pub(super) fn environment(
    settings: &Value,
    agent: &str,
) -> Result<BTreeMap<String, Option<String>>, &'static str> {
    env::environment(settings, agent)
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
    detect_env: &DetectEnv,
) -> Result<(PathBuf, Vec<String>), &'static str> {
    let ctx = env::resolve_launch_context(settings_val, agent, detect_env.is_windows, None)?;
    let harness_id = ctx.spec.id;
    let target = launch_target(harness_id).ok_or("unsupported_protocol")?;

    let args = build_launch_args(
        target,
        harness_id,
        ctx.is_added,
        ctx.config_dir.as_deref(),
        detect_env.is_windows,
        mode,
        resume,
        ctx.settings.pi_permission_modes,
    )?;

    let mut detector = Detector::new(detect_env);
    let entry = ctx.settings.agents.get(harness_id);
    let uninstalled = entry.is_some_and(|e| e.uninstalled);
    let binary_override = entry.and_then(|e| e.binary_path.as_deref());
    let det = detector.detect(ctx.spec, binary_override, uninstalled);

    if det.missing_custom_program {
        return if det.ambiguous_shim {
            Err("unsupported_shim")
        } else {
            Err("agent_unavailable")
        };
    }

    match target {
        LaunchTarget::Acp {
            requires_explicit_binary: true,
            ..
        } if !det.custom_program => {
            // Offline local launch never invokes uvx downloads or unpinned package execution.
            return Err("unsupported_launcher");
        }
        _ => {}
    }

    check_known_version_floor(harness_id, ctx.is_added, &det)?;
    resolve_program(harness_id, &det, detect_env, args)
}

/// Explicit probes and turns use the same package verification and CLI resolution.
pub(super) fn resolve_program(
    harness_id: &str,
    det: &super::detect::HarnessDetection,
    detect_env: &DetectEnv,
    args: Vec<String>,
) -> Result<(PathBuf, Vec<String>), &'static str> {
    if det.missing_custom_program {
        return Err(if det.ambiguous_shim {
            "unsupported_shim"
        } else {
            "agent_unavailable"
        });
    }
    if let Some(program_str) = det
        .resolved_program
        .as_deref()
        .or(det.release_program.as_deref())
    {
        validate_program_path_syntax(program_str, detect_env.is_windows)?;

        if detect_env.is_windows && !is_windows_native_program(program_str) {
            let resolved = shim::resolve_windows_npm_cli_shim(harness_id, program_str, detect_env)?;
            if harness_id == "pi"
                && let Some(ver) = resolved.version.as_deref()
                && compare_versions(ver, PI_MIN_VERSION).is_lt()
            {
                return Err("unsupported_version");
            }
            let node_str = resolved.node_exe.to_str().ok_or("invalid_request")?;
            let program = validate_trusted_binary(node_str, true)?;
            let script_str = resolved.script_path.to_str().ok_or("invalid_request")?;
            let mut final_args = Vec::with_capacity(1 + args.len());
            final_args.push(script_str.to_string());
            final_args.extend(args);
            return Ok((program, final_args));
        }

        let program = validate_trusted_binary(program_str, detect_env.is_windows)?;
        return Ok((program, args));
    }

    if det.ambiguous_shim {
        return Err("unsupported_shim");
    }

    if harness_id == "claude-code" {
        return Err("agent_unavailable");
    }
    if let Some(package_entry) = det.package_entry.as_deref() {
        let (program, script_arg) =
            shim::resolve_managed_package_entry(harness_id, package_entry, detect_env)?;
        let program_str = program.to_str().ok_or("invalid_request")?;
        let validated_program = validate_trusted_binary(program_str, detect_env.is_windows)?;
        let final_args = match script_arg {
            Some(script) => {
                let mut out = Vec::with_capacity(1 + args.len());
                out.push(script);
                out.extend(args);
                out
            }
            None => args,
        };
        return Ok((validated_program, final_args));
    }

    Err("agent_unavailable")
}

fn check_known_version_floor(
    harness_id: &str,
    is_added: bool,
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
            let min_ver = if is_added {
                AGY_ISOLATION_MIN_VERSION
            } else {
                AGY_MIN_VERSION
            };
            if let Some(ver) = det.managed_version.as_deref()
                && compare_versions(ver, min_ver).is_lt()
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
                // Never silently switch OpenCode from opencode serve to ACP.
                return Err("unsupported_version");
            }
        }
        _ => {}
    }
    Ok(())
}

fn launch_target(harness_id: &str) -> Option<LaunchTarget> {
    match harness_id {
        "claude-code" => Some(LaunchTarget::Claude),
        "codex" => Some(LaunchTarget::CodexAppServer),
        "antigravity" => Some(LaunchTarget::AntigravityAcp),
        "pi" => Some(LaunchTarget::PiRpc),
        "opencode" => Some(LaunchTarget::OpenCodeServe),
        // The SDK adapter is unavailable in a Rust-only process. The same installed
        // CLI exposes its ACP transport without changing the selected account.
        "cline" => Some(LaunchTarget::Acp {
            args: &["--acp"],
            requires_explicit_binary: false,
        }),
        "fast-agent" => Some(LaunchTarget::Acp {
            args: &["-x"],
            requires_explicit_binary: true,
        }),
        "minion" => Some(LaunchTarget::Acp {
            args: &["acp"],
            requires_explicit_binary: true,
        }),
        // Known ACP harnesses aligned with src/agent-host/agents/*.ts and runtime/acp/preflight.rs.
        "amp" | "corust-agent" | "deepagents" | "glm" | "mistral-vibe" | "sigit" => {
            Some(LaunchTarget::Acp {
                args: &[],
                requires_explicit_binary: false,
            })
        }
        "auggie" | "autohand" | "codebuddy" | "copilot" | "dirac" | "gemini" | "qoder"
        | "qoder-cn" | "qwen" => Some(LaunchTarget::Acp {
            args: &["--acp"],
            requires_explicit_binary: false,
        }),
        "bob" | "crow-cli" | "cursor" | "deveco" | "devin" | "dimcode" | "gitlab-duo" | "goose"
        | "hermes" | "kilo" | "kimi" | "kiro" | "minimax" | "muse" | "nova" | "omp"
        | "poolside" | "stakpak" | "vtcode" => Some(LaunchTarget::Acp {
            args: &["acp"],
            requires_explicit_binary: false,
        }),
        "codewhale" => Some(LaunchTarget::Acp {
            args: &["serve", "--acp"],
            requires_explicit_binary: false,
        }),
        "cortex-code" | "doubao" | "trae" => Some(LaunchTarget::Acp {
            args: &["acp", "serve"],
            requires_explicit_binary: false,
        }),
        "droid" => Some(LaunchTarget::Acp {
            args: &["exec", "--output-format", "acp-daemon"],
            requires_explicit_binary: false,
        }),
        "grok" => Some(LaunchTarget::Acp {
            args: &["agent", "stdio"],
            requires_explicit_binary: false,
        }),
        "junie" => Some(LaunchTarget::Acp {
            args: &["--acp=true"],
            requires_explicit_binary: false,
        }),
        "kimchi" => Some(LaunchTarget::Acp {
            args: &["--mode", "acp"],
            requires_explicit_binary: false,
        }),
        // DeepSeek and ZCode have no supported native SDK yet.
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_launch_args(
    target: LaunchTarget,
    harness_id: &str,
    is_added: bool,
    config_dir: Option<&str>,
    is_windows: bool,
    mode: Option<&str>,
    resume: Option<&str>,
    pi_permission_modes: bool,
) -> Result<Vec<String>, &'static str> {
    match target {
        LaunchTarget::Claude => {
            crate::desktop::runtime::claude::validate_selection(mode, resume)?;
            Ok(Vec::new())
        }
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
                    return Err("unsupported_mode");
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
            if is_added && let Some(dir) = config_dir {
                args.push("--gemini-dir".to_string());
                args.push(env::join_platform_path(dir, &[".gemini"], is_windows));
            }
            if let Some(raw_mode) = mode {
                validate_id_str(raw_mode)?;
                if raw_mode == AGY_FULL_ACCESS_MODE {
                    args.push(AGY_FULL_ACCESS_FLAG.to_string());
                } else if is_full_access_mode(raw_mode.trim(), harness_id) {
                    // Never widen permissions or emit the bypass flag for non-exact full modes.
                    return Err("unsupported_mode");
                }
            }
            Ok(args)
        }
        LaunchTarget::PiRpc => {
            match mode {
                None if !pi_permission_modes => {}
                Some("full-access") => {}
                None => return Err("unsupported_mode"),
                Some(raw_mode) => {
                    validate_id_str(raw_mode)?;
                    return Err("unsupported_mode");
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
                validate_token_str(raw_mode, false)?;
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
        return Err("unsupported_shim");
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
            environment: BTreeMap::new(),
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
    fn resolves_added_agents_custom_config_dirs_and_proxy_settings() {
        let tmp = TempDir::new("added-and-proxy");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        for cmd in ["codex", "agy", "codebuddy", "kiro-cli", "traecli"] {
            make_exec(&bin.join(format!("{cmd}{ext}")));
        }

        let codex_dir = tmp.path().join("cfg-codex");
        let agy_dir = tmp.path().join("cfg-agy");
        let cb_dir = tmp.path().join("cfg-cb");
        let kiro_dir = tmp.path().join("cfg-kiro");
        let trae_dir = tmp.path().join("cfg-trae");
        for dir in [&codex_dir, &agy_dir, &cb_dir, &kiro_dir, &trae_dir] {
            std::fs::create_dir_all(dir).expect("create config dir");
        }

        let env = synthetic_env(tmp.path(), vec![bin.clone()], is_win);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "proxy": { "mode": "custom", "url": "http://proxy.test:8080", "noProxy": "corp.local" },
            "agentProxies": {
                "codex~work": { "mode": "direct" }
            },
            "agents": {
                "codex": { "enabled": true, "configDir": codex_dir.to_string_lossy() },
                "antigravity": { "enabled": true },
                "codebuddy": { "enabled": true },
                "kiro": { "enabled": true },
                "trae": { "enabled": true }
            },
            "addedAgents": [
                { "id": "codex~work", "name": "Work Codex", "configDir": codex_dir.to_string_lossy() },
                { "id": "antigravity~work", "name": "Work Agy", "configDir": agy_dir.to_string_lossy() },
                { "id": "antigravity~shared", "name": "Shared Agy", "configDir": agy_dir.to_string_lossy(), "sharedConfig": true },
                { "id": "codebuddy~work", "name": "Work CB", "configDir": cb_dir.to_string_lossy() },
                { "id": "kiro~work", "name": "Work Kiro", "configDir": kiro_dir.to_string_lossy() },
                { "id": "trae~work", "name": "Work Trae", "configDir": trae_dir.to_string_lossy() }
            ]
        });

        // Default codex with custom configDir and global custom proxy resolves.
        let (codex_prog, codex_args) =
            launch_with_env(&settings, "codex", Some("agent"), None, &env)
                .expect("default codex with configDir & custom proxy resolves");
        assert_eq!(codex_prog, bin.join(format!("codex{ext}")));
        assert_eq!(codex_args, vec!["app-server"]);

        // Added codex~work uses harness id for CLI args and supports direct proxy override.
        let (work_prog, work_args) =
            launch_with_env(&settings, "codex~work", Some("workspace-write"), None, &env)
                .expect("codex~work resolves");
        assert_eq!(work_prog, bin.join(format!("codex{ext}")));
        assert_eq!(work_args, vec!["app-server"]);
        assert!(
            turn_for(
                "codex~work",
                work_prog,
                work_args,
                tmp.path(),
                Some("workspace-write"),
                None
            )
            .supports()
        );
        let work_env = environment(&settings, "codex~work").expect("codex~work env ok");
        assert_eq!(
            work_env.get("CODEX_HOME"),
            Some(&Some(codex_dir.to_string_lossy().to_string()))
        );
        assert_eq!(work_env.get("HTTP_PROXY"), Some(&None));

        // Added antigravity~work appends --gemini-dir <configDir>/.gemini and honors full mode.
        let (agy_prog, agy_args) = launch_with_env(
            &settings,
            "antigravity~work",
            Some("dangerously-skip-permissions"),
            None,
            &env,
        )
        .expect("antigravity~work resolves");
        let expected_gemini_dir =
            env::join_platform_path(&agy_dir.to_string_lossy(), &[".gemini"], is_win);
        assert_eq!(agy_prog, bin.join(format!("agy{ext}")));
        assert_eq!(
            agy_args,
            vec![
                "acp".to_string(),
                "--gemini-dir".to_string(),
                expected_gemini_dir,
                "--dangerously-skip-permissions".to_string(),
            ]
        );
        assert!(
            turn_for(
                "antigravity~work",
                agy_prog,
                agy_args,
                tmp.path(),
                Some("dangerously-skip-permissions"),
                None
            )
            .supports()
        );

        // Shared-config isolated Antigravity fails closed without bypassing isolation.
        assert_eq!(
            launch_with_env(&settings, "antigravity~shared", None, None, &env),
            Err("unsupported_shared_config")
        );

        // Added codebuddy~work, kiro~work, trae~work use harness id for CLI args.
        for &(added_id, expected_args) in &[
            ("codebuddy~work", &["--acp"][..]),
            ("kiro~work", &["acp"][..]),
            ("trae~work", &["acp", "serve"][..]),
        ] {
            let (prog, args) = launch_with_env(&settings, added_id, None, None, &env)
                .unwrap_or_else(|e| panic!("{added_id} should resolve, got {e}"));
            let expected_vec: Vec<String> =
                expected_args.iter().map(|s| (*s).to_string()).collect();
            assert_eq!(args, expected_vec);
            assert!(turn_for(added_id, prog, args, tmp.path(), None, None).supports());
        }
    }

    #[test]
    fn resolves_profile_installed_managed_packages_and_enforces_node_requirement() {
        let tmp = TempDir::new("managed-packages");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let node_name = if is_win { "node.exe" } else { "node" };
        let node_bin = bin.join(node_name);
        make_exec(&node_bin);

        // Install managed deepagents package (LaunchKind::Package { command: None }).
        let deep_pkg = tmp
            .path()
            .join("harnesses")
            .join("deepagents")
            .join("0.5.0");
        let deep_js = deep_pkg
            .join("node_modules")
            .join("deepagents-acp")
            .join("dist")
            .join("index.js");
        write_file(
            &deep_pkg.join("installed.json"),
            r#"{"package":"deepagents-acp","version":"0.5.0","installedAt":1}"#,
        );
        write_file(
            &deep_pkg.join("node_modules/deepagents-acp/package.json"),
            r#"{"name":"deepagents-acp","version":"0.5.0","bin":"./dist/index.js"}"#,
        );
        write_file(&deep_js, "// deepagents");

        // Install managed scoped sigit package under profile harnesses.
        let sigit_pkg = tmp.path().join("harnesses").join("sigit").join("1.2.0");
        let sigit_js = sigit_pkg
            .join("node_modules")
            .join("@smbcloud")
            .join("sigit")
            .join("bin")
            .join("sigit.mjs");
        write_file(
            &sigit_pkg.join("installed.json"),
            r#"{"package":"@smbcloud/sigit","version":"1.2.0","installedAt":2}"#,
        );
        write_file(
            &sigit_pkg.join("node_modules/@smbcloud/sigit/package.json"),
            r#"{"name":"@smbcloud/sigit","version":"1.2.0","bin":{"sigit":"./bin/sigit.mjs"}}"#,
        );
        write_file(&sigit_js, "// sigit");

        // Install managed gemini package without gemini on PATH.
        let gemini_pkg = tmp.path().join("harnesses").join("gemini").join("0.70.0");
        let gemini_js = gemini_pkg
            .join("node_modules")
            .join("@google")
            .join("gemini-cli")
            .join("dist")
            .join("index.js");
        write_file(
            &gemini_pkg.join("installed.json"),
            r#"{"package":"@google/gemini-cli","version":"0.70.0","installedAt":3}"#,
        );
        write_file(
            &gemini_pkg.join("node_modules/@google/gemini-cli/package.json"),
            r#"{"name":"@google/gemini-cli","version":"0.70.0","bin":{"gemini":"./dist/index.js"}}"#,
        );
        write_file(&gemini_js, "// gemini");

        let env = synthetic_env(tmp.path(), vec![bin], is_win);
        let settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "deepagents": { "enabled": true },
                "sigit": { "enabled": true },
                "gemini": { "enabled": true }
            }
        });

        let (d_prog, d_args) = launch_with_env(&settings, "deepagents", None, None, &env)
            .expect("managed deepagents resolves");
        assert_eq!(d_prog, node_bin);
        assert_eq!(d_args, vec![deep_js.to_string_lossy().to_string()]);
        assert!(turn_for("deepagents", d_prog, d_args, tmp.path(), None, None).supports());

        let (s_prog, s_args) =
            launch_with_env(&settings, "sigit", None, None, &env).expect("managed sigit resolves");
        assert_eq!(s_prog, node_bin);
        assert_eq!(s_args, vec![sigit_js.to_string_lossy().to_string()]);
        assert!(turn_for("sigit", s_prog, s_args, tmp.path(), None, None).supports());

        let (g_prog, g_args) = launch_with_env(&settings, "gemini", None, None, &env)
            .expect("managed gemini resolves");
        assert_eq!(g_prog, node_bin);
        assert_eq!(
            g_args,
            vec![gemini_js.to_string_lossy().to_string(), "--acp".to_string()]
        );
        assert!(turn_for("gemini", g_prog, g_args, tmp.path(), None, None).supports());

        // Missing node executable fails closed with node_unavailable.
        let no_node_env = synthetic_env(tmp.path(), vec![], is_win);
        assert_eq!(
            launch_with_env(&settings, "deepagents", None, None, &no_node_env),
            Err("node_unavailable")
        );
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

        // Non-exact full-access aliases for Antigravity must fail closed, never emit bypass flag.
        for alias in [
            "full-access",
            "yolo",
            "bypassPermissions",
            "agent-full-access",
            " dangerously-skip-permissions ",
        ] {
            assert_eq!(
                launch_with_env(&settings, "antigravity", Some(alias), None, &env),
                Err("unsupported_mode"),
                "antigravity alias {alias:?} must be rejected"
            );
        }

        // Codex only accepts exact supported modes.
        assert!(launch_with_env(&settings, "codex", Some("agent-full-access"), None, &env).is_ok());
        assert_eq!(
            launch_with_env(&settings, "codex", Some("full-access"), None, &env),
            Err("unsupported_mode")
        );
        assert_eq!(
            launch_with_env(&settings, "codex", Some(" agent-full-access "), None, &env),
            Err("unsupported_mode")
        );

        // Pi with permissionModes=true rejects mode=None and restricted modes, allowing only exact full-access.
        assert_eq!(
            launch_with_env(&settings, "pi", None, None, &env),
            Err("unsupported_mode")
        );
        assert_eq!(
            launch_with_env(&settings, "pi", Some("plan"), None, &env),
            Err("unsupported_mode")
        );
        assert!(launch_with_env(&settings, "pi", Some("full-access"), None, &env).is_ok());
        assert_eq!(
            launch_with_env(&settings, "pi", Some("--flag-inject"), None, &env),
            Err("unsupported_mode")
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
    fn enforces_disabled_uninstalled_provider_protocol_and_config_gates() {
        let tmp = TempDir::new("policies");
        let bin = tmp.path().join("bin");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };
        for cmd in ["codex", "claude", "dsh", "zcode", "cline"] {
            make_exec(&bin.join(format!("{cmd}{ext}")));
        }

        // The managed package alone must not disable the local ACP transport.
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

        let env = synthetic_env(tmp.path(), vec![bin.clone()], is_win);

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

        // External agent returns unsupported_agent.
        assert_eq!(
            launch_with_env(&disabled, "external", None, None, &env),
            Err("unsupported_agent")
        );

        // Invalid proxy config fails closed with invalid_proxy_config.
        let bad_proxy = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "proxy": { "mode": "custom", "url": "socks5://user:pass@127.0.0.1:1080", "noProxy": "" },
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            launch_with_env(&bad_proxy, "codex", None, None, &env),
            Err("invalid_proxy_config")
        );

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
            Err("unsupported_provider")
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

        // Non-native SDK/custom protocols return unsupported_protocol.
        // uvx harnesses without explicit binaryPath return unsupported_launcher.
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
        let (_, cline_args) = launch_with_env(&multi, "cline", None, None, &env).unwrap();
        assert_eq!(cline_args, ["--acp"]);
        let (cli, args) = launch_with_env(&multi, "claude-code", Some("plan"), None, &env).unwrap();
        assert_eq!(cli, bin.join(format!("claude{ext}")));
        assert!(args.is_empty());
        for id in ["deepseek", "zcode"] {
            assert_eq!(
                launch_with_env(&multi, id, None, None, &env),
                Err("unsupported_protocol"),
                "{id} must return unsupported_protocol"
            );
        }
        assert_eq!(
            launch_with_env(&multi, "fast-agent", None, None, &env),
            Err("unsupported_launcher")
        );

        // Unread fallback settings, unsupported settings version, and custom agent fields fail closed.
        let unread = json!({
            "version": 1,
            "unread": true,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            launch_with_env(&unread, "codex", None, None, &env),
            Err("invalid_settings")
        );

        let future_ver = json!({
            "version": 2,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true } }
        });
        assert_eq!(
            launch_with_env(&future_ver, "codex", None, None, &env),
            Err("unsupported_settings_version")
        );

        let custom_env = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "codex": { "enabled": true, "baseUrl": "https://relay.example.test" } }
        });
        assert_eq!(
            launch_with_env(&custom_env, "codex", None, None, &env),
            Err("unsupported_agent_config")
        );
    }

    #[test]
    fn enforces_known_managed_version_floors_without_executing_binaries() {
        let tmp = TempDir::new("version-floors");
        let is_win = cfg!(windows);
        let ext = if is_win { ".exe" } else { "" };

        // Managed OpenCode archive below 2.3.2 fails with unsupported_version (no silent ACP switch).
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
            Err("unsupported_version")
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

        // Added Antigravity enforces AGY_ISOLATION_MIN_VERSION (1.5.16) when version is known.
        let agy_old = tmp
            .path()
            .join("harnesses")
            .join("antigravity")
            .join("1.5.10");
        write_file(
            &agy_old.join("installed.json"),
            &format!(
                r#"{{"version":"1.5.10","url":"https://example.test/agy","sha256":"abc","cmd":"./agy{ext}","installedAt":1}}"#
            ),
        );
        make_exec(&agy_old.join(format!("agy{ext}")));
        let agy_dir = tmp.path().join("agy-work");
        std::fs::create_dir_all(&agy_dir).expect("create agy dir");
        let agy_settings = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": { "antigravity": { "enabled": true } },
            "addedAgents": [
                { "id": "antigravity~work", "name": "Work Agy", "configDir": agy_dir.to_string_lossy() }
            ]
        });
        assert!(launch_with_env(&agy_settings, "antigravity", None, None, &env).is_ok());
        assert_eq!(
            launch_with_env(&agy_settings, "antigravity~work", None, None, &env),
            Err("unsupported_version")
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

        // Tampered package name must not resolve; fails with unsupported_shim.
        write_file(
            &codex_pkg.join("package.json"),
            r#"{"name":"@evil/codex","version":"0.178.0"}"#,
        );
        assert_eq!(
            launch_with_env(&settings, "codex", None, None, &env),
            Err("unsupported_shim")
        );

        // Non-codex Windows .cmd shims without a verified package-local install (e.g. bare pi.cmd)
        // must fail with unsupported_shim instead of launching cmd.exe.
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
            Err("unsupported_shim")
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

        // Missing node.exe for a verified pi.cmd returns node_unavailable.
        let no_node_env = synthetic_env(tmp.path(), vec![npm.clone()], true);
        assert_eq!(
            launch_with_env(&settings, "pi", None, None, &no_node_env),
            Err("node_unavailable")
        );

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
            Err("unsupported_mode")
        );
        assert_eq!(
            launch_with_env(&perm_settings, "pi", Some("plan"), None, &env),
            Err("unsupported_mode")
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

        // Tampered package name fails with unsupported_shim.
        write_file(
            &pi_pkg.join("package.json"),
            r#"{"name":"@evil/pi-coding-agent","version":"1.9.1","bin":{"pi":"./dist/cli.js"}}"#,
        );
        assert_eq!(
            launch_with_env(&settings, "pi", None, None, &env),
            Err("unsupported_shim")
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
            Err("unsupported_shim")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_npm_acp_shims_resolve_with_same_verified_pattern_and_cline_transport() {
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

        // Non-npm harness shim (junie.cmd) must fail closed with unsupported_shim.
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
        assert!(
            turn_for(
                "cline",
                c_prog.clone(),
                c_args.clone(),
                tmp.path(),
                None,
                None
            )
            .supports()
        );

        assert_eq!(
            launch_with_env(&settings, "junie", None, None, &env),
            Err("unsupported_shim")
        );

        // Installing the SDK package does not change an existing CLI selection.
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
            Ok((c_prog, c_args))
        );
    }
}
