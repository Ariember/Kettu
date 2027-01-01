//! OpenSSH and WSL command construction, loopback `-W` / `bridge <port>` guards,
//! setup script generation/parsing, problem classification, and diagnostic sanitization.
//!
//! Mirrors `src/remote-host/ssh.ts`, `src/remote-host/native-ssh.ts`,
//! `src/remote-host/wsl.ts`, and `native/host-kernel/src/wsl/common.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use serde_json::{Value, json};

use crate::desktop::ssh::config::{is_blocked_executable_path, is_local_absolute_config_path};
use crate::desktop::ssh::known_hosts::format_user_known_hosts_option;
use crate::desktop::ssh::vault::{
    is_safe_string, is_ssh_agent_socket_path, normalize_ssh_agent_socket_path,
    sanitize_ssh_raw_error, utf16_len,
};
use crate::desktop::ssh::wsl::{parse_wsl_distro_name, resolve_wsl_executable};
use crate::transport::ssh::{
    MAX_ARGS, is_loopback_forward_target, validate_args, validate_command, validate_env,
    validate_ssh_forward_args, validate_ssh_spawn_params,
};
use crate::transport::transfer::sha256_hex;

use super::{
    ChannelError, DaemonBootstrap, DaemonHostInfo, LoopbackTarget, ProcessProgram, RemoteSystem,
    SshAuthMode, SshDevice, SshProblem, SshTarget, TransportKind, WslProblem, WslTarget,
};

pub(crate) const SSH_OPTIONS: &[&str] = &[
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

pub(crate) const SETUP_TIMEOUT_MS: u64 = 60_000;
pub(crate) const CLOSE_GRACE_MS: u64 = 250;
pub(crate) const MAX_FAILURE_DETAIL: usize = 1_500;
pub(crate) const DEFAULT_LAST_LINES: usize = 15;
pub(crate) const DAEMON_NOT_RUNNING_EXIT: i32 = 3;

const MAX_SSH_TARGET_CHARS: usize = 255;
const MAX_IDENTITY_FILE_CHARS: usize = 1_024;
const MAX_HOST_INFO_TEXT_CHARS: usize = 256;
const SSH_MARK: &str = "kettu-ssh";
const WSL_MARK: &str = "kettu-wsl";

#[derive(Clone, Debug)]
pub(crate) struct PreparedCommand {
    pub(crate) transport: TransportKind,
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    pub(crate) env: Option<BTreeMap<String, String>>,
    pub(crate) env_overrides: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub(crate) struct ValidatedSshTarget {
    pub(crate) target: String,
    pub(crate) ssh_port: Option<u16>,
    pub(crate) identity_file: Option<String>,
    pub(crate) agent_socket: Option<String>,
    pub(crate) config_file: Option<PathBuf>,
    pub(crate) user_known_hosts_files: Vec<PathBuf>,
    pub(crate) program: ProcessProgram,
}

#[derive(Clone, Debug)]
pub(crate) struct ValidatedWslTarget {
    pub(crate) distro: String,
    pub(crate) program: ProcessProgram,
    pub(crate) legacy_bridge: bool,
}

/// Validates executable paths before spawning, refusing Windows batch shims and device paths.
pub(crate) fn validate_executable(command: &str, is_windows: bool) -> Result<(), &'static str> {
    validate_command(command)?;
    if is_windows {
        if is_windows_device_path_str(command) || is_windows_batch_shim_str(command) {
            return Err("EINVAL: Invalid executable path");
        }
    }
    Ok(())
}

fn is_windows_batch_shim_str(raw: &str) -> bool {
    let trimmed = raw.trim_end_matches([' ', '\t', '.']);
    if trimmed.is_empty() {
        return false;
    }
    let base_start = trimmed
        .rfind(['/', '\\'])
        .map(|idx| idx + 1)
        .unwrap_or_else(|| {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                2
            } else {
                0
            }
        });
    let lower = trimmed[base_start..].to_ascii_lowercase();
    lower.ends_with(".bat") || lower.ends_with(".cmd")
}

fn is_windows_device_path_str(raw: &str) -> bool {
    let normalized = raw.replace('/', "\\").to_ascii_lowercase();
    normalized.starts_with(r"\\.\")
        || normalized.starts_with(r"\??\")
        || normalized.starts_with(r"\\?\pipe\")
}

/// Mirrors `parseSshTarget` in `src/shared/remote/hosts.ts`.
pub(crate) fn parse_ssh_target(value: &str) -> Option<String> {
    let target = value.trim();
    if target.is_empty()
        || utf16_len(target) > MAX_SSH_TARGET_CHARS
        || target.starts_with('-')
        || target
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch as u32, 0x00..=0x1f | 0x7f))
    {
        return None;
    }
    if target
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("ssh://"))
    {
        let rest = &target[6..];
        let address = rest.strip_suffix('/').unwrap_or(rest);
        let at = address.rfind('@');
        if at == Some(0) || address.contains(['/', '?', '#']) {
            return None;
        }
        if let Some(idx) = at
            && address[..idx].contains(':')
        {
            return None;
        }
        let host = match at {
            Some(idx) => &address[idx + 1..],
            None => address,
        };
        if !is_valid_ssh_uri_host_port(host) {
            return None;
        }
        return Some(target.to_owned());
    }

    let at = target.rfind('@');
    if at == Some(0) {
        return None;
    }
    let user_prefix = match at {
        Some(idx) => &target[..=idx],
        None => "",
    };
    let host = match at {
        Some(idx) => &target[idx + 1..],
        None => target,
    };
    if host.contains('[') || host.contains(']') {
        let inner = host.strip_prefix('[').and_then(|s| s.strip_suffix(']'))?;
        if inner.is_empty() || inner.contains(['[', ']', '/', '?', '#']) || !inner.contains(':') {
            return None;
        }
        return Some(format!("{user_prefix}{inner}"));
    }
    if host.is_empty()
        || host.starts_with('/')
        || (host.starts_with(':') && !host.starts_with("::"))
    {
        return None;
    }
    Some(target.to_owned())
}

fn is_valid_ssh_uri_host_port(host: &str) -> bool {
    if host.starts_with('[') {
        let Some(close) = host.find(']') else {
            return false;
        };
        let inner = &host[1..close];
        if inner.is_empty() || inner.contains(['[', ']']) {
            return false;
        }
        let tail = &host[close + 1..];
        if tail.is_empty() {
            return true;
        }
        let Some(port_str) = tail.strip_prefix(':') else {
            return false;
        };
        return is_valid_port_digits(port_str);
    }
    if host.contains(['[', ']']) {
        return false;
    }
    match host.split_once(':') {
        None => !host.is_empty(),
        Some((name, port_str)) => !name.is_empty() && is_valid_port_digits(port_str),
    }
}

fn is_valid_port_digits(port_str: &str) -> bool {
    !port_str.is_empty()
        && !port_str.starts_with('0')
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|port| port >= 1)
}

fn validate_identity_file(raw: &str, is_windows: bool) -> Result<String, ChannelError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed != raw
        || utf16_len(trimmed) > MAX_IDENTITY_FILE_CHARS
        || trimmed.chars().any(char::is_control)
        || !is_local_absolute_config_path(trimmed, is_windows)
    {
        return Err(ChannelError::InvalidRequest("invalid_identity_file"));
    }
    Ok(trimmed.to_owned())
}

fn validate_known_hosts_path(path: &Path, is_windows: bool) -> Result<(), ChannelError> {
    let Some(raw) = path.to_str() else {
        return Err(ChannelError::InvalidRequest("invalid_known_hosts_path"));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed != raw
        || trimmed.chars().any(char::is_control)
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("/dev/null")
        || trimmed.eq_ignore_ascii_case("nul")
        || !is_local_absolute_config_path(trimmed, is_windows)
    {
        return Err(ChannelError::InvalidRequest("invalid_known_hosts_path"));
    }
    Ok(())
}

pub(crate) fn validate_ssh_target(
    target: &SshTarget,
    is_windows: bool,
) -> Result<ValidatedSshTarget, ChannelError> {
    // Reject unsupported credential modes before any validation side effects or spawns.
    let mut agent_socket = None;
    let mut auth_identity = None;
    match &target.auth {
        SshAuthMode::Managed(_) => {
            return Err(ChannelError::InvalidRequest("invalid_managed_route"));
        }
        SshAuthMode::Unsupported(kind) => return Err(ChannelError::UnsupportedCredential(*kind)),
        SshAuthMode::ConfigOrAgent => {}
        SshAuthMode::AuthorizedKeyFile { path } => {
            auth_identity = Some(validate_identity_file(path, is_windows)?);
        }
        SshAuthMode::Agent { socket_path } => {
            if let Some(raw) = socket_path {
                let normalized = normalize_ssh_agent_socket_path(raw);
                if normalized.is_empty() || !is_ssh_agent_socket_path(&normalized) {
                    return Err(ChannelError::InvalidRequest("invalid_agent_socket"));
                }
                agent_socket = Some(normalized);
            }
        }
    }

    let parsed_target = parse_ssh_target(&target.target)
        .ok_or(ChannelError::InvalidRequest("invalid_ssh_target"))?;
    if let Some(0) = target.ssh_port {
        return Err(ChannelError::InvalidRequest("invalid_ssh_port"));
    }

    let explicit_identity = match &target.identity_file {
        Some(path) => Some(validate_identity_file(path, is_windows)?),
        None => None,
    };
    let identity_file = match (explicit_identity, auth_identity) {
        (Some(a), Some(b)) if a != b => {
            return Err(ChannelError::InvalidRequest("conflicting_identity_file"));
        }
        (Some(a), _) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    let config_file = match &target.config_file {
        Some(path) => {
            let Some(raw) = path.to_str() else {
                return Err(ChannelError::InvalidRequest("invalid_ssh_config_file"));
            };
            if raw.chars().any(char::is_control)
                || !is_local_absolute_config_path(raw, is_windows)
                || is_blocked_executable_path(raw, is_windows)
            {
                return Err(ChannelError::InvalidRequest("invalid_ssh_config_file"));
            }
            Some(path.clone())
        }
        None => None,
    };

    for kh in &target.user_known_hosts_files {
        validate_known_hosts_path(kh, is_windows)?;
    }

    let program = target
        .program
        .clone()
        .unwrap_or_else(ProcessProgram::system_ssh);
    validate_executable(&program.command, is_windows)
        .map_err(|_| ChannelError::InvalidRequest("invalid_ssh_executable"))?;
    validate_args(&program.args).map_err(|_| ChannelError::InvalidRequest("invalid_ssh_args"))?;
    // Ensure wrapper/prefix args cannot smuggle a non-loopback `-W` destination.
    validate_ssh_forward_args(&program.args, "command")
        .map_err(|_| ChannelError::InvalidRequest("invalid_ssh_prefix_args"))?;
    if let Some(ref env) = program.env {
        validate_env(env).map_err(|_| ChannelError::InvalidRequest("invalid_ssh_env"))?;
    }

    Ok(ValidatedSshTarget {
        target: parsed_target,
        ssh_port: target.ssh_port,
        identity_file,
        agent_socket,
        config_file,
        user_known_hosts_files: target.user_known_hosts_files.clone(),
        program,
    })
}

fn ssh_common_options(validated: &ValidatedSshTarget) -> Vec<String> {
    let mut args = Vec::with_capacity(SSH_OPTIONS.len() + 12);
    if let Some(ref cfg) = validated.config_file {
        args.push("-F".to_owned());
        args.push(cfg.to_string_lossy().into_owned());
    }
    args.extend(SSH_OPTIONS.iter().map(|s| (*s).to_owned()));
    if !validated.user_known_hosts_files.is_empty() {
        args.push("-o".to_owned());
        args.push("StrictHostKeyChecking=yes".to_owned());
        args.push("-o".to_owned());
        args.push("UpdateHostKeys=no".to_owned());
        args.push("-o".to_owned());
        args.push(format!(
            "UserKnownHostsFile={}",
            format_user_known_hosts_option(&validated.user_known_hosts_files)
        ));
    }
    args
}

fn push_ssh_address_args(out: &mut Vec<String>, validated: &ValidatedSshTarget) {
    if let Some(port) = validated.ssh_port {
        out.push("-p".to_owned());
        out.push(port.to_string());
    }
    if let Some(ref key_path) = validated.identity_file {
        out.push("-i".to_owned());
        out.push(key_path.clone());
        out.push("-o".to_owned());
        out.push("IdentitiesOnly=yes".to_owned());
    }
    out.push("--".to_owned());
    out.push(validated.target.clone());
}

fn prepare_ssh_env(
    validated: &ValidatedSshTarget,
) -> (Option<BTreeMap<String, String>>, Vec<(String, String)>) {
    match (&validated.program.env, &validated.agent_socket) {
        (Some(base), Some(sock)) => {
            let mut merged = base.clone();
            merged.insert("SSH_AUTH_SOCK".to_owned(), sock.clone());
            (Some(merged), Vec::new())
        }
        (Some(base), None) => (Some(base.clone()), Vec::new()),
        (None, Some(sock)) => (None, vec![("SSH_AUTH_SOCK".to_owned(), sock.clone())]),
        (None, None) => (None, Vec::new()),
    }
}

pub(crate) fn build_ssh_forward_spec(
    validated: &ValidatedSshTarget,
    loopback: LoopbackTarget,
) -> Result<PreparedCommand, ChannelError> {
    let forward = loopback.format_ssh_forward();
    if !is_loopback_forward_target(&forward, false) {
        return Err(ChannelError::InvalidRequest("invalid_loopback_target"));
    }

    let mut ssh_args = ssh_common_options(validated);
    ssh_args.push("-W".to_owned());
    ssh_args.push(forward);
    push_ssh_address_args(&mut ssh_args, validated);

    validate_ssh_forward_args(&ssh_args, "daemon")
        .map_err(|_| ChannelError::InvalidRequest("invalid_loopback_forward"))?;

    let mut full_args = Vec::with_capacity(validated.program.args.len() + ssh_args.len());
    full_args.extend(validated.program.args.iter().cloned());
    full_args.extend(ssh_args);

    let (env, env_overrides) = prepare_ssh_env(validated);
    validate_ssh_spawn_params(&validated.program.command, &full_args, env.as_ref())
        .map_err(|_| ChannelError::InvalidRequest("invalid_ssh_spawn_params"))?;

    Ok(PreparedCommand {
        transport: TransportKind::Ssh,
        command: validated.program.command.clone(),
        args: full_args,
        env,
        env_overrides,
    })
}

pub(crate) fn build_ssh_setup_spec(
    validated: &ValidatedSshTarget,
) -> Result<PreparedCommand, ChannelError> {
    let mut ssh_args = ssh_common_options(validated);
    push_ssh_address_args(&mut ssh_args, validated);
    ssh_args.push("sh -s".to_owned());

    validate_ssh_forward_args(&ssh_args, "command")
        .map_err(|_| ChannelError::InvalidRequest("invalid_ssh_command_args"))?;

    let mut full_args = Vec::with_capacity(validated.program.args.len() + ssh_args.len());
    full_args.extend(validated.program.args.iter().cloned());
    full_args.extend(ssh_args);

    let (env, env_overrides) = prepare_ssh_env(validated);
    validate_ssh_spawn_params(&validated.program.command, &full_args, env.as_ref())
        .map_err(|_| ChannelError::InvalidRequest("invalid_ssh_spawn_params"))?;

    Ok(PreparedCommand {
        transport: TransportKind::Ssh,
        command: validated.program.command.clone(),
        args: full_args,
        env,
        env_overrides,
    })
}

pub(crate) fn validate_wsl_target(
    target: &WslTarget,
    is_windows: bool,
) -> Result<ValidatedWslTarget, ChannelError> {
    if !is_windows && target.program.is_none() {
        return Err(ChannelError::UnsupportedPlatform);
    }
    let Some(parsed_distro) = parse_wsl_distro_name(&target.distro) else {
        return Err(ChannelError::InvalidRequest("invalid_wsl_distro"));
    };
    if parsed_distro != target.distro {
        return Err(ChannelError::InvalidRequest("invalid_wsl_distro"));
    }

    let program = match &target.program {
        Some(prog) => prog.clone(),
        None => ProcessProgram {
            command: resolve_wsl_executable(),
            args: Vec::new(),
            env: None,
        },
    };
    validate_executable(&program.command, is_windows)
        .map_err(|_| ChannelError::InvalidRequest("invalid_wsl_executable"))?;
    validate_args(&program.args).map_err(|_| ChannelError::InvalidRequest("invalid_wsl_args"))?;
    if let Some(ref env) = program.env {
        validate_env(env).map_err(|_| ChannelError::InvalidRequest("invalid_wsl_env"))?;
    }

    Ok(ValidatedWslTarget {
        distro: parsed_distro,
        program,
        legacy_bridge: target.legacy_bridge,
    })
}

/// Builds `wsl.exe` arguments that always use `--exec` (never `--`) so the distribution's
/// default shell never re-expands command lines.
pub(crate) fn build_wsl_exec_args(
    program_args: &[String],
    distro: &str,
    exec_command: &[String],
) -> Result<Vec<String>, ChannelError> {
    let Some(valid_distro) = parse_wsl_distro_name(distro) else {
        return Err(ChannelError::InvalidRequest("invalid_wsl_distro"));
    };
    if valid_distro != distro {
        return Err(ChannelError::InvalidRequest("invalid_wsl_distro"));
    }
    if exec_command.is_empty() || program_args.len() + exec_command.len() + 5 > MAX_ARGS {
        return Err(ChannelError::InvalidRequest("invalid_wsl_args"));
    }
    for arg in exec_command {
        if arg.contains('\0') {
            return Err(ChannelError::InvalidRequest("invalid_wsl_args"));
        }
    }
    let mut out = Vec::with_capacity(program_args.len() + 5 + exec_command.len());
    out.extend(program_args.iter().cloned());
    out.push("-d".to_owned());
    out.push(valid_distro);
    out.push("--cd".to_owned());
    out.push("~".to_owned());
    out.push("--exec".to_owned());
    out.extend(exec_command.iter().cloned());
    Ok(out)
}

/// Builds the POSIX shell command that resolves Kettu's installed binary inside WSL without
/// falling back to `exec ""`.
fn wsl_kettu_command(legacy_bridge: bool, port: u16) -> String {
    let bin = if legacy_bridge {
        "kettu"
    } else {
        "kettu-remote"
    };
    format!(
        "k=\"$HOME/.local/bin/{bin}\"; [ -x \"$k\" ] || k=$(command -v {bin} 2>/dev/null || true); [ -n \"$k\" ] || {{ echo \"{bin}: command not found\" >&2; exit 127; }}; exec \"$k\" bridge {port}"
    )
}

fn prepare_wsl_env(
    validated: &ValidatedWslTarget,
) -> (Option<BTreeMap<String, String>>, Vec<(String, String)>) {
    match &validated.program.env {
        Some(base) => {
            let mut merged = base.clone();
            merged.insert("WSL_UTF8".to_owned(), "1".to_owned());
            (Some(merged), Vec::new())
        }
        None => (None, vec![("WSL_UTF8".to_owned(), "1".to_owned())]),
    }
}

pub(crate) fn build_wsl_forward_spec(
    validated: &ValidatedWslTarget,
    loopback: LoopbackTarget,
) -> Result<PreparedCommand, ChannelError> {
    if loopback.port == 0 {
        return Err(ChannelError::InvalidRequest("invalid_loopback_port"));
    }
    // `port` is a validated u16 in 1..=65535; formatted as decimal digits with no interpolation.
    let bridge_cmd = wsl_kettu_command(validated.legacy_bridge, loopback.port);
    let exec_cmd = vec!["sh".to_owned(), "-c".to_owned(), bridge_cmd];
    let full_args = build_wsl_exec_args(&validated.program.args, &validated.distro, &exec_cmd)?;
    let (env, env_overrides) = prepare_wsl_env(validated);
    validate_ssh_spawn_params(&validated.program.command, &full_args, env.as_ref())
        .map_err(|_| ChannelError::InvalidRequest("invalid_wsl_spawn_params"))?;
    Ok(PreparedCommand {
        transport: TransportKind::Wsl,
        command: validated.program.command.clone(),
        args: full_args,
        env,
        env_overrides,
    })
}

pub(crate) fn build_wsl_setup_spec(
    validated: &ValidatedWslTarget,
) -> Result<PreparedCommand, ChannelError> {
    let exec_cmd = vec!["sh".to_owned(), "-s".to_owned()];
    let full_args = build_wsl_exec_args(&validated.program.args, &validated.distro, &exec_cmd)?;
    let (env, env_overrides) = prepare_wsl_env(validated);
    validate_ssh_spawn_params(&validated.program.command, &full_args, env.as_ref())
        .map_err(|_| ChannelError::InvalidRequest("invalid_wsl_spawn_params"))?;
    Ok(PreparedCommand {
        transport: TransportKind::Wsl,
        command: validated.program.command.clone(),
        args: full_args,
        env,
        env_overrides,
    })
}

/// POSIX single-quoting matching `quotePosix` in `src/agent-host/quote.ts`.
pub(crate) fn quote_posix(arg: &str) -> String {
    let mut chars = arg.chars();
    let is_safe = match chars.next() {
        Some(first)
            if first.is_ascii_alphanumeric()
                || matches!(first, '_' | '-' | '+' | '.' | ',' | '/' | ':' | '@' | '%') =>
        {
            chars.all(|ch| {
                ch.is_ascii_alphanumeric()
                    || matches!(
                        ch,
                        '_' | '-' | '+' | '=' | '.' | ',' | '/' | ':' | '@' | '%'
                    )
            })
        }
        _ => false,
    };
    if is_safe {
        return arg.to_owned();
    }
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

pub(crate) fn decode_canonical_x25519_key(text: &str) -> Option<[u8; 32]> {
    let bytes = STANDARD.decode(text).ok()?;
    if bytes.len() != 32 || STANDARD.encode(&bytes) != text {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

pub(crate) fn validate_device(device: &SshDevice) -> Result<(), ChannelError> {
    if decode_canonical_x25519_key(&device.public_key).is_none() {
        return Err(ChannelError::InvalidRequest("invalid_device_public_key"));
    }
    for field in [&device.name, &device.kind, &device.platform, &device.model] {
        if field.trim().is_empty() || !is_safe_string(field, MAX_HOST_INFO_TEXT_CHARS) {
            return Err(ChannelError::InvalidRequest("invalid_device_field"));
        }
    }
    Ok(())
}

/// Builds the remote `kettu ssh-setup` bootstrap script matching `setupScript` in
/// `src/remote-host/ssh.ts`.
pub(crate) fn setup_script(device: Option<&SshDevice>) -> Result<String, ChannelError> {
    let payload = match device {
        Some(dev) => {
            validate_device(dev)?;
            json!({
                "device": {
                    "publicKey": dev.public_key,
                    "name": dev.name,
                    "kind": dev.kind,
                    "platform": dev.platform,
                    "model": dev.model,
                }
            })
        }
        None => json!({}),
    };
    let request = quote_posix(&payload.to_string());
    Ok([
        format!(
            "printf '{SSH_MARK} system %s %s\\n' \"$(uname -s 2>/dev/null)\" \"$(uname -m 2>/dev/null)\""
        ),
        "kettu=$HOME/.local/bin/kettu-remote".to_owned(),
        "[ -x \"$kettu\" ] || kettu=$(command -v kettu-remote 2>/dev/null) || kettu=''".to_owned(),
        "if [ -n \"$kettu\" ]; then".to_owned(),
        format!(
            "  printf '{SSH_MARK} version %s\\n' \"$(\"$kettu\" --version 2>/dev/null | head -n 1)\""
        ),
        format!("  if host=$(\"$kettu\" ssh-setup {request}); then"),
        format!("    printf '{SSH_MARK} host %s\\n' \"$host\""),
        "    case $host in".to_owned(),
        "      *',\"service\":true}'* | *',\"service\":false}'*) ;;".to_owned(),
        "      *)".to_owned(),
        "        daemon_status=$(\"$kettu\" status 2>/dev/null | sed -n '1p')".to_owned(),
        "        case $daemon_status in".to_owned(),
        format!("          *' is running as a service'*) printf '{SSH_MARK} service 1\\n' ;;"),
        format!("          *' is running in the foreground'*) printf '{SSH_MARK} service 0\\n' ;;"),
        "        esac".to_owned(),
        "        ;;".to_owned(),
        "    esac".to_owned(),
        "  else".to_owned(),
        format!("    printf '{SSH_MARK} exit %s\\n' \"$?\""),
        "  fi".to_owned(),
        "fi".to_owned(),
        String::new(),
    ]
    .join("\n"))
}

/// Builds the WSL setup script matching `wslSetupScript` in `src/remote-host/wsl.ts`.
pub(crate) fn wsl_setup_script(device: Option<&SshDevice>) -> Result<String, ChannelError> {
    let base = setup_script(device)?;
    Ok([
        "cd \"$HOME\" 2>/dev/null || true".to_owned(),
        format!(
            "if [ -d /run/systemd/system ]; then printf '{WSL_MARK} systemd 1\\n'; else printf '{WSL_MARK} systemd 0\\n'; fi"
        ),
        base,
    ]
    .join("\n"))
}

fn semver_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]*)?$").expect("valid semver regex")
    })
}

fn parse_host_info(text: &str) -> Option<DaemonHostInfo> {
    let value: Value = serde_json::from_str(text).ok()?;
    let obj = value.as_object()?;

    let field = |key: &str| -> Option<String> {
        let s = obj.get(key)?.as_str()?;
        if s.is_empty()
            || utf16_len(s) > MAX_HOST_INFO_TEXT_CHARS
            || s.chars().any(char::is_control)
        {
            return None;
        }
        Some(s.to_owned())
    };

    let public_key = field("publicKey")?;
    let key_bytes = decode_canonical_x25519_key(&public_key)?;
    let host_id = sha256_hex(&key_bytes)[..32].to_owned();
    let name = field("name")?;
    let platform = field("platform")?;
    let version = field("version")?;

    let port_u64 = obj.get("port")?.as_u64()?;
    let port = u16::try_from(port_u64).ok().filter(|&p| p >= 1)?;
    let service = obj.get("service").and_then(Value::as_bool);

    Some(DaemonHostInfo {
        host_id,
        public_key,
        name,
        platform,
        version,
        port,
        service,
    })
}

/// Parses `setup_script` stdout matching `parseSetupReport` in `src/remote-host/ssh.ts`.
pub(crate) fn parse_setup_report(stdout: &str) -> DaemonBootstrap {
    let mut report = DaemonBootstrap {
        system: None,
        version: None,
        host: None,
        service: None,
        systemd: None,
        failed_exit: None,
    };
    let prefix = format!("{SSH_MARK} ");
    for raw_line in stdout.replace('\r', "").split('\n') {
        let Some(rest) = raw_line.strip_prefix(&prefix) else {
            continue;
        };
        let mut parts = rest.split(' ');
        let field = parts.next().unwrap_or("");
        let tail_parts: Vec<&str> = parts.collect();
        let value = tail_parts.join(" ");
        let trimmed = value.trim();
        match field {
            "system" => {
                let os = tail_parts.first().copied().unwrap_or("").to_owned();
                let arch = tail_parts.get(1).copied().unwrap_or("").to_owned();
                report.system = Some(RemoteSystem { os, arch });
            }
            "version" => {
                report.version = semver_re().is_match(trimmed).then(|| trimmed.to_owned());
            }
            "host" => {
                report.host = parse_host_info(trimmed);
                if let Some(svc) = report.host.as_ref().and_then(|h| h.service) {
                    report.service = Some(svc);
                }
            }
            "service" if report.service.is_none() => {
                if trimmed == "1" {
                    report.service = Some(true);
                } else if trimmed == "0" {
                    report.service = Some(false);
                }
            }
            "exit" => {
                if let Ok(code) = trimmed.parse::<i32>() {
                    report.failed_exit = Some(code);
                }
            }
            _ => {}
        }
    }
    report
}

/// Parses `wsl_setup_script` stdout matching `parseWslSetupReport` in `src/remote-host/wsl.ts`.
pub(crate) fn parse_wsl_setup_report(stdout: &str) -> DaemonBootstrap {
    let mut report = parse_setup_report(stdout);
    let prefix = format!("{WSL_MARK} ");
    for raw_line in stdout.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix(&prefix) else {
            continue;
        };
        let mut parts = rest.split(' ');
        let field = parts.next().unwrap_or("");
        let value = parts.next().unwrap_or("").trim();
        if field == "systemd" {
            if value == "1" {
                report.systemd = Some(true);
            } else if value == "0" {
                report.systemd = Some(false);
            }
        }
    }
    report
}

/// Classifies OpenSSH stderr diagnostics matching `sshProblem` in `src/remote-host/ssh.ts`.
pub(crate) fn classify_ssh_problem(stderr: &str) -> Option<SshProblem> {
    static HOST_CHANGED: OnceLock<Regex> = OnceLock::new();
    static HOST_UNKNOWN: OnceLock<Regex> = OnceLock::new();
    static FORWARDING: OnceLock<Regex> = OnceLock::new();
    static REFUSED: OnceLock<Regex> = OnceLock::new();
    static AUTH: OnceLock<Regex> = OnceLock::new();
    static UNREACHABLE: OnceLock<Regex> = OnceLock::new();

    if stderr.is_empty() {
        return None;
    }
    if HOST_CHANGED
        .get_or_init(|| {
            Regex::new(r"(?i)REMOTE HOST IDENTIFICATION HAS CHANGED|host key for .+ has changed")
                .expect("valid host_changed regex")
        })
        .is_match(stderr)
    {
        return Some(SshProblem::HostChanged);
    }
    if HOST_UNKNOWN
        .get_or_init(|| {
            Regex::new(r"(?i)Host key verification failed|No \S+ host key is known for")
                .expect("valid host_unknown regex")
        })
        .is_match(stderr)
    {
        return Some(SshProblem::HostUnknown);
    }
    if FORWARDING
        .get_or_init(|| {
            Regex::new(r"(?i)administratively prohibited").expect("valid forwarding regex")
        })
        .is_match(stderr)
    {
        return Some(SshProblem::Forwarding);
    }
    if REFUSED
        .get_or_init(|| {
            Regex::new(r"(?i)open failed|stdio forwarding failed").expect("valid refused regex")
        })
        .is_match(stderr)
    {
        return Some(SshProblem::Refused);
    }
    if AUTH
        .get_or_init(|| {
            Regex::new(
                r"(?i)Permission denied|Too many authentication failures|No more authentication methods",
            )
            .expect("valid auth regex")
        })
        .is_match(stderr)
    {
        return Some(SshProblem::Auth);
    }
    if UNREACHABLE
        .get_or_init(|| {
            Regex::new(concat!(
                r"(?i)Could not resolve hostname|Temporary failure in name resolution|",
                r"Name or service not known|nodename nor servname provided|connect to host|",
                r"Connection refused|timed out|No route to host|Network is unreachable|",
                r"Connection closed by|Connection reset|kex_exchange_identification|",
                r"ssh_exchange_identification|banner exchange"
            ))
            .expect("valid unreachable regex")
        })
        .is_match(stderr)
    {
        return Some(SshProblem::Unreachable);
    }
    None
}

/// Classifies WSL stderr/stdout diagnostics matching `classify_wsl_problem_inner`.
pub(crate) fn classify_wsl_problem(output: &str) -> Option<WslProblem> {
    if output.is_empty() {
        return None;
    }
    let lower = output.to_lowercase();
    if lower.contains("wsl_e_distro_not_found")
        || lower.contains("0x8004032d")
        || lower.contains("no distribution with the supplied name")
        || output.contains("没有具有所提供名称的分发")
    {
        return Some(WslProblem::NotFound);
    }
    if lower.contains("wslregisterdistribution")
        || lower.contains("0x80070490")
        || lower.contains("create a default unix user")
        || lower.contains("enter new unix username")
        || lower.contains("installing, this may take a few minutes")
    {
        return Some(WslProblem::Uninitialized);
    }
    if lower.contains("cannot reach 127.0.0.1:") || lower.contains("econnrefused") {
        return Some(WslProblem::Refused);
    }
    None
}

/// Sanitizes raw diagnostics (redacting private keys and inline secrets) and keeps the
/// trailing `max_lines` non-empty lines capped at `MAX_FAILURE_DETAIL`.
pub(crate) fn sanitize_channel_detail(raw: &str, max_lines: usize) -> String {
    let redacted = sanitize_ssh_raw_error(raw);
    if redacted.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = redacted
        .split('\n')
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let start = lines.len().saturating_sub(max_lines);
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
