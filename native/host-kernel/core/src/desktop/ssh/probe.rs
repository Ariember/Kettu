//! Real non-interactive host probes for Managed SSH Servers using the shared
//! `crate::transport::ssh` subprocess primitives.
//!
//! Mirrors `src/agent-host/ssh/system-transport.ts` (`SystemSshTransport.probe`),
//! `src/agent-host/ssh/transport.ts`, `src/remote-host/ssh.ts`, and
//! `src/host-services/ssh-vault.ts` (`SshVault.applyProbeResults`).
//!
//! Security invariants:
//! - Uses `crate::transport::ssh::build_std_ssh_command` (no shell, null stdin, piped stdout/stderr,
//!   `CREATE_NO_WINDOW` on Windows) with bounded `BoundedOutput` and hard wall-clock timeout.
//! - Runs strictly non-interactive (`BatchMode=yes`, `ClearAllForwardings=yes`, `RemoteCommand=none`,
//!   `StrictHostKeyChecking=yes`, `UpdateHostKeys=no`).
//! - Never writes to `~/.ssh/known_hosts`; captures unknown/changed host keys only into an
//!   ephemeral `0600` file via `PreferredAuthentications=none` and removes it on drop.
//! - Sanitizes all raw SSH diagnostics before persisting or projecting over the wire.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::transport::ssh::{BoundedOutput, build_std_ssh_command, format_spawn_error};

use super::config::{
    ResolveFailure, ResolvedSshConfig, SshConfigEnv, custom_ssh_config_args, is_git_only_ssh_host,
    resolve_ssh_config_alias,
};
use super::known_hosts::{
    KnownHostsDecision, TempFileGuard, build_effective_known_hosts_files, create_private_dir,
    default_user_known_hosts_files, evaluate_known_hosts_trust, fallback_known_hosts_host_pattern,
    format_known_hosts_host_pattern_with_alias, format_user_known_hosts_option,
    match_known_hosts_pattern, parse_known_hosts_text, shorten_home_path, ssh_known_hosts_file,
};
use super::vault::{
    VAULT_FILE, is_deleted, is_valid_ssh_host, is_valid_ssh_port, is_valid_ssh_username,
    json_i64_opt, read_vault_document, sanitize_diagnostic_text, sanitize_ssh_raw_error,
    server_sign_in_mode, write_file_atomic,
};
use super::wsl::ChildTreeGuard;

pub(super) mod credential;
pub(crate) mod managed;
#[cfg(test)]
mod tests;

const PROBE_TIMEOUT_MS: u64 = 15_000;
const PROBE_MAX_OUTPUT_BYTES: usize = 32 * 1024;
const CAPTURE_MAX_STDOUT_BYTES: usize = 4 * 1024;
const CAPTURE_MAX_STDERR_BYTES: usize = 16 * 1024;
const MAX_FAILURE_DETAIL: usize = 1_500;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
const CANCELLED: &str = "cancelled";
const CONFLICT: &str = "conflict";

const OS_MARK: &str = "__KETTU_OS__=";
const WINDOWS_SHELL_MARK: &str = "__KETTU_SHELL__=";
const WINDOWS_SHELL_PROBE_COMMAND: &str = "echo __KETTU_SHELL__=%OS%";
const REMOTE_OS_PROBE_COMMAND: &str = concat!(
    r#"sh -c 'os=$(uname -s 2>/dev/null || true); pretty=""; "#,
    r#"if [ "$os" = "Darwin" ]; then ver=$(sw_vers -productVersion 2>/dev/null || true); pretty="macOS${ver:+ $ver}"; "#,
    r#"elif [ -r /etc/os-release ]; then pretty=$(sed -n "s/^PRETTY_NAME=//p" /etc/os-release 2>/dev/null | head -n 1 | tr -d "\042\047"); fi; "#,
    r#"printf "__KETTU_OS__=%s|%s\n" "$os" "$pretty"'"#,
);

const SSH_BASE_OPTIONS: &[&str] = &[
    "-T",
    "-a",
    "-x",
    "-o",
    "BatchMode=yes",
    "-o",
    "ConnectTimeout=15",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "RemoteCommand=none",
    "-o",
    "LogLevel=INFO",
];

#[derive(Clone, Debug)]
pub(crate) struct BufferedCommandResult {
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
    pub(crate) code: Option<i32>,
    pub(crate) timed_out: bool,
    pub(crate) truncated: bool,
    pub(crate) spawn_error_code: Option<String>,
    pub(crate) spawn_error_message: Option<String>,
}

pub(crate) trait CommandRunner: Sync {
    fn run_buffered(
        &self,
        command: &str,
        args: &[String],
        timeout_ms: u64,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> BufferedCommandResult;

    fn run_buffered_cancellable(
        &self,
        command: &str,
        args: &[String],
        timeout_ms: u64,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
        cancel: Option<&AtomicBool>,
    ) -> BufferedCommandResult {
        if is_cancelled(cancel) {
            return cancelled_command_result();
        }
        self.run_buffered(
            command,
            args,
            timeout_ms,
            max_stdout_bytes,
            max_stderr_bytes,
        )
    }
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
}

fn cancelled_command_result() -> BufferedCommandResult {
    BufferedCommandResult {
        stdout: Vec::new(),
        stderr: String::new(),
        code: None,
        timed_out: false,
        truncated: false,
        spawn_error_code: None,
        spawn_error_message: None,
    }
}

struct CancelAwareRunner<'a> {
    inner: &'a dyn CommandRunner,
    cancel: Option<&'a AtomicBool>,
}

impl CommandRunner for CancelAwareRunner<'_> {
    fn run_buffered(
        &self,
        command: &str,
        args: &[String],
        timeout_ms: u64,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> BufferedCommandResult {
        self.inner.run_buffered_cancellable(
            command,
            args,
            timeout_ms,
            max_stdout_bytes,
            max_stderr_bytes,
            self.cancel,
        )
    }
}

/// Real SSH subprocess runner backed by `crate::transport::ssh::build_std_ssh_command`
/// and process-tree isolation (`ChildTreeGuard`) with cooperative cancellation.
pub(crate) struct StdSshRunner;

impl CommandRunner for StdSshRunner {
    fn run_buffered(
        &self,
        command: &str,
        args: &[String],
        timeout_ms: u64,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> BufferedCommandResult {
        self.run_buffered_cancellable(
            command,
            args,
            timeout_ms,
            max_stdout_bytes,
            max_stderr_bytes,
            None,
        )
    }

    fn run_buffered_cancellable(
        &self,
        command: &str,
        args: &[String],
        timeout_ms: u64,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
        cancel: Option<&AtomicBool>,
    ) -> BufferedCommandResult {
        if is_cancelled(cancel) {
            return cancelled_command_result();
        }
        let mut cmd = match build_std_ssh_command(command, args, None) {
            Ok(cmd) => cmd,
            Err(msg) => {
                return BufferedCommandResult {
                    stdout: Vec::new(),
                    stderr: String::new(),
                    code: None,
                    timed_out: false,
                    truncated: false,
                    spawn_error_code: Some("EINVAL".to_owned()),
                    spawn_error_message: Some(msg.to_owned()),
                };
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the child process group.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        let mut guard = match ChildTreeGuard::spawn(&mut cmd) {
            Ok(guard) => guard,
            Err(err) => {
                let code = match err.kind() {
                    io::ErrorKind::NotFound => "ENOENT",
                    io::ErrorKind::PermissionDenied => "EACCES",
                    io::ErrorKind::InvalidInput => "EINVAL",
                    _ => "EIO",
                };
                return BufferedCommandResult {
                    stdout: Vec::new(),
                    stderr: String::new(),
                    code: None,
                    timed_out: false,
                    truncated: false,
                    spawn_error_code: Some(code.to_owned()),
                    spawn_error_message: Some(format_spawn_error(&err)),
                };
            }
        };

        let stdout_pipe = guard.take_stdout();
        let stderr_pipe = guard.take_stderr();

        let stdout_handle = thread::spawn(move || read_bounded_pipe(stdout_pipe, max_stdout_bytes));
        let stderr_handle = thread::spawn(move || read_bounded_pipe(stderr_pipe, max_stderr_bytes));

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        let exit_code = loop {
            if is_cancelled(cancel) {
                guard.terminate_and_reap();
                break None;
            }
            match guard.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        guard.terminate_and_reap();
                        break None;
                    }
                    thread::sleep(POLL_INTERVAL);
                }
                Err(_) => {
                    guard.terminate_and_reap();
                    break None;
                }
            }
        };

        let (stdout, stdout_trunc) = stdout_handle.join().unwrap_or_else(|_| (Vec::new(), false));
        let (stderr_bytes, stderr_trunc) =
            stderr_handle.join().unwrap_or_else(|_| (Vec::new(), false));
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

        BufferedCommandResult {
            stdout,
            stderr,
            code: exit_code,
            timed_out,
            truncated: stdout_trunc || stderr_trunc,
            spawn_error_code: None,
            spawn_error_message: None,
        }
    }
}

fn read_bounded_pipe<R: Read>(pipe: Option<R>, limit: usize) -> (Vec<u8>, bool) {
    let Some(mut reader) = pipe else {
        return (Vec::new(), false);
    };
    let mut out = BoundedOutput::new(limit);
    let mut buf = [0u8; 8 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.append(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (out.bytes, out.truncated)
}

#[derive(Clone, Debug)]
pub(crate) struct SshTestResult {
    pub(crate) server_id: String,
    pub(crate) alias: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    #[allow(dead_code)]
    pub(crate) jump_alias: Option<String>,
    pub(crate) status: &'static str,
    pub(crate) algorithm: Option<String>,
    pub(crate) fingerprint: Option<String>,
    pub(crate) public_key_base64: Option<String>,
    pub(crate) host_pattern: Option<String>,
    pub(crate) trust_source: Option<&'static str>,
    pub(crate) trusted_file: Option<String>,
    pub(crate) expected_algorithm: Option<String>,
    pub(crate) expected_fingerprint: Option<String>,
    pub(crate) expected_file: Option<String>,
    pub(crate) remote_os: Option<&'static str>,
    pub(crate) remote_os_label: Option<String>,
    pub(crate) unreachable_cause: Option<&'static str>,
    pub(crate) auth_reason: Option<&'static str>,
    pub(crate) error_code: Option<&'static str>,
    pub(crate) resolved_host: Option<String>,
    pub(crate) resolved_port: Option<u16>,
    pub(crate) resolved_username: Option<String>,
    pub(crate) resolved_proxy_jump: Option<String>,
    pub(crate) latency_ms: Option<u64>,
    pub(crate) error: Option<String>,
}

impl SshTestResult {
    fn base(
        server: &Map<String, Value>,
        resolved: Option<&ResolvedSshConfig>,
    ) -> Result<Self, &'static str> {
        let server_id = server
            .get("id")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?
            .to_owned();
        let alias = server
            .get("alias")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?
            .to_owned();
        let stored_host = server
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let stored_port = json_i64_opt(server.get("port")).and_then(|p| u16::try_from(p).ok());
        let stored_user = server
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let stored_jump = server
            .get("proxyJump")
            .and_then(Value::as_str)
            .map(str::to_owned);

        // Preserve the probed server's endpoint identity for `current_server_result` stale checks
        // while keeping refreshed config targets in `resolved_*`.
        let (host, port, username, jump_alias) = if let Some(res) = resolved {
            (
                if stored_host.is_empty() {
                    res.hostname.clone()
                } else {
                    stored_host
                },
                stored_port.filter(|&p| p != 0).unwrap_or(res.port),
                if stored_user.is_empty() {
                    res.user.clone()
                } else {
                    stored_user
                },
                res.proxy_jump.clone().or(stored_jump),
            )
        } else {
            (
                stored_host,
                stored_port.filter(|&p| p != 0).unwrap_or(22),
                stored_user,
                stored_jump,
            )
        };

        Ok(Self {
            server_id,
            alias,
            host,
            port,
            username,
            jump_alias,
            status: "error",
            algorithm: None,
            fingerprint: None,
            public_key_base64: None,
            host_pattern: None,
            trust_source: None,
            trusted_file: None,
            expected_algorithm: None,
            expected_fingerprint: None,
            expected_file: None,
            remote_os: None,
            remote_os_label: None,
            unreachable_cause: None,
            auth_reason: None,
            error_code: None,
            resolved_host: resolved.map(|r| r.hostname.clone()),
            resolved_port: resolved.map(|r| r.port),
            resolved_username: resolved.map(|r| r.user.clone()),
            resolved_proxy_jump: resolved.map(|r| r.proxy_jump.clone().unwrap_or_default()),
            latency_ms: None,
            error: None,
        })
    }
}

struct AliasProbeInfo {
    host_pattern: String,
    fallback_host_pattern: Option<String>,
    user_files: Vec<PathBuf>,
    global_files: Vec<PathBuf>,
}

/// Probes one `ssh_config` server via the real system `ssh` transport without interactive auth.
///
/// Re-checks the persisted server identity with [`current_server_result`] after the long
/// subprocess operation finishes so concurrent edits or deletions fail closed with `"conflict"`.
pub(crate) fn probe_ssh_config_server(
    profile: &Path,
    server: &Map<String, Value>,
    env: &SshConfigEnv,
    runner: &dyn CommandRunner,
) -> Result<SshTestResult, &'static str> {
    probe_ssh_config_server_with_cancel(profile, server, env, runner, None)
}

/// Probes one `ssh_config` server with cooperative cancellation and post-probe stale-generation
/// verification against `<profile>/ssh-servers.json`.
pub(crate) fn probe_ssh_config_server_with_cancel(
    profile: &Path,
    server: &Map<String, Value>,
    env: &SshConfigEnv,
    runner: &dyn CommandRunner,
    cancel: Option<&AtomicBool>,
) -> Result<SshTestResult, &'static str> {
    if is_cancelled(cancel) {
        return Err(CANCELLED);
    }
    let result = run_ssh_config_probe(profile, server, env, runner, cancel)?;
    if is_cancelled(cancel) {
        return Err(CANCELLED);
    }
    verify_vault_server_current(profile, server, &result)?;
    Ok(result)
}

fn verify_vault_server_current(
    profile: &Path,
    initial_server: &Map<String, Value>,
    result: &SshTestResult,
) -> Result<(), &'static str> {
    let vault_path = profile.join(VAULT_FILE);
    match fs::symlink_metadata(&vault_path) {
        Ok(_) => {
            let live_doc = read_vault_document(profile)?;
            let Some(live_server) =
                live_doc
                    .servers
                    .iter()
                    .filter_map(Value::as_object)
                    .find(|obj| {
                        !is_deleted(obj)
                            && obj.get("id").and_then(Value::as_str)
                                == Some(result.server_id.as_str())
                    })
            else {
                return Err(CONFLICT);
            };
            if !current_server_result(live_server, result) {
                return Err(CONFLICT);
            }
            if initial_server.get("updatedAt") != live_server.get("updatedAt") {
                return Err(CONFLICT);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if current_server_result(initial_server, result) {
                Ok(())
            } else {
                Err(CONFLICT)
            }
        }
        Err(_) => Err(CONFLICT),
    }
}

fn run_ssh_config_probe(
    profile: &Path,
    server: &Map<String, Value>,
    env: &SshConfigEnv,
    runner: &dyn CommandRunner,
    cancel: Option<&AtomicBool>,
) -> Result<SshTestResult, &'static str> {
    let started = Instant::now();
    let alias = server
        .get("alias")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    let cancel_runner = CancelAwareRunner {
        inner: runner,
        cancel,
    };
    let resolved = match resolve_ssh_config_alias(alias, env, &cancel_runner) {
        Ok(res) => res,
        Err(_) if is_cancelled(cancel) => return Err(CANCELLED),
        Err(ResolveFailure::Missing) => {
            let mut out = SshTestResult::base(server, None)?;
            out.status = "error";
            out.error_code = Some("ssh_client_missing");
            out.error = Some("OpenSSH client (ssh) is not installed on this host.".to_owned());
            return Ok(out);
        }
        Err(ResolveFailure::Failed) => {
            let mut out = SshTestResult::base(server, None)?;
            out.status = "unreachable";
            out.unreachable_cause = Some("not in SSH config");
            out.error_code = Some("ssh_config_missing");
            out.error = Some(format!("Could not resolve \"{alias}\" from ~/.ssh/config."));
            return Ok(out);
        }
    };

    if is_cancelled(cancel) {
        return Err(CANCELLED);
    }
    let mut base = SshTestResult::base(server, Some(&resolved))?;

    if is_git_only_ssh_host(&resolved.hostname, &resolved.user) {
        base.status = "git_only";
        return Ok(base);
    }

    let user_files = if resolved.user_known_hosts_files.is_empty() {
        default_user_known_hosts_files(&env.home)
    } else {
        resolved.user_known_hosts_files.clone()
    };
    let global_files = resolved.global_known_hosts_files.clone();
    let host_pattern = format_known_hosts_host_pattern_with_alias(
        &resolved.hostname,
        resolved.port,
        resolved.host_key_alias.as_deref(),
    );
    let fallback_host_pattern = fallback_known_hosts_host_pattern(
        &resolved.hostname,
        resolved.port,
        resolved.host_key_alias.as_deref(),
    );

    let info = AliasProbeInfo {
        host_pattern,
        fallback_host_pattern,
        user_files,
        global_files,
    };

    let kettu_kh = ssh_known_hosts_file(profile);
    let runtime_dir = profile.join("ssh-rt");
    let mut temp_guard = TempFileGuard::new();
    let effective_kh = build_effective_known_hosts_files(
        &info.host_pattern,
        &info.user_files,
        &info.global_files,
        &kettu_kh,
        &runtime_dir,
        &mut temp_guard,
    )?;

    let build_probe_args = |command: &str| -> Vec<String> {
        let mut args = custom_ssh_config_args(env);
        args.extend(SSH_BASE_OPTIONS.iter().map(|s| (*s).to_owned()));
        args.push("-n".to_owned());
        args.push("-o".to_owned());
        args.push("ControlMaster=no".to_owned());
        args.push("-o".to_owned());
        args.push("ControlPath=none".to_owned());
        args.push("-o".to_owned());
        args.push("StrictHostKeyChecking=yes".to_owned());
        args.push("-o".to_owned());
        args.push("UpdateHostKeys=no".to_owned());
        args.push("-o".to_owned());
        args.push(format!(
            "UserKnownHostsFile={}",
            format_user_known_hosts_option(&effective_kh)
        ));
        args.push("--".to_owned());
        args.push(alias.to_owned());
        args.push(command.to_owned());
        args
    };

    if is_cancelled(cancel) {
        return Err(CANCELLED);
    }
    let mut run = runner.run_buffered_cancellable(
        "ssh",
        &build_probe_args(REMOTE_OS_PROBE_COMMAND),
        PROBE_TIMEOUT_MS,
        PROBE_MAX_OUTPUT_BYTES,
        PROBE_MAX_OUTPUT_BYTES,
        cancel,
    );
    if is_cancelled(cancel) {
        return Err(CANCELLED);
    }
    if should_run_windows_shell_probe(&run) {
        let fallback = runner.run_buffered_cancellable(
            "ssh",
            &build_probe_args(WINDOWS_SHELL_PROBE_COMMAND),
            PROBE_TIMEOUT_MS,
            PROBE_MAX_OUTPUT_BYTES,
            PROBE_MAX_OUTPUT_BYTES,
            cancel,
        );
        if is_cancelled(cancel) {
            return Err(CANCELLED);
        }
        if is_windows_shell_probe_success(&fallback) {
            run = fallback;
        }
    }
    let latency_ms = started.elapsed().as_millis() as u64;

    if run.spawn_error_code.as_deref() == Some("ENOENT") {
        base.status = "error";
        base.error_code = Some("ssh_client_missing");
        base.error = Some("OpenSSH client (ssh) is not installed on this host.".to_owned());
        return Ok(base);
    }
    if let Some(ref spawn_msg) = run.spawn_error_message {
        base.status = "error";
        base.error_code = Some(classify_ssh_probe_error(
            spawn_msg,
            run.spawn_error_code.as_deref(),
            None,
        ));
        base.error = Some(sanitize_ssh_raw_error(spawn_msg));
        return Ok(base);
    }
    if run.timed_out {
        base.status = "unreachable";
        base.unreachable_cause = Some("timed out");
        base.error_code = Some("timeout");
        base.error = Some("Connection timed out.".to_owned());
        return Ok(base);
    }

    let stdout_text = String::from_utf8_lossy(&run.stdout);
    let combined = format!("{stdout_text}\n{}", run.stderr);

    if run.code.is_some_and(|c| c != 255) {
        if is_git_only_ssh_banner(&combined) {
            base.status = "git_only";
            base.latency_ms = Some(latency_ms);
            return Ok(base);
        }
        let os_info = if is_windows_shell_probe_output(&stdout_text) {
            Some(("windows", Some("Windows".to_owned())))
        } else {
            parse_remote_os_output(&stdout_text, &run.stderr)
        };
        let decision = evaluate_known_hosts_trust(
            &info.host_pattern,
            Some(info.fallback_host_pattern.as_deref()),
            &info.user_files,
            &info.global_files,
            &kettu_kh,
            None,
        );
        match decision {
            KnownHostsDecision::Trusted {
                trust_source,
                trusted_file,
                algorithm,
                fingerprint,
                public_key_base64,
            } => {
                base.status = "verified";
                base.latency_ms = Some(latency_ms);
                if let Some((family, label)) = os_info {
                    base.remote_os = Some(family);
                    base.remote_os_label = label;
                }
                base.algorithm = Some(algorithm);
                base.fingerprint = Some(fingerprint);
                base.public_key_base64 = Some(public_key_base64);
                base.host_pattern = Some(info.host_pattern);
                base.trust_source = Some(trust_source);
                base.trusted_file = Some(shorten_home_path(&trusted_file, &env.home));
                return Ok(base);
            }
            _ => {
                let fetched = fetch_host_key_via_ssh(
                    alias,
                    &info,
                    &kettu_kh,
                    &runtime_dir,
                    env,
                    runner,
                    false,
                    cancel,
                );
                if is_cancelled(cancel) {
                    return Err(CANCELLED);
                }
                return Ok(finish_untrusted_host_key(
                    base,
                    fetched,
                    &info,
                    &kettu_kh,
                    &env.home,
                    latency_ms,
                    "Host key could not be verified in known_hosts. Trust the fingerprint to allow SSH tools.",
                ));
            }
        }
    }

    // Exit code 255 or abnormal signal termination: transport, host-key, or auth error.
    match ssh_problem(&run.stderr) {
        Some("host_unknown") => {
            let fetched = fetch_host_key_via_ssh(
                alias,
                &info,
                &kettu_kh,
                &runtime_dir,
                env,
                runner,
                false,
                cancel,
            );
            if is_cancelled(cancel) {
                return Err(CANCELLED);
            }
            let raw_err = sanitize_ssh_raw_error(&last_lines(&run.stderr, 4));
            Ok(finish_untrusted_host_key(
                base, fetched, &info, &kettu_kh, &env.home, latency_ms, &raw_err,
            ))
        }
        Some("host_changed") => {
            let fetched = fetch_host_key_via_ssh(
                alias,
                &info,
                &kettu_kh,
                &runtime_dir,
                env,
                runner,
                true,
                cancel,
            );
            if is_cancelled(cancel) {
                return Err(CANCELLED);
            }
            let received = fetched
                .as_ref()
                .map(|k| (k.algorithm.as_str(), k.fingerprint.as_str()));
            let existing = match evaluate_known_hosts_trust(
                &info.host_pattern,
                Some(info.fallback_host_pattern.as_deref()),
                &info.user_files,
                &info.global_files,
                &kettu_kh,
                received,
            ) {
                KnownHostsDecision::Unknown if received.is_some() => evaluate_known_hosts_trust(
                    &info.host_pattern,
                    Some(info.fallback_host_pattern.as_deref()),
                    &info.user_files,
                    &info.global_files,
                    &kettu_kh,
                    None,
                ),
                other => other,
            };
            base.status = "mismatch";
            base.latency_ms = Some(latency_ms);
            base.error_code = Some("host_key_changed");

            if let KnownHostsDecision::Revoked { expected_file } = existing {
                base.expected_file = Some(shorten_home_path(&expected_file, &env.home));
                let detail = last_lines(&run.stderr, 4);
                base.error = Some(sanitize_ssh_raw_error(if detail.is_empty() {
                    "Host key is revoked in known_hosts, connection stopped."
                } else {
                    &detail
                }));
                return Ok(base);
            }

            let received_fp = fetched
                .as_ref()
                .map(|k| k.fingerprint.clone())
                .or_else(|| extract_stderr_fingerprint(&run.stderr));
            if let Some(key) = fetched {
                base.algorithm = Some(key.algorithm);
                base.fingerprint = Some(key.fingerprint);
                base.public_key_base64 = Some(key.public_key_base64);
                base.host_pattern = Some(key.host_pattern);
            } else if let Some(fp) = received_fp {
                base.fingerprint = Some(fp);
            }
            match existing {
                KnownHostsDecision::Changed {
                    expected_algorithm,
                    expected_fingerprint,
                    expected_file,
                    expected_in_user_file,
                } => {
                    let _ = expected_in_user_file;
                    base.expected_algorithm = Some(expected_algorithm);
                    base.expected_fingerprint = Some(expected_fingerprint);
                    base.expected_file = Some(shorten_home_path(&expected_file, &env.home));
                }
                KnownHostsDecision::Trusted {
                    algorithm,
                    fingerprint,
                    trusted_file,
                    ..
                } => {
                    base.expected_algorithm = Some(algorithm);
                    base.expected_fingerprint = Some(fingerprint);
                    base.expected_file = Some(shorten_home_path(&trusted_file, &env.home));
                }
                _ => {
                    if let Some(hk) = server.get("hostKey").and_then(Value::as_object) {
                        base.expected_algorithm = hk
                            .get("algorithm")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        base.expected_fingerprint = hk
                            .get("fingerprint")
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        base.expected_file = hk
                            .get("trustedFile")
                            .and_then(Value::as_str)
                            .map(|f| shorten_home_path(f, &env.home));
                    }
                }
            }
            let detail = last_lines(&run.stderr, 4);
            base.error = Some(sanitize_ssh_raw_error(if detail.is_empty() {
                "Host key changed, connection stopped."
            } else {
                &detail
            }));
            Ok(base)
        }
        Some("auth") => {
            let decision = evaluate_known_hosts_trust(
                &info.host_pattern,
                Some(info.fallback_host_pattern.as_deref()),
                &info.user_files,
                &info.global_files,
                &kettu_kh,
                None,
            );
            base.status = "auth_failed";
            base.latency_ms = Some(latency_ms);
            base.auth_reason = Some(classify_auth_failure_reason(&run.stderr));
            base.error_code = Some(classify_ssh_probe_error(
                &run.stderr,
                None,
                Some("auth_failed"),
            ));
            let detail = last_lines(&run.stderr, 4);
            base.error = Some(sanitize_ssh_raw_error(if detail.is_empty() {
                "Permission denied."
            } else {
                &detail
            }));
            if let KnownHostsDecision::Trusted {
                trust_source,
                trusted_file,
                algorithm,
                fingerprint,
                ..
            } = decision
            {
                base.algorithm = Some(algorithm);
                base.fingerprint = Some(fingerprint);
                base.host_pattern = Some(info.host_pattern);
                base.trust_source = Some(trust_source);
                base.trusted_file = Some(shorten_home_path(&trusted_file, &env.home));
            }
            Ok(base)
        }
        _ => {
            let classified = classify_ssh_probe_error(&run.stderr, None, Some("unreachable"));
            if is_ssh_credential_error_code(classified) {
                base.status = "auth_failed";
                base.latency_ms = Some(latency_ms);
                base.auth_reason = Some(classify_auth_failure_reason(&run.stderr));
                base.error_code = Some(classified);
                let detail = last_lines(&run.stderr, 4);
                base.error = Some(sanitize_ssh_raw_error(if detail.is_empty() {
                    "Permission denied."
                } else {
                    &detail
                }));
            } else if run.code.is_none() && classified == "unknown" {
                base.status = "unreachable";
                base.latency_ms = Some(latency_ms);
                base.unreachable_cause = Some("connection closed");
                base.error_code = Some("connection_closed");
                let detail = last_lines(&run.stderr, 4);
                base.error = Some(sanitize_ssh_raw_error(if detail.is_empty() {
                    "SSH probe terminated unexpectedly."
                } else {
                    &detail
                }));
            } else {
                base.status = "unreachable";
                base.latency_ms = Some(latency_ms);
                base.unreachable_cause = Some(classify_unreachable_cause(&run.stderr));
                base.error_code = Some(classified);
                let detail = last_lines(&run.stderr, 4);
                base.error = Some(sanitize_ssh_raw_error(if detail.is_empty() {
                    "Could not reach server."
                } else {
                    &detail
                }));
            }
            Ok(base)
        }
    }
}

fn finish_untrusted_host_key(
    mut base: SshTestResult,
    fetched: Option<CapturedHostKey>,
    info: &AliasProbeInfo,
    kettu_kh: &Path,
    home: &Path,
    latency_ms: u64,
    fallback_error: &str,
) -> SshTestResult {
    if let Some(ref key) = fetched {
        let decision = evaluate_known_hosts_trust(
            &info.host_pattern,
            Some(info.fallback_host_pattern.as_deref()),
            &info.user_files,
            &info.global_files,
            kettu_kh,
            Some((key.algorithm.as_str(), key.fingerprint.as_str())),
        );
        if let KnownHostsDecision::Revoked { expected_file } = decision {
            base.status = "mismatch";
            base.latency_ms = Some(latency_ms);
            base.error_code = Some("host_key_changed");
            base.expected_file = Some(shorten_home_path(&expected_file, home));
            base.error = Some("Host key is revoked in known_hosts, connection stopped.".to_owned());
            return base;
        }
    }
    base.status = "new_fingerprint";
    base.latency_ms = Some(latency_ms);
    base.error_code = Some("host_key_untrusted");
    if let Some(key) = fetched {
        base.algorithm = Some(key.algorithm);
        base.fingerprint = Some(key.fingerprint);
        base.public_key_base64 = Some(key.public_key_base64);
        base.host_pattern = Some(key.host_pattern);
    } else if !fallback_error.is_empty() {
        base.error = Some(fallback_error.to_owned());
    }
    base
}

struct CapturedHostKey {
    host_pattern: String,
    algorithm: String,
    public_key_base64: String,
    fingerprint: String,
}

#[allow(clippy::too_many_arguments)]
fn fetch_host_key_via_ssh(
    alias: &str,
    info: &AliasProbeInfo,
    kettu_kh: &Path,
    runtime_dir: &Path,
    env: &SshConfigEnv,
    runner: &dyn CommandRunner,
    exclude_existing_for_target: bool,
    cancel: Option<&AtomicBool>,
) -> Option<CapturedHostKey> {
    if is_cancelled(cancel) {
        return None;
    }
    create_private_dir(runtime_dir).ok()?;
    let mut nonce = [0u8; 6];
    getrandom::fill(&mut nonce).ok()?;
    let mut hex = String::with_capacity(12);
    for b in nonce {
        hex.push_str(&format!("{b:02x}"));
    }
    let tmp_capture = runtime_dir.join(format!("cap-{hex}"));
    let mut guard = TempFileGuard::new();
    guard.push(tmp_capture.clone());

    let mut other_files: Vec<PathBuf> = Vec::new();
    if exclude_existing_for_target {
        let mut kept_lines = Vec::new();
        for file in info
            .user_files
            .iter()
            .chain(std::iter::once(&kettu_kh.to_path_buf()))
        {
            let Ok(text) = fs::read_to_string(file) else {
                continue;
            };
            let file_name = file.to_string_lossy();
            for line in text.replace('\r', "").split('\n') {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                let parsed = parse_known_hosts_text(line, &file_name);
                if let Some(entry) = parsed.first()
                    && entry.marker.is_none()
                    && match_known_hosts_pattern(&entry.host_patterns, &info.host_pattern)
                {
                    continue;
                }
                kept_lines.push(line.to_owned());
            }
        }
        if !kept_lines.is_empty() {
            let flt_path = runtime_dir.join(format!("flt-{hex}"));
            let content = format!("{}\n", kept_lines.join("\n"));
            if write_file_atomic(&flt_path, content.as_bytes()).is_ok() {
                guard.push(flt_path.clone());
                other_files.push(flt_path);
            }
        }
    } else {
        other_files.extend(info.user_files.iter().cloned());
        other_files.push(kettu_kh.to_path_buf());
    }

    let mut kh_list = Vec::with_capacity(1 + other_files.len());
    kh_list.push(tmp_capture.clone());
    kh_list.extend(other_files);

    let mut args = custom_ssh_config_args(env);
    args.extend(SSH_BASE_OPTIONS.iter().map(|s| (*s).to_owned()));
    args.extend(
        [
            "-n",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "HashKnownHosts=no",
            "-o",
            "CheckHostIP=no",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "PreferredAuthentications=none",
            "-o",
            "NumberOfPasswordPrompts=0",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    args.push("-o".to_owned());
    args.push(format!(
        "UserKnownHostsFile={}",
        format_user_known_hosts_option(&kh_list)
    ));
    args.push("-o".to_owned());
    args.push("GlobalKnownHostsFile=none".to_owned());
    args.push("--".to_owned());
    args.push(alias.to_owned());
    args.push("true".to_owned());

    let _ = runner.run_buffered_cancellable(
        "ssh",
        &args,
        PROBE_TIMEOUT_MS,
        CAPTURE_MAX_STDOUT_BYTES,
        CAPTURE_MAX_STDERR_BYTES,
        cancel,
    );
    if is_cancelled(cancel) {
        return None;
    }

    let captured = fs::read_to_string(&tmp_capture).ok()?;
    let parsed = parse_known_hosts_text(&captured, &tmp_capture.to_string_lossy());
    let last = parsed.last()?;
    Some(CapturedHostKey {
        host_pattern: info.host_pattern.clone(),
        algorithm: last.algorithm.clone(),
        public_key_base64: last.public_key_base64.clone(),
        fingerprint: last.fingerprint.clone(),
    })
}

/// Checks whether a probe result still matches the server's current endpoint (`currentServerResult`).
pub(crate) fn current_server_result(server: &Map<String, Value>, result: &SshTestResult) -> bool {
    !is_deleted(server)
        && server.get("id").and_then(Value::as_str) == Some(result.server_id.as_str())
        && server.get("alias").and_then(Value::as_str) == Some(result.alias.as_str())
        && server.get("host").and_then(Value::as_str) == Some(result.host.as_str())
        && json_i64_opt(server.get("port")) == Some(i64::from(result.port))
        && server.get("username").and_then(Value::as_str) == Some(result.username.as_str())
}

/// Applies probe results into stored server records (`SshVault.applyProbeResults`), rejecting
/// stale results whose endpoint identity no longer matches [`current_server_result`].
/// Returns `true` if at least one server was updated.
pub(crate) fn apply_probe_results_to_servers(
    servers: &mut [Value],
    results: &[SshTestResult],
    now_ms: i64,
) -> bool {
    let mut changed = false;
    for result in results {
        let Some(server) = servers.iter_mut().find_map(|item| {
            let obj = item.as_object_mut()?;
            current_server_result(obj, result).then_some(obj)
        }) else {
            continue;
        };

        let status = match result.status {
            "verified" => "ready",
            "new_fingerprint" => "new_host_key",
            "mismatch" => "host_key_changed",
            "auth_failed" => "signin_failed",
            "git_only" => "git_only",
            _ => "unreachable",
        };
        let sanitized_err = result
            .error
            .as_deref()
            .map(sanitize_ssh_raw_error)
            .filter(|s| !s.is_empty());

        let mut next_check = Map::new();
        next_check.insert("status".to_owned(), Value::String(status.to_owned()));
        next_check.insert("checkedAt".to_owned(), Value::from(now_ms));
        if let Some(ms) = result.latency_ms {
            next_check.insert("latencyMs".to_owned(), Value::from(ms));
        }
        if let Some(cause) = result.unreachable_cause {
            next_check.insert(
                "unreachableCause".to_owned(),
                Value::String(cause.to_owned()),
            );
        }
        if let Some(reason) = result.auth_reason {
            next_check.insert("authReason".to_owned(), Value::String(reason.to_owned()));
        }
        if let Some(code) = result.error_code {
            next_check.insert("errorCode".to_owned(), Value::String(code.to_owned()));
        }
        if let Some(err) = sanitized_err {
            next_check.insert("error".to_owned(), Value::String(err));
        }
        if matches!(status, "new_host_key" | "host_key_changed")
            && let (Some(algo), Some(fp)) = (&result.algorithm, &result.fingerprint)
        {
            let mut offered = Map::new();
            offered.insert("algorithm".to_owned(), Value::String(algo.clone()));
            offered.insert("fingerprint".to_owned(), Value::String(fp.clone()));
            if let Some(ref b64) = result.public_key_base64 {
                offered.insert("publicKeyBase64".to_owned(), Value::String(b64.clone()));
            }
            if let Some(ref pat) = result.host_pattern {
                offered.insert("hostPattern".to_owned(), Value::String(pat.clone()));
            }
            next_check.insert("offeredKey".to_owned(), Value::Object(offered));
        }
        if status == "host_key_changed"
            && let Some(ref exp_fp) = result.expected_fingerprint
        {
            let mut expected = Map::new();
            expected.insert(
                "algorithm".to_owned(),
                Value::String(
                    result
                        .expected_algorithm
                        .clone()
                        .unwrap_or_else(|| "ssh-key".to_owned()),
                ),
            );
            expected.insert("fingerprint".to_owned(), Value::String(exp_fp.clone()));
            if let Some(ref file) = result.expected_file {
                expected.insert("trustedFile".to_owned(), Value::String(file.clone()));
            }
            next_check.insert("expectedKey".to_owned(), Value::Object(expected));
        }
        server.insert("lastCheck".to_owned(), Value::Object(next_check));

        if let Some(os) = result.remote_os {
            server.insert("remoteOs".to_owned(), Value::String(os.to_owned()));
        }
        if let Some(ref label) = result.remote_os_label {
            server.insert("remoteOsLabel".to_owned(), Value::String(label.clone()));
        }

        if server_sign_in_mode(server) == "ssh_config" {
            if let Some(ref h) = result.resolved_host
                && is_valid_ssh_host(h)
            {
                server.insert("host".to_owned(), Value::String(h.clone()));
            }
            if let Some(p) = result.resolved_port
                && is_valid_ssh_port(i64::from(p))
            {
                server.insert("port".to_owned(), Value::from(p));
            }
            if let Some(ref u) = result.resolved_username
                && is_valid_ssh_username(u)
            {
                server.insert("username".to_owned(), Value::String(u.clone()));
            }
            if let Some(ref jump) = result.resolved_proxy_jump {
                if jump.is_empty() {
                    server.remove("proxyJump");
                } else {
                    server.insert("proxyJump".to_owned(), Value::String(jump.clone()));
                }
            }
            if matches!(result.status, "verified" | "auth_failed")
                && let (Some(source), Some(algo), Some(fp)) =
                    (result.trust_source, &result.algorithm, &result.fingerprint)
            {
                let prev_verified = server
                    .get("hostKey")
                    .and_then(Value::as_object)
                    .filter(|hk| hk.get("fingerprint").and_then(Value::as_str) == Some(fp.as_str()))
                    .and_then(|hk| json_i64_opt(hk.get("verifiedAt")))
                    .unwrap_or(now_ms);
                let mut hk = Map::new();
                hk.insert("algorithm".to_owned(), Value::String(algo.clone()));
                hk.insert("fingerprint".to_owned(), Value::String(fp.clone()));
                hk.insert("verifiedAt".to_owned(), Value::from(prev_verified));
                hk.insert("trustSource".to_owned(), Value::String(source.to_owned()));
                if let Some(ref tf) = result.trusted_file {
                    hk.insert("trustedFile".to_owned(), Value::String(tf.clone()));
                }
                server.insert("hostKey".to_owned(), Value::Object(hk));
            } else if result.status == "new_fingerprint" {
                server.remove("hostKey");
            }
        }
        changed = true;
    }
    changed
}

/// Projects an `SshTestResult` into the wire response item (`projectTestResult` in `live-ssh.ts`).
pub(crate) fn project_test_result(result: &SshTestResult) -> Value {
    let error = result
        .error
        .as_deref()
        .and_then(sanitize_diagnostic_text)
        .map_or(Value::Null, Value::String);
    json!({
        "serverId": result.server_id,
        "alias": result.alias,
        "status": result.status,
        "algorithm": result.algorithm.as_deref().map_or(Value::Null, |s| Value::String(s.to_owned())),
        "fingerprint": result.fingerprint.as_deref().map_or(Value::Null, |s| Value::String(s.to_owned())),
        "expectedFingerprint": result.expected_fingerprint.as_deref().map_or(Value::Null, |s| Value::String(s.to_owned())),
        "remoteOs": result.remote_os.map_or(Value::Null, |s| Value::String(s.to_owned())),
        "remoteOsLabel": result.remote_os_label.as_deref().map_or(Value::Null, |s| Value::String(s.to_owned())),
        "errorCode": result.error_code.map_or(Value::Null, |s| Value::String(s.to_owned())),
        "authReason": result.auth_reason.map_or(Value::Null, |s| Value::String(s.to_owned())),
        "unreachableCause": result.unreachable_cause.map_or(Value::Null, |s| Value::String(s.to_owned())),
        "error": error,
        "latencyMs": result.latency_ms.map_or(Value::Null, Value::from),
    })
}

fn is_windows_shell_probe_output(stdout: &str) -> bool {
    for line in stdout.replace('\r', "").split('\n') {
        if let Some(idx) = line.find(WINDOWS_SHELL_MARK) {
            let val = line[idx + WINDOWS_SHELL_MARK.len()..].trim();
            if val.eq_ignore_ascii_case("windows_nt") {
                return true;
            }
        }
    }
    false
}

fn is_windows_shell_probe_success(run: &BufferedCommandResult) -> bool {
    run.spawn_error_code.is_none()
        && !run.timed_out
        && run.code.is_some_and(|c| c != 255)
        && is_windows_shell_probe_output(&String::from_utf8_lossy(&run.stdout))
}

fn should_run_windows_shell_probe(run: &BufferedCommandResult) -> bool {
    static DISCONNECT_RE: OnceLock<Regex> = OnceLock::new();
    let disconnect_re = DISCONNECT_RE.get_or_init(|| {
        Regex::new(r"(?i)client_loop:\s*send disconnect|Broken pipe|Connection to .+ closed by remote host|Shared connection to .+ closed")
            .expect("valid disconnect regex")
    });
    if run.spawn_error_code.is_some()
        || run.timed_out
        || run.code != Some(255)
        || !run.stdout.is_empty()
    {
        return false;
    }
    if ssh_problem(&run.stderr).is_some() || disconnect_re.is_match(&run.stderr) {
        return false;
    }
    classify_ssh_probe_error(&run.stderr, None, Some("unreachable")) == "unknown"
}

fn compact_os_label(raw: &str) -> Option<String> {
    static UBUNTU_RE: OnceLock<Regex> = OnceLock::new();
    static DEBIAN_RE: OnceLock<Regex> = OnceLock::new();
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let ubuntu_re = UBUNTU_RE.get_or_init(|| {
        Regex::new(r"(?i)^(Ubuntu \d+\.\d+)(?:\.\d+)?(?:\s+LTS)?$").expect("valid ubuntu regex")
    });
    if let Some(caps) = ubuntu_re.captures(&collapsed) {
        return Some(caps[1].to_owned());
    }
    let debian_re = DEBIAN_RE.get_or_init(|| {
        Regex::new(r"(?i)^(Debian GNU/Linux \d+)(?:\s+\([^)]+\))?$").expect("valid debian regex")
    });
    if let Some(caps) = debian_re.captures(&collapsed) {
        let matched = &caps[1];
        if let Some(rest) = matched.get(16..) {
            return Some(format!("Debian{rest}"));
        }
    }
    Some(collapsed.chars().take(48).collect())
}

pub(crate) fn parse_remote_os_output(
    stdout: &str,
    stderr: &str,
) -> Option<(&'static str, Option<String>)> {
    for line in stdout.replace('\r', "").split('\n') {
        if let Some(idx) = line.find(OS_MARK) {
            let rest = &line[idx + OS_MARK.len()..];
            let (kernel, pretty_raw) = match rest.split_once('|') {
                Some((k, p)) => (k.trim(), p.trim()),
                None => (rest.trim(), ""),
            };
            let lower = kernel.to_ascii_lowercase();
            if lower == "linux" {
                return Some((
                    "linux",
                    Some(compact_os_label(pretty_raw).unwrap_or_else(|| "Linux".to_owned())),
                ));
            }
            if lower == "darwin" {
                return Some((
                    "darwin",
                    Some(compact_os_label(pretty_raw).unwrap_or_else(|| "macOS".to_owned())),
                ));
            }
            if lower.starts_with("mingw")
                || lower.starts_with("msys")
                || lower.starts_with("cygwin")
            {
                return Some(("windows", Some("Windows".to_owned())));
            }
            if !kernel.is_empty() {
                return Some((
                    "other",
                    Some(compact_os_label(pretty_raw).unwrap_or_else(|| kernel.to_owned())),
                ));
            }
        }
    }
    let lower_err = stderr.to_ascii_lowercase();
    if lower_err.contains("'sh' is not recognized")
        || lower_err.contains("is not recognized as an internal or external command")
    {
        return Some(("windows", Some("Windows".to_owned())));
    }
    None
}

fn is_git_only_ssh_banner(output: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(concat!(
            r"(?i)successfully authenticated,?\s+but\s+.+\s+does not provide shell access|",
            r"Welcome to GitLab, @|",
            r"Disallowed command|",
            r"authenticated via ssh key\.\s*You can use git to connect|",
            r"Shell access is disabled|",
            r"interactive git shell is not enabled|",
            r"Hi [^!\n]+! You've successfully authenticated, but Gitea does not provide shell access"
        ))
        .expect("valid git banner regex")
    });
    re.is_match(output)
}

fn ssh_problem(stderr: &str) -> Option<&'static str> {
    static HOST_CHANGED: OnceLock<Regex> = OnceLock::new();
    static HOST_UNKNOWN: OnceLock<Regex> = OnceLock::new();
    static FORWARDING: OnceLock<Regex> = OnceLock::new();
    static REFUSED: OnceLock<Regex> = OnceLock::new();
    static AUTH: OnceLock<Regex> = OnceLock::new();
    static UNREACHABLE: OnceLock<Regex> = OnceLock::new();

    if HOST_CHANGED
        .get_or_init(|| {
            Regex::new(r"(?i)REMOTE HOST IDENTIFICATION HAS CHANGED|host key for .+ has changed")
                .expect("regex")
        })
        .is_match(stderr)
    {
        return Some("host_changed");
    }
    if HOST_UNKNOWN
        .get_or_init(|| {
            Regex::new(r"(?i)Host key verification failed|No \S+ host key is known for")
                .expect("regex")
        })
        .is_match(stderr)
    {
        return Some("host_unknown");
    }
    if FORWARDING
        .get_or_init(|| Regex::new(r"(?i)administratively prohibited").expect("regex"))
        .is_match(stderr)
    {
        return Some("forwarding");
    }
    if REFUSED
        .get_or_init(|| Regex::new(r"(?i)open failed|stdio forwarding failed").expect("regex"))
        .is_match(stderr)
    {
        return Some("refused");
    }
    if AUTH
        .get_or_init(|| {
            Regex::new(
                r"(?i)Permission denied|Too many authentication failures|No more authentication methods",
            )
            .expect("regex")
        })
        .is_match(stderr)
    {
        return Some("auth");
    }
    if UNREACHABLE
        .get_or_init(|| {
            Regex::new(r"(?i)Could not resolve hostname|Temporary failure in name resolution|Name or service not known|nodename nor servname provided|connect to host|Connection refused|timed out|No route to host|Network is unreachable|Connection closed by|Connection reset|kex_exchange_identification|ssh_exchange_identification|banner exchange")
                .expect("regex")
        })
        .is_match(stderr)
    {
        return Some("unreachable");
    }
    None
}

fn extract_stderr_fingerprint(stderr: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"SHA256:[A-Za-z0-9+/]{40,46}").expect("regex"));
    re.find(stderr).map(|m| m.as_str().to_owned())
}

fn last_lines(text: &str, count: usize) -> String {
    let cleaned = text.replace('\r', "");
    let lines: Vec<&str> = cleaned
        .split('\n')
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines.len().saturating_sub(count);
    let joined = lines[start..].join("\n");
    if joined.len() <= MAX_FAILURE_DETAIL {
        joined
    } else {
        let mut idx = joined.len() - MAX_FAILURE_DETAIL;
        while !joined.is_char_boundary(idx) {
            idx += 1;
        }
        joined[idx..].to_owned()
    }
}

fn is_ssh_credential_error_code(code: &str) -> bool {
    matches!(
        code,
        "unsupported_key_format"
            | "key_file_missing"
            | "key_file_unreadable"
            | "passphrase_required"
            | "passphrase_invalid"
            | "auth_failed"
            | "password_required"
            | "publickey_rejected"
            | "too_many_failures"
            | "no_credential"
            | "agent_unavailable"
    )
}

pub(crate) fn classify_ssh_probe_error(
    message: &str,
    errno_code: Option<&str>,
    status: Option<&str>,
) -> &'static str {
    static HOST_CHANGED_RE: OnceLock<Regex> = OnceLock::new();
    static HOST_UNTRUSTED_RE: OnceLock<Regex> = OnceLock::new();
    static KEY_MISSING_RE: OnceLock<Regex> = OnceLock::new();
    static KEY_UNREADABLE_RE: OnceLock<Regex> = OnceLock::new();
    static PASS_INVALID_RE: OnceLock<Regex> = OnceLock::new();
    static PASS_REQUIRED_RE: OnceLock<Regex> = OnceLock::new();
    static UNSUPPORTED_KEY_RE: OnceLock<Regex> = OnceLock::new();
    static NO_CREDENTIAL_RE: OnceLock<Regex> = OnceLock::new();
    static AGENT_UNAVAILABLE_RE: OnceLock<Regex> = OnceLock::new();
    static PASSWORD_REQUIRED_RE: OnceLock<Regex> = OnceLock::new();
    static DNS_FAILED_RE: OnceLock<Regex> = OnceLock::new();
    static CONN_CLOSED_RE: OnceLock<Regex> = OnceLock::new();

    let text = message.trim();
    let lower = text.to_ascii_lowercase();
    let errno = errno_code.map(str::to_ascii_uppercase);

    if matches!(status, Some("mismatch" | "host_key_changed"))
        || HOST_CHANGED_RE
            .get_or_init(|| {
                Regex::new(
                    r"(?i)remote host identification has changed|host key for .+ has changed|fingerprint mismatch",
                )
                .expect("regex")
            })
            .is_match(text)
    {
        return "host_key_changed";
    }
    if matches!(status, Some("new_fingerprint" | "new_host_key"))
        || HOST_UNTRUSTED_RE
            .get_or_init(|| {
                Regex::new(
                    r"(?i)host key verification failed|no \S+ host key is known|has no trusted host fingerprint",
                )
                .expect("regex")
            })
            .is_match(text)
    {
        return "host_key_untrusted";
    }
    if lower.contains("openssh client (ssh) is not installed") || lower.contains("spawn ssh enoent")
    {
        return "ssh_client_missing";
    }
    if lower.contains("not in ssh config") || lower.contains("from ~/.ssh/config") {
        return "ssh_config_missing";
    }
    if errno.as_deref() == Some("ENOENT")
        || KEY_MISSING_RE
            .get_or_init(|| {
                Regex::new(
                    r"(?i)\benoent\b|no such file or directory|no such identity:|identity file .+ not accessible",
                )
                .expect("regex")
            })
            .is_match(text)
    {
        return "key_file_missing";
    }
    if matches!(errno.as_deref(), Some("EACCES" | "EPERM" | "EISDIR"))
        || KEY_UNREADABLE_RE
            .get_or_init(|| {
                Regex::new(
                    r"(?i)\b(?:eacces|eperm|eisdir)\b|unprotected private key file|bad permissions|permissions \d+ for .+ are too open|is a directory|not a regular file|key file is empty|key file exceeds|permission denied, open",
                )
                .expect("regex")
            })
            .is_match(text)
    {
        return "key_file_unreadable";
    }
    if PASS_INVALID_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)bad passphrase|incorrect passphrase|wrong passphrase|bad decrypt|failed to decrypt|decryption failed|integrity check failed|evp_decryptfinal|cipher final failed",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "passphrase_invalid";
    }
    if PASS_REQUIRED_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)encrypted (?:private )?openssh (?:private )?key detected.*no passphrase|no passphrase given|passphrase (?:is )?required|enter passphrase for key|key is encrypted",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "passphrase_required";
    }
    if UNSUPPORTED_KEY_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)unsupported key format|putty-user-key-file|\.ppk\b|cannot parse privatekey|privatekey value does not contain|malformed (?:encrypted )?(?:openssh |ppk )?private key|no private key available|load key .*: invalid format|error in libcrypto|invalid private key|unsupported cipher for openssh key|unsupported openssh (?:key magic|private key type)",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "unsupported_key_format";
    }
    if NO_CREDENTIAL_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)no credential bound|credential for server .+ was not found|missing from the secret store|key file path for credential .+ is missing|waiting for synced ssh credential|ssh credential source conflict",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "no_credential";
    }
    if AGENT_UNAVAILABLE_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)ssh_auth_sock is not set|could not connect to the (?:1password )?ssh agent|ssh agent authentication failed|pinned public key .+ was not found in the ssh agent|failed to connect to agent|agent socket path .+ is missing",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "agent_unavailable";
    }
    if lower.contains("too many authentication failures") {
        return "too_many_failures";
    }
    if PASSWORD_REQUIRED_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)permission denied \([^)]*(?:password|keyboard-interactive)[^)]*\)|no more authentication methods to try",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "password_required";
    }
    if lower.contains("permission denied (publickey)") {
        return "publickey_rejected";
    }
    if lower.contains("permission denied")
        || lower.contains("authentication failed")
        || lower.contains("all configured authentication methods failed")
    {
        return "auth_failed";
    }
    if lower.contains("timed out")
        || lower.contains("etimedout")
        || lower.contains("timeout")
        || lower.contains("client-timeout")
    {
        return "timeout";
    }
    if DNS_FAILED_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)could not resolve hostname|temporary failure in name resolution|name or service not known|nodename nor servname|\benotfound\b|\beai_again\b",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "dns_failed";
    }
    if lower.contains("connection refused") || lower.contains("econnrefused") {
        return "connection_refused";
    }
    if lower.contains("no route to host") || lower.contains("ehostunreach") {
        return "no_route";
    }
    if lower.contains("network is unreachable") || lower.contains("enetunreach") {
        return "network_unreachable";
    }
    if lower.contains("proxycommand")
        || lower.contains("stdio forwarding failed")
        || lower.contains("jump host")
        || lower.contains("jump chain")
    {
        return "jump_host_failed";
    }
    if CONN_CLOSED_RE
        .get_or_init(|| {
            Regex::new(
                r"(?i)connection reset|connection closed|kex_exchange_identification|ssh_exchange_identification|banner exchange|\beconnreset\b|\bepipe\b",
            )
            .expect("regex")
        })
        .is_match(text)
    {
        return "connection_closed";
    }
    if matches!(status, Some("auth_failed" | "signin_failed")) {
        return "auth_failed";
    }
    "unknown"
}

fn classify_auth_failure_reason(message: &str) -> &'static str {
    let code = classify_ssh_probe_error(message, None, Some("auth_failed"));
    match code {
        "no_credential"
        | "too_many_failures"
        | "password_required"
        | "publickey_rejected"
        | "unsupported_key_format"
        | "key_file_missing"
        | "key_file_unreadable"
        | "passphrase_required"
        | "passphrase_invalid"
        | "agent_unavailable" => code,
        _ => "other",
    }
}

fn classify_unreachable_cause(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("timed out") || lower.contains("etimedout") || lower.contains("timeout") {
        return "timed out";
    }
    if lower.contains("connection refused") || lower.contains("econnrefused") {
        return "connection refused";
    }
    if lower.contains("could not resolve hostname")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("name or service not known")
        || lower.contains("nodename nor servname")
        || lower.contains("enotfound")
        || lower.contains("eai_again")
    {
        return "host not found";
    }
    if lower.contains("no route to host") || lower.contains("ehostunreach") {
        return "no route to host";
    }
    if lower.contains("network is unreachable") || lower.contains("enetunreach") {
        return "network unreachable";
    }
    if lower.contains("proxycommand") || lower.contains("stdio forwarding failed") {
        return "jump host failed";
    }
    if lower.contains("connection reset")
        || lower.contains("connection closed")
        || lower.contains("kex_exchange_identification")
        || lower.contains("ssh_exchange_identification")
        || lower.contains("banner exchange")
        || lower.contains("econnreset")
    {
        return "connection closed";
    }
    "unreachable"
}
