//! Request validation, permission/generation fencing, native `hosts.wslDistros` and
//! `hosts.sshConfig` discovery, and fail-closed cold boundaries for local SSH
//! mutations and remote transport services (`ssh`, `hosts`, `tunnels`, `remote`).
//!
//! Aligned with:
//! - `native/desktop/preview/live-ssh.ts`
//! - `native/desktop/preview/live-ssh-hosts.ts`
//! - `native/desktop/preview/live-host-ssh.ts`
//! - `native/desktop/preview/live-host-wsl.ts`
//! - `native/desktop/preview/live-host-files.ts`
//! - `native/desktop/preview/live-host-transfer.ts`
//! - `native/desktop/preview/live-hosts.ts`
//! - `native/desktop/preview/live-remote-tunnels.ts`
//! - `native/desktop/preview/live-remote-workspace.ts`
//! - `src/host-services/wsl-distros.ts`
//! - `src/host-services/ssh-config.ts`
//! - `src/remote-host/hosts.ts`
//!
//! Never opens outbound SSH/network connections, never deploys daemons, never binds local TCP
//! ports, never reads private key files, and fails closed with precise domain errors before any
//! side effect whenever a live hub connection is required.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use crate::transport::ssh::{build_std_ssh_command, format_spawn_error};
use crate::transport::transfer::{check_transfer_size, sha256_hex, validate_transfer_filename};

use super::config::{
    ResolveFailure, ResolvedSshConfig, SshConfigEnv, is_blocked_executable_path, is_git_host,
    is_local_absolute_config_path, read_config_aliases_with_source, resolve_ssh_config_alias,
};
use super::probe::{BufferedCommandResult, CommandRunner};
use super::vault::{
    is_safe_string, is_ssh_agent_socket_path, is_symlink_or_reparse, is_valid_host_key_digest,
    is_valid_ssh_host, is_valid_ssh_port, is_valid_ssh_username, json_i64_opt,
    normalize_ssh_agent_socket_path, read_checked_file, utf16_len,
};
use super::wsl::{
    ChildTreeGuard, KnownWslHost, list_wsl_distros_system, parse_wsl_distro_name,
    read_bounded_stream, sanitize_wire_detail, sanitize_wire_line,
};

const INVALID_REQUEST: &str = "invalid_request";
const UNEXPECTED_FIELD: &str = "unexpected_field";
const UNSUPPORTED_OP: &str = "unsupported_op";
const UNSUPPORTED_VERSION: &str = "unsupported_version";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const TEXT_TOO_LONG: &str = "text_too_long";
const AGENT_UNAVAILABLE: &str = "agent_unavailable";
const NOT_FOUND: &str = "not_found";
const SESSION_CLOSED: &str = "session_closed";
const REQUEST_FAILED: &str = "request_failed";

const MAX_ID_CHARS: usize = 128;
const MAX_TARGET_CHARS: usize = 256;
const MAX_SSH_TARGET_CHARS: usize = 255;
const MAX_REQUEST_BYTES: usize = 7 * 1024 * 1024;
const MAX_SIGN_IN_PROMPTS: usize = 10;
const MAX_SIGN_IN_ANSWER_BYTES: usize = 1_000;
const MAX_HOSTS_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_STORED_HOSTS: usize = 100;
const MAX_SSH_CONFIG_HOSTS: usize = 200;
const MAX_WIRE_CONFIG_HOSTS: usize = 500;
const MAX_CONFIG_FIELD_CHARS: usize = 256;
const MAX_CONFIG_PATH_CHARS: usize = 512;
const SSH_RESOLVE_CONCURRENCY: usize = 4;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

const ALLOWED_REMOTE_OPS: &[&str] = &[
    "visibility",
    "addproject",
    "checkagent",
    "open",
    "detach",
    "retry",
    "create",
    "prompt",
    "choose",
    "cancel",
    "page",
    "queue",
    "unqueue",
    "sendnow",
    "resume",
    "context",
    "requests",
    "threadmedia",
    "sideask",
    "sidestop",
    "sideunqueue",
    "sideclear",
    "service",
];

// Aligned with `ALLOWED_REMOTE_SERVICES` in `native/desktop/preview/live-protocol.ts`.
// Desktop-local services (`hosts`, `hosting`, `tunnels`, `remote`, `rd`, `ssh`, `sharing`,
// `devices`, `account`, `settings`, `drafts`, `linkpreview`) are strictly excluded.
const ALLOWED_REMOTE_SERVICES: &[&str] = &[
    "access",
    "admin",
    "artifacts",
    "attachments",
    "board",
    "bots",
    "commands",
    "computer",
    "files",
    "git",
    "handoff",
    "inbox",
    "insights",
    "market",
    "memory",
    "migration",
    "options",
    "projects",
    "providerBridge",
    "providers",
    "queueundo",
    "recovery",
    "reminders",
    "review",
    "rewind",
    "roles",
    "routines",
    "search",
    "sessions",
    "sideagents",
    "tasks",
    "terminal",
    "turnundo",
    "usage",
    "workflows",
    "worktrees",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KnownHostEntry {
    pub(crate) id: String,
    pub(crate) wsl_distro: Option<String>,
    pub(crate) ssh_target: Option<String>,
    pub(crate) ssh_port: Option<u16>,
}

/// Validates live-runtime `ssh` service action envelopes (draft probes, interactive sign-in
/// prompts, SSH agent key listing, live leases, and port forwards).
pub(crate) fn validate_ssh_runtime_action(
    action: &str,
    body: &Map<String, Value>,
) -> Result<(), &'static str> {
    match action {
        "probeDraft" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "requestId",
                    "host",
                    "port",
                    "username",
                    "jumpServerId",
                    "login",
                    "trustedKey",
                    "signIn",
                ],
            )?;
            require_trimmed_non_empty_safe_str(body.get("requestId"), MAX_ID_CHARS)?;
            if !body
                .get("host")
                .and_then(Value::as_str)
                .is_some_and(|h| is_valid_ssh_host(h.trim()))
            {
                return Err(INVALID_REQUEST);
            }
            if !body
                .get("username")
                .and_then(Value::as_str)
                .is_some_and(|u| is_valid_ssh_username(u.trim()))
            {
                return Err(INVALID_REQUEST);
            }
            if let Some(port_val) = body.get("port") {
                let port = json_i64_opt(Some(port_val)).ok_or(INVALID_REQUEST)?;
                if !is_valid_ssh_port(port) {
                    return Err(INVALID_REQUEST);
                }
            }
            if let Some(jump) = body.get("jumpServerId") {
                require_trimmed_non_empty_safe_str(Some(jump), MAX_ID_CHARS)?;
            }
            if let Some(sign_in) = body.get("signIn")
                && !sign_in.is_boolean()
            {
                return Err(INVALID_REQUEST);
            }
            if let Some(tk_val) = body.get("trustedKey") {
                let tk = tk_val.as_object().ok_or(INVALID_REQUEST)?;
                // `live-ssh.ts` maps extra keys inside `trustedKey` to `invalid_request`.
                if tk
                    .keys()
                    .any(|key| !matches!(key.as_str(), "algorithm" | "fingerprint"))
                {
                    return Err(INVALID_REQUEST);
                }
                let algo = tk
                    .get("algorithm")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                let fp = tk
                    .get("fingerprint")
                    .and_then(Value::as_str)
                    .ok_or(INVALID_REQUEST)?;
                if !is_valid_host_key_digest(algo, fp) {
                    return Err(INVALID_REQUEST);
                }
            }
            if !body.get("login").is_some_and(Value::is_object) {
                return Err(INVALID_REQUEST);
            }
            Ok(())
        }
        "cancelDraftProbe" => {
            check_allowed_keys(body, &["action", "requestId"])?;
            require_trimmed_non_empty_safe_str(body.get("requestId"), MAX_ID_CHARS)?;
            Ok(())
        }
        "claimSignIn" => {
            check_allowed_keys(body, &["action", "askId"])?;
            require_trimmed_non_empty_safe_str(body.get("askId"), MAX_ID_CHARS)?;
            Ok(())
        }
        "answerSignIn" => {
            check_allowed_keys(body, &["action", "askId", "round", "answers"])?;
            require_trimmed_non_empty_safe_str(body.get("askId"), MAX_ID_CHARS)?;
            require_positive_safe_int(body.get("round"))?;
            match body.get("answers") {
                Some(Value::Null) => {}
                Some(Value::Array(items)) if items.len() <= MAX_SIGN_IN_PROMPTS => {
                    for item in items {
                        let s = item.as_str().ok_or(INVALID_REQUEST)?;
                        if s.len() > MAX_SIGN_IN_ANSWER_BYTES
                            || utf16_len(s) > MAX_SIGN_IN_ANSWER_BYTES
                            || s.chars().any(char::is_control)
                        {
                            return Err(INVALID_REQUEST);
                        }
                    }
                }
                _ => return Err(INVALID_REQUEST),
            }
            Ok(())
        }
        "listAgentKeys" => {
            check_allowed_keys(body, &["action", "agentProvider", "agentSocketPath"])?;
            let provider = match body.get("agentProvider") {
                None => "system",
                Some(Value::String(s))
                    if matches!(s.as_str(), "1password" | "system" | "custom") =>
                {
                    s.as_str()
                }
                _ => return Err(INVALID_REQUEST),
            };
            let normalized_socket = match body.get("agentSocketPath") {
                None => String::new(),
                Some(Value::String(s)) if is_safe_string(s, 4096) => {
                    normalize_ssh_agent_socket_path(s)
                }
                _ => return Err(INVALID_REQUEST),
            };
            if !normalized_socket.is_empty()
                && (provider == "system" || !is_ssh_agent_socket_path(&normalized_socket))
            {
                return Err(INVALID_REQUEST);
            }
            if provider == "custom" && normalized_socket.is_empty() {
                return Err(INVALID_REQUEST);
            }
            Ok(())
        }
        "revokeLease" => {
            check_allowed_keys(body, &["action", "leaseId", "sessionId", "serverId", "all"])?;
            let all = body.get("all").and_then(Value::as_bool) == Some(true);
            if !all {
                require_trimmed_non_empty_safe_str(body.get("leaseId"), MAX_ID_CHARS)?;
            }
            Ok(())
        }
        "stopForward" => {
            check_allowed_keys(body, &["action", "id", "sessionId", "all"])?;
            let all = body.get("all").and_then(Value::as_bool) == Some(true);
            let has_id = body
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| is_safe_string(s, MAX_ID_CHARS) && !s.trim().is_empty());
            let has_session = body
                .get("sessionId")
                .and_then(Value::as_str)
                .is_some_and(|s| is_safe_string(s, MAX_ID_CHARS) && !s.trim().is_empty());
            if !all && !has_id && !has_session {
                return Err(INVALID_REQUEST);
            }
            Ok(())
        }
        _ => Err(INVALID_REQUEST),
    }
}

/// Validates stateless `tunnels` service requests (`live-remote-tunnels.ts`) and reports
/// `agent_unavailable` when no live hub connection is active.
pub(crate) fn handle_tunnels(data: &Value) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or(INVALID_REQUEST)?;
    if let Some(action) = body.get("action")
        && !matches!(action.as_str(), Some("hostTunnels" | "tunnels"))
    {
        return Err(INVALID_REQUEST);
    }
    validate_tunnel_fields(body, false)?;
    Err(AGENT_UNAVAILABLE)
}

fn validate_tunnel_fields(
    body: &Map<String, Value>,
    from_workspace: bool,
) -> Result<(), &'static str> {
    if from_workspace {
        if body.contains_key("hostId") {
            return Err(UNEXPECTED_FIELD);
        }
        parse_workspace_identifier(body.get("workspaceId"))?;
    } else {
        parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
    }
    require_positive_safe_int(body.get("generation"))?;
    let op = body
        .get("op")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    let id_key = if from_workspace {
        "workspaceId"
    } else {
        "hostId"
    };
    match op {
        "status" | "refreshPorts" => {
            check_allowed_keys(body, &["action", id_key, "generation", "op"])?;
        }
        "openTunnel" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    id_key,
                    "generation",
                    "op",
                    "target",
                    "remotePort",
                    "remoteHost",
                    "localPort",
                ],
            )?;
            if let Some(target) = body.get("target") {
                if body.contains_key("remotePort") || body.contains_key("remoteHost") {
                    return Err(INVALID_REQUEST);
                }
                let s = target.as_str().ok_or(INVALID_REQUEST)?;
                if utf16_len(s) > MAX_TARGET_CHARS || s.chars().any(char::is_control) {
                    return Err(INVALID_REQUEST);
                }
            } else {
                let port = json_i64_opt(body.get("remotePort")).ok_or(INVALID_REQUEST)?;
                if !(1..=65_535).contains(&port) {
                    return Err(INVALID_REQUEST);
                }
                if let Some(host) = body.get("remoteHost") {
                    let s = host.as_str().ok_or(INVALID_REQUEST)?;
                    if s.is_empty()
                        || utf16_len(s) > MAX_TARGET_CHARS
                        || s.chars().any(char::is_control)
                    {
                        return Err(INVALID_REQUEST);
                    }
                }
            }
            if let Some(local_port) = body.get("localPort") {
                let port = json_i64_opt(Some(local_port)).ok_or(INVALID_REQUEST)?;
                if !(0..=65_535).contains(&port) {
                    return Err(INVALID_REQUEST);
                }
            }
        }
        "closeTunnel" => {
            check_allowed_keys(body, &["action", id_key, "generation", "op", "tunnelId"])?;
            parse_strict_id(body.get("tunnelId"), MAX_ID_CHARS)?;
        }
        "setToggle" => {
            check_allowed_keys(
                body,
                &["action", id_key, "generation", "op", "field", "value"],
            )?;
            if !matches!(
                body.get("field").and_then(Value::as_str),
                Some("allowUserForwards" | "allowLanForwards")
            ) {
                return Err(INVALID_REQUEST);
            }
            if body.get("value").and_then(Value::as_bool).is_none() {
                return Err(INVALID_REQUEST);
            }
        }
        "disconnectAll" => {
            check_allowed_keys(body, &["action", id_key, "generation", "op", "confirmed"])?;
            if body.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
        }
        _ => return Err(INVALID_REQUEST),
    }
    Ok(())
}

/// Handles cold `remote` workspace requests (`live-remote-workspace.ts`) with strict generation
/// and remote-service allowlist enforcement.
///
/// When cold (no remote workspace slot exists), `close` and `loadUnwatch` return their exact
/// closed-slot wire responses, `open` returns `not_found`, and workspace commands return
/// `session_closed` after strict envelope validation.
pub(crate) fn handle_remote(data: &Value) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    match action {
        "open" => {
            check_allowed_keys(body, &["action", "hostId", "generation"])?;
            parse_workspace_identifier(body.get("hostId"))?;
            require_positive_safe_int(body.get("generation"))?;
            Err(NOT_FOUND)
        }
        "send" => {
            check_allowed_keys(body, &["action", "workspaceId", "generation", "request"])?;
            parse_workspace_identifier(body.get("workspaceId"))?;
            require_positive_safe_int(body.get("generation"))?;
            validate_remote_command(body.get("request").ok_or(INVALID_REQUEST)?)?;
            Err(SESSION_CLOSED)
        }
        "close" => {
            check_allowed_keys(body, &["action", "workspaceId", "generation"])?;
            parse_workspace_identifier(body.get("workspaceId"))?;
            require_positive_safe_int(body.get("generation"))?;
            // Cold mode holds zero open remote workspaces; matches RemoteWorkspaceService.handleClose.
            Ok(json!({ "action": "close", "closed": false }))
        }
        "loadWatch" => {
            check_allowed_keys(body, &["action", "workspaceId", "generation"])?;
            parse_workspace_identifier(body.get("workspaceId"))?;
            require_positive_safe_int(body.get("generation"))?;
            Err(SESSION_CLOSED)
        }
        "loadUnwatch" => {
            check_allowed_keys(body, &["action", "workspaceId", "generation"])?;
            parse_workspace_identifier(body.get("workspaceId"))?;
            require_positive_safe_int(body.get("generation"))?;
            // Cold mode holds zero open remote workspaces; matches RemoteWorkspaceService.handleLoadUnwatch.
            Ok(json!({ "action": "loadUnwatch", "ok": false }))
        }
        "tunnels" => {
            validate_tunnel_fields(body, true)?;
            Err(SESSION_CLOSED)
        }
        _ => Err(UNSUPPORTED_OP),
    }
}

fn validate_remote_command(raw: &Value) -> Result<(), &'static str> {
    let obj = raw.as_object().ok_or(INVALID_REQUEST)?;
    if json_i64_opt(obj.get("v")) != Some(1) {
        return Err(UNSUPPORTED_VERSION);
    }
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !ALLOWED_REMOTE_OPS.contains(&op) {
        return Err(UNSUPPORTED_OP);
    }
    if op == "service" {
        let svc = obj
            .get("service")
            .and_then(Value::as_str)
            .ok_or(OPERATION_RESTRICTED)?;
        if !ALLOWED_REMOTE_SERVICES.contains(&svc) {
            return Err(OPERATION_RESTRICTED);
        }
    }
    let serialized = serde_json::to_vec(raw).map_err(|_| INVALID_REQUEST)?;
    if serialized.len() > MAX_REQUEST_BYTES {
        return Err(TEXT_TOO_LONG);
    }
    Ok(())
}

/// Handles `hosts` service requests with profile-scoped `<profile>/remote/hosts.json` lookup.
///
/// Serves `wslDistros` and `sshConfig` natively while keeping stateless live-hub actions strictly
/// validated and returning precise domain errors before any side effect.
pub(crate) fn handle_hosts_for_profile(
    profile: &Path,
    data: &Value,
) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    match action {
        "wslDistros" => {
            check_allowed_keys(body, &["action"])?;
            list_wsl_distros_for_profile(profile, None)
        }
        "sshConfig" => {
            check_allowed_keys(body, &["action"])?;
            list_ssh_config_for_profile(profile, None)
        }
        _ => handle_hosts(data),
    }
}

/// Discovers local Windows WSL distributions for `hosts.wslDistros`, annotating already-added
/// hosts from `<profile>/remote/hosts.json`.
pub(crate) fn list_wsl_distros_for_profile(
    profile: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    if !cfg!(windows) {
        return Ok(json!({
            "action": "wslDistros",
            "distros": {
                "state": "failed",
                "reason": "unsupported_platform"
            }
        }));
    }
    let known = read_known_hosts_for_profile(profile)?;
    let known_wsl: Vec<KnownWslHost> = known
        .into_iter()
        .filter_map(|entry| {
            entry.wsl_distro.map(|distro| KnownWslHost {
                id: entry.id,
                distro,
            })
        })
        .collect();
    Ok(list_wsl_distros_system(&known_wsl, cancel))
}

/// Lists resolved `~/.ssh/config` hosts for `hosts.sshConfig`, annotating already-added hosts
/// from `<profile>/remote/hosts.json`.
pub(crate) fn list_ssh_config_for_profile(
    profile: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    let known = read_known_hosts_for_profile(profile)?;
    let env = match SshConfigEnv::system() {
        Ok(env) => env,
        Err(_) => {
            return Ok(project_ssh_config_unreadable(
                "~/.ssh/config",
                "request_failed",
            ));
        }
    };
    let runner = JobSafeSshRunner { cancel };
    Ok(list_ssh_config_hosts(&env, &known, &runner, cancel))
}

/// Validates `hosts` service requests (`live-hosts.ts`, `live-ssh-hosts.ts`, `live-host-ssh.ts`,
/// `live-host-wsl.ts`, `live-host-files.ts`, `live-host-transfer.ts`) when no profile path is
/// supplied by the caller.
///
/// Prefer [`handle_hosts_for_profile`] when the profile directory is available so `wslDistros`
/// and `sshConfig` run natively with `<profile>/remote/hosts.json` `hostId` annotations.
pub(crate) fn handle_hosts(data: &Value) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;

    match action {
        "hostFiles" => {
            validate_host_files_request(body)?;
            Err(OPERATION_RESTRICTED)
        }
        "setSshPolicy" => {
            for key in body.keys() {
                if !matches!(key.as_str(), "action" | "hostId" | "policy") {
                    return Err(INVALID_REQUEST);
                }
            }
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            validate_ssh_policy(body.get("policy"))?;
            Err(UNSUPPORTED_OP)
        }
        "sshRunningWork" => {
            for key in body.keys() {
                if !matches!(key.as_str(), "action" | "hostId") {
                    return Err(INVALID_REQUEST);
                }
            }
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            Err(UNSUPPORTED_OP)
        }
        "wslDistros" => {
            check_allowed_keys(body, &["action"])?;
            if !cfg!(windows) {
                return Ok(json!({
                    "action": "wslDistros",
                    "distros": {
                        "state": "failed",
                        "reason": "unsupported_platform"
                    }
                }));
            }
            // Without a profile path we cannot inspect `<profile>/remote/hosts.json` for `hostId`.
            Err(OPERATION_RESTRICTED)
        }
        "sshConfig" => {
            check_allowed_keys(body, &["action"])?;
            // Without a profile path we cannot inspect `<profile>/remote/hosts.json` for `hostId`.
            Err(OPERATION_RESTRICTED)
        }
        "addSsh" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "target",
                    "sshPort",
                    "identityFile",
                    "confirmedDeploy",
                ],
            )?;
            if body.get("confirmedDeploy").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            Err(UNSUPPORTED_OP)
        }
        "changeSsh" => {
            check_allowed_keys(
                body,
                &["action", "hostId", "target", "sshPort", "identityFile"],
            )?;
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            Err(UNSUPPORTED_OP)
        }
        "uninstallSsh" => {
            check_allowed_keys(body, &["action", "hostId", "confirmed", "data"])?;
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            if body.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err(INVALID_REQUEST);
            }
            if let Some(flag) = body.get("data")
                && !flag.is_boolean()
            {
                return Err(INVALID_REQUEST);
            }
            Err(UNSUPPORTED_OP)
        }
        "list" | "refresh" => {
            check_allowed_keys(body, &["action"])?;
            Err(UNSUPPORTED_OP)
        }
        "hostSettings" => {
            check_allowed_keys(body, &["action", "hostId", "section", "edit"])?;
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            Err(UNSUPPORTED_OP)
        }
        "pair"
        | "updateRelay"
        | "cancelPairing"
        | "dismissPairing"
        | "reconnect"
        | "disconnect"
        | "rename"
        | "renameDevice"
        | "remove"
        | "hostAddresses"
        | "hostRoute"
        | "relayPreference"
        | "measureNodes"
        | "sshAutoUpdate"
        | "enableRelay"
        | "refreshRelay"
        | "disableRelay"
        | "pairRelay"
        | "pairRelayAll"
        | "matchPairing"
        | "matchPairingAll"
        | "cancelPairingAll"
        | "dismissPairingAll"
        | "addWsl"
        | "cancelWslAdd"
        | "dismissWslAdd"
        | "wakeWsl"
        | "disconnectWsl"
        | "setWslStartup"
        | "uninstallWsl"
        | "remoteDevices"
        | "remoteDeviceActivity"
        | "remoteRenameDevice"
        | "remoteRemoveDevice"
        | "remotePairStart"
        | "remotePairAnswer"
        | "remotePairClose"
        | "remotePairShortCode"
        | "fleetTopology"
        | "fleetUpdates"
        | "workspacePage" => Err(UNSUPPORTED_OP),
        _ => Err(INVALID_REQUEST),
    }
}

/// Reads active (non-removed) known hosts from `<profile>/remote/hosts.json` for `hostId`
/// annotations, failing closed on corrupt/newer files or symlink/hardlink attacks.
pub(crate) fn read_known_hosts_for_profile(
    profile: &Path,
) -> Result<Vec<KnownHostEntry>, &'static str> {
    if !profile.is_absolute() {
        return Err(OPERATION_RESTRICTED);
    }
    let remote_dir = profile.join("remote");
    match fs::symlink_metadata(&remote_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            return Err(OPERATION_RESTRICTED);
        }
        Err(_) => return Err(REQUEST_FAILED),
    }

    let hosts_path = remote_dir.join("hosts.json");
    let Some(bytes) = read_checked_file(&hosts_path, MAX_HOSTS_FILE_BYTES)? else {
        return Ok(Vec::new());
    };
    let doc: Value = serde_json::from_slice(&bytes).map_err(|_| REQUEST_FAILED)?;
    let obj = doc.as_object().ok_or(REQUEST_FAILED)?;
    match json_i64_opt(obj.get("version")) {
        Some(1) => {}
        Some(v) if v > 1 => return Err(UNSUPPORTED_VERSION),
        _ => return Err(REQUEST_FAILED),
    }
    let items = obj
        .get("hosts")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    if items.len() > MAX_STORED_HOSTS {
        return Err(REQUEST_FAILED);
    }

    let mut known = Vec::new();
    for item in items {
        let host = item.as_object().ok_or(REQUEST_FAILED)?;
        let Some(id) = host.get("id").and_then(Value::as_str) else {
            return Err(REQUEST_FAILED);
        };
        if !is_device_id(id) {
            return Err(REQUEST_FAILED);
        }
        let Some(pub_key_b64) = host.get("publicKey").and_then(Value::as_str) else {
            return Err(REQUEST_FAILED);
        };
        let Some(pub_key_bytes) = decode_canonical_x25519_key(pub_key_b64) else {
            return Err(REQUEST_FAILED);
        };
        // Match `HostStore.load`: drop entries whose `id` is not derived from their public key.
        if &sha256_hex(&pub_key_bytes)[..32] != id {
            continue;
        }
        if host.get("removed").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let wsl_distro = match host.get("wsl") {
            None => None,
            Some(Value::Object(wsl)) => {
                let raw = wsl
                    .get("distro")
                    .and_then(Value::as_str)
                    .ok_or(REQUEST_FAILED)?;
                let parsed = parse_wsl_distro_name(raw).ok_or(REQUEST_FAILED)?;
                if parsed != raw {
                    return Err(REQUEST_FAILED);
                }
                Some(parsed)
            }
            Some(_) => return Err(REQUEST_FAILED),
        };
        let (ssh_target, ssh_port) = match host.get("ssh") {
            None => (None, None),
            Some(Value::Object(ssh)) => {
                let raw = ssh
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or(REQUEST_FAILED)?;
                let checked = ssh_target_text(raw).ok_or(REQUEST_FAILED)?;
                if checked != raw {
                    return Err(REQUEST_FAILED);
                }
                let port = match ssh.get("sshPort") {
                    None => None,
                    Some(v) => {
                        let p = json_i64_opt(Some(v)).ok_or(REQUEST_FAILED)?;
                        if !(1..=65_535).contains(&p) {
                            return Err(REQUEST_FAILED);
                        }
                        Some(p as u16)
                    }
                };
                (Some(checked.to_owned()), port)
            }
            Some(_) => return Err(REQUEST_FAILED),
        };
        known.push(KnownHostEntry {
            id: id.to_owned(),
            wsl_distro,
            ssh_target,
            ssh_port,
        });
    }
    Ok(known)
}

fn is_device_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn decode_canonical_x25519_key(text: &str) -> Option<[u8; 32]> {
    let bytes = STANDARD.decode(text).ok()?;
    if bytes.len() != 32 || STANDARD.encode(&bytes) != text {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

/// Discovers and resolves `~/.ssh/config` hosts for `hosts.sshConfig` using existing
/// `ssh/config.rs` parsing and `ssh -G` resolution logic.
pub(crate) fn list_ssh_config_hosts(
    env: &SshConfigEnv,
    known: &[KnownHostEntry],
    runner: &dyn CommandRunner,
    cancel: Option<&AtomicBool>,
) -> Value {
    if is_cancelled(cancel) {
        return project_ssh_config_unreadable("~/.ssh/config", "request_failed");
    }
    let config_path_str = env.config_file.to_string_lossy();
    if !is_local_absolute_config_path(&config_path_str, env.windows)
        || is_blocked_executable_path(&config_path_str, env.windows)
    {
        return project_ssh_config_unreadable(&config_path_str, "unreadable");
    }

    let sources = match read_config_aliases_with_source(&env.config_file, env) {
        Ok(sources) => sources,
        Err(_) => {
            let detail = match fs::read_to_string(&env.config_file) {
                Err(err) => sanitized_config_read_error(&err),
                Ok(_) => "unreadable".to_owned(),
            };
            return project_ssh_config_unreadable(&config_path_str, &detail);
        }
    };

    let aliases: Vec<String> = sources
        .into_iter()
        .filter_map(|source| {
            (parse_ssh_target(&source.alias).as_deref() == Some(source.alias.as_str()))
                .then_some(source.alias)
        })
        .collect();
    if aliases.is_empty() {
        return json!({
            "action": "sshConfig",
            "config": {
                "state": "ok",
                "hosts": []
            }
        });
    }

    let resolved = resolve_aliases_bounded(&aliases, env, runner, cancel);
    if is_cancelled(cancel) {
        return project_ssh_config_unreadable("~/.ssh/config", "request_failed");
    }
    match resolved {
        ResolvedBatch::Missing => json!({
            "action": "sshConfig",
            "config": {
                "state": "failed",
                "reason": "ssh_missing"
            }
        }),
        ResolvedBatch::Ok(entries) => project_ssh_config_ok(&entries, known),
    }
}

enum ResolvedBatch {
    Missing,
    Ok(Vec<(String, ResolvedSshConfig)>),
}

fn resolve_aliases_bounded(
    aliases: &[String],
    env: &SshConfigEnv,
    runner: &dyn CommandRunner,
    cancel: Option<&AtomicBool>,
) -> ResolvedBatch {
    let workers = SSH_RESOLVE_CONCURRENCY.min(aliases.len()).max(1);
    let next_idx = AtomicUsize::new(0);
    let kept = AtomicUsize::new(0);
    let missing = AtomicBool::new(false);
    let slots: Mutex<Vec<Option<(String, ResolvedSshConfig)>>> =
        Mutex::new(vec![None; aliases.len()]);

    let run_worker = || loop {
        if missing.load(Ordering::Acquire)
            || is_cancelled(cancel)
            || kept.load(Ordering::Acquire) >= MAX_SSH_CONFIG_HOSTS
        {
            break;
        }
        let idx = next_idx.fetch_add(1, Ordering::AcqRel);
        if idx >= aliases.len() {
            break;
        }
        let alias = &aliases[idx];
        match resolve_ssh_config_alias(alias, env, runner) {
            Ok(config) => {
                if let Ok(mut guard) = slots.lock() {
                    guard[idx] = Some((alias.clone(), config));
                }
                kept.fetch_add(1, Ordering::AcqRel);
            }
            Err(ResolveFailure::Missing) => {
                missing.store(true, Ordering::Release);
                break;
            }
            Err(ResolveFailure::Failed) => {}
        }
    };

    if workers <= 1 {
        run_worker();
    } else {
        thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(run_worker);
            }
        });
    }

    if missing.load(Ordering::Acquire) {
        return ResolvedBatch::Missing;
    }
    let collected = slots
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .take(MAX_SSH_CONFIG_HOSTS)
        .collect();
    ResolvedBatch::Ok(collected)
}

fn project_ssh_config_ok(
    entries: &[(String, ResolvedSshConfig)],
    known: &[KnownHostEntry],
) -> Value {
    let mut hosts = Vec::new();
    let mut seen = HashSet::new();
    for (raw_alias, resolved) in entries.iter().take(MAX_WIRE_CONFIG_HOSTS) {
        if is_git_host(&resolved.hostname) {
            continue;
        }
        let Some(alias) = sanitize_wire_line(raw_alias, MAX_CONFIG_FIELD_CHARS) else {
            continue;
        };
        let Some(hostname) = sanitize_wire_line(&resolved.hostname, MAX_CONFIG_FIELD_CHARS) else {
            continue;
        };
        if !seen.insert(alias.clone()) {
            continue;
        }
        let user = sanitize_wire_line(&resolved.user, MAX_CONFIG_FIELD_CHARS);
        let port = if resolved.port >= 1 {
            resolved.port
        } else {
            22
        };
        let proxy_jump = resolved
            .proxy_jump
            .as_deref()
            .and_then(|pj| sanitize_wire_line(pj, MAX_CONFIG_FIELD_CHARS));
        let host_id = known
            .iter()
            .find(|k| k.ssh_target.as_deref() == Some(raw_alias.as_str()) && k.ssh_port.is_none())
            .and_then(|k| sanitize_wire_line(&k.id, MAX_CONFIG_FIELD_CHARS));

        let mut obj = Map::new();
        obj.insert("alias".to_owned(), Value::String(alias));
        obj.insert("user".to_owned(), user.map_or(Value::Null, Value::String));
        obj.insert("hostname".to_owned(), Value::String(hostname));
        obj.insert("port".to_owned(), Value::from(port));
        if let Some(pj) = proxy_jump {
            obj.insert("proxyJump".to_owned(), Value::String(pj));
        }
        if let Some(id) = host_id {
            obj.insert("hostId".to_owned(), Value::String(id));
        }
        hosts.push(Value::Object(obj));
    }
    json!({
        "action": "sshConfig",
        "config": {
            "state": "ok",
            "hosts": hosts
        }
    })
}

fn project_ssh_config_unreadable(path: &str, detail: &str) -> Value {
    let safe_path = sanitize_wire_line(path, MAX_CONFIG_PATH_CHARS)
        .unwrap_or_else(|| "~/.ssh/config".to_owned());
    let safe_detail = sanitize_wire_detail(detail).unwrap_or_else(|| "unreadable".to_owned());
    json!({
        "action": "sshConfig",
        "config": {
            "state": "failed",
            "reason": "unreadable",
            "path": safe_path,
            "detail": safe_detail
        }
    })
}

fn sanitized_config_read_error(err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        io::ErrorKind::InvalidData => "invalid UTF-8".to_owned(),
        _ => "unreadable".to_owned(),
    }
}

/// Bounded SSH subprocess runner with hidden Windows consoles, Job Object / process-group
/// tree cleanup, overflow termination, and cooperative cancellation.
struct JobSafeSshRunner<'a> {
    cancel: Option<&'a AtomicBool>,
}

impl CommandRunner for JobSafeSshRunner<'_> {
    fn run_buffered(
        &self,
        command: &str,
        args: &[String],
        timeout_ms: u64,
        max_stdout_bytes: usize,
        max_stderr_bytes: usize,
    ) -> BufferedCommandResult {
        if is_cancelled(self.cancel) {
            return BufferedCommandResult {
                stdout: Vec::new(),
                stderr: String::new(),
                code: None,
                timed_out: true,
                truncated: false,
                spawn_error_code: None,
                spawn_error_message: None,
            };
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

        let overflow = Arc::new(AtomicBool::new(false));
        let stdout_pipe = guard.take_stdout();
        let stderr_pipe = guard.take_stderr();
        let out_flag = Arc::clone(&overflow);
        let err_flag = Arc::clone(&overflow);
        let stdout_handle =
            thread::spawn(move || read_bounded_stream(stdout_pipe, max_stdout_bytes, out_flag));
        let stderr_handle =
            thread::spawn(move || read_bounded_stream(stderr_pipe, max_stderr_bytes, err_flag));

        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut timed_out = false;
        let exit_code = loop {
            if is_cancelled(self.cancel) {
                timed_out = true;
                guard.terminate_and_reap();
                break None;
            }
            if overflow.load(Ordering::Acquire) {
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

        BufferedCommandResult {
            stdout,
            stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
            code: exit_code,
            timed_out,
            truncated: stdout_trunc || stderr_trunc,
            spawn_error_code: None,
            spawn_error_message: None,
        }
    }
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
}

fn ssh_target_text(value: &str) -> Option<&str> {
    let target = value.trim();
    if target.is_empty() || utf16_len(target) > MAX_SSH_TARGET_CHARS || target.starts_with('-') {
        return None;
    }
    if target
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch as u32, 0x00..=0x1f | 0x7f))
    {
        return None;
    }
    Some(target)
}

/// Mirrors `parseSshTarget` in `src/shared/remote/hosts.ts`.
fn parse_ssh_target(value: &str) -> Option<String> {
    let target = ssh_target_text(value)?;
    if target.len() >= 6 && target.as_bytes()[..6].eq_ignore_ascii_case(b"ssh://") {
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
        // `parseSshTarget` rejects bracketed IPv6 targets that carry a `:port`.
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
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|port| port >= 1)
}

fn validate_ssh_policy(raw: Option<&Value>) -> Result<(), &'static str> {
    let policy = raw.and_then(Value::as_object).ok_or(INVALID_REQUEST)?;
    match policy.get("kind").and_then(Value::as_str) {
        Some("startup") => {
            check_allowed_keys(policy, &["kind", "startup"])?;
            if !matches!(
                policy.get("startup").and_then(Value::as_str),
                Some("on_launch" | "on_demand" | "manual")
            ) {
                return Err(INVALID_REQUEST);
            }
            Ok(())
        }
        Some("idle_timeout") => {
            check_allowed_keys(policy, &["kind", "minutes"])?;
            let minutes = json_i64_opt(policy.get("minutes")).ok_or(INVALID_REQUEST)?;
            if !(0..=1440).contains(&minutes) {
                return Err(INVALID_REQUEST);
            }
            Ok(())
        }
        _ => Err(INVALID_REQUEST),
    }
}

fn is_plain_host_files_id(value: Option<&Value>) -> bool {
    let Some(s) = value.and_then(Value::as_str) else {
        return false;
    };
    !s.is_empty()
        && s.len() <= 256
        && s.trim() == s
        && !s.chars().any(|ch| {
            ch.is_control()
                || matches!(
                    ch,
                    '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'
                )
        })
}

fn require_host_files_confirmed(body: &Map<String, Value>) -> Result<(), &'static str> {
    if body.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn validate_host_files_request(body: &Map<String, Value>) -> Result<(), &'static str> {
    if !is_plain_host_files_id(body.get("hostId")) {
        return Err(OPERATION_RESTRICTED);
    }
    require_positive_safe_int(body.get("generation"))?;
    require_positive_safe_int(body.get("page"))?;
    let op = body
        .get("op")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    match op {
        "dismiss" | "open" => {
            check_allowed_keys(body, &["action", "hostId", "generation", "page", "op"])
        }
        "list" => check_allowed_keys(
            body,
            &[
                "action",
                "hostId",
                "generation",
                "page",
                "op",
                "revision",
                "navigation",
                "index",
                "hidden",
            ],
        ),
        "inspect" => check_allowed_keys(
            body,
            &[
                "action",
                "hostId",
                "generation",
                "page",
                "op",
                "revision",
                "index",
            ],
        ),
        "save" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "hostId",
                    "generation",
                    "page",
                    "op",
                    "confirmed",
                    "revision",
                    "index",
                    "preview",
                    "text",
                ],
            )?;
            require_host_files_confirmed(body)
        }
        "mkdir" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "hostId",
                    "generation",
                    "page",
                    "op",
                    "confirmed",
                    "revision",
                    "name",
                ],
            )?;
            require_host_files_confirmed(body)
        }
        "rename" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "hostId",
                    "generation",
                    "page",
                    "op",
                    "confirmed",
                    "revision",
                    "index",
                    "name",
                ],
            )?;
            require_host_files_confirmed(body)
        }
        "trash" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "hostId",
                    "generation",
                    "page",
                    "op",
                    "confirmed",
                    "revision",
                    "index",
                ],
            )?;
            require_host_files_confirmed(body)
        }
        "prepare" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "hostId",
                    "generation",
                    "page",
                    "op",
                    "confirmed",
                    "name",
                    "bytes",
                    "revision",
                ],
            )?;
            require_host_files_confirmed(body)?;
            let name = body
                .get("name")
                .and_then(Value::as_str)
                .ok_or("invalid_path")?;
            validate_transfer_filename(name)?;
            let bytes = body.get("bytes").ok_or(INVALID_REQUEST)?;
            check_transfer_size(bytes)?;
            Ok(())
        }
        "download" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "hostId",
                    "generation",
                    "page",
                    "op",
                    "confirmed",
                    "revision",
                    "index",
                ],
            )?;
            require_host_files_confirmed(body)
        }
        "start" => {
            check_allowed_keys(
                body,
                &[
                    "action",
                    "hostId",
                    "generation",
                    "page",
                    "op",
                    "confirmed",
                    "ticket",
                ],
            )?;
            require_host_files_confirmed(body)
        }
        "status" | "release" => check_allowed_keys(
            body,
            &["action", "hostId", "generation", "page", "op", "ticket"],
        ),
        _ => Err(INVALID_REQUEST),
    }
}

fn check_allowed_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn require_trimmed_non_empty_safe_str<'a>(
    value: Option<&'a Value>,
    max_len: usize,
) -> Result<&'a str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    if !is_safe_string(s, max_len) || s.trim().is_empty() {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn parse_strict_id<'a>(value: Option<&'a Value>, max_len: usize) -> Result<&'a str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    if s.is_empty()
        || utf16_len(s) > max_len
        || s.trim() != s
        || s.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn parse_workspace_identifier<'a>(value: Option<&'a Value>) -> Result<&'a str, &'static str> {
    let s = parse_strict_id(value, MAX_ID_CHARS)?;
    if s.contains('*') {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn require_positive_safe_int(value: Option<&Value>) -> Result<i64, &'static str> {
    let n = json_i64_opt(value).ok_or(INVALID_REQUEST)?;
    if n < 1 {
        return Err(INVALID_REQUEST);
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::tempdir;

    struct MockSshRunner<F> {
        handler: F,
    }

    impl<F> CommandRunner for MockSshRunner<F>
    where
        F: Fn(&str, &[String]) -> BufferedCommandResult + Sync,
    {
        fn run_buffered(
            &self,
            command: &str,
            args: &[String],
            _timeout_ms: u64,
            _max_stdout_bytes: usize,
            _max_stderr_bytes: usize,
        ) -> BufferedCommandResult {
            (self.handler)(command, args)
        }
    }

    fn make_key_and_id(seed: u8) -> (String, String) {
        let key = [seed; 32];
        let b64 = STANDARD.encode(key);
        let id = sha256_hex(&key)[..32].to_owned();
        (b64, id)
    }

    fn ok_stdout(text: &str) -> BufferedCommandResult {
        BufferedCommandResult {
            stdout: text.as_bytes().to_vec(),
            stderr: String::new(),
            code: Some(0),
            timed_out: false,
            truncated: false,
            spawn_error_code: None,
            spawn_error_message: None,
        }
    }

    #[test]
    fn hosts_ssh_config_resolves_includes_filters_git_annotates_known_and_redacts() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let ssh_dir = home.join(".ssh");
        fs::create_dir_all(ssh_dir.join("conf.d")).unwrap();
        fs::write(
            ssh_dir.join("conf.d").join("extra.conf"),
            "Host prod-eu\n  HostName 10.0.0.24\n",
        )
        .unwrap();
        fs::write(
            ssh_dir.join("config"),
            [
                "Host build-box",
                "  HostName 10.0.0.12",
                "Host github.com",
                "  HostName github.com",
                "Host -oProxyCommand=evil",
                "Host broken",
                "Include conf.d/*.conf",
                "Host dev-port-mismatch",
                "Host removed-box",
                "Host secret-alias",
            ]
            .join("\n"),
        )
        .unwrap();

        let (key_a, id_a) = make_key_and_id(1);
        let (key_b, id_b) = make_key_and_id(2);
        let (key_c, id_c) = make_key_and_id(3);
        let profile = dir.path().join("profile");
        fs::create_dir_all(profile.join("remote")).unwrap();
        fs::write(
            profile.join("remote").join("hosts.json"),
            serde_json::to_string(&json!({
                "version": 1,
                "hosts": [
                    {
                        "id": id_a,
                        "publicKey": key_a,
                        "removed": false,
                        "ssh": { "target": "build-box", "port": 44321 }
                    },
                    {
                        "id": id_b,
                        "publicKey": key_b,
                        "removed": false,
                        "ssh": { "target": "dev-port-mismatch", "port": 44321, "sshPort": 2200 }
                    },
                    {
                        "id": id_c,
                        "publicKey": key_c,
                        "removed": true,
                        "ssh": { "target": "removed-box", "port": 44321 }
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        let known = read_known_hosts_for_profile(&profile).unwrap();
        let env = SshConfigEnv {
            home: home.clone(),
            config_file: ssh_dir.join("config"),
            windows: cfg!(windows),
        };
        let runner = MockSshRunner {
            handler: |_: &str, args: &[String]| {
                let alias = args.last().map(String::as_str).unwrap_or("");
                assert!(!alias.starts_with('-'), "option alias must be filtered");
                match alias {
                    "build-box" => ok_stdout("user deploy\nhostname 10.0.0.12\nport 2222\n"),
                    "github.com" => ok_stdout("user git\nhostname GitHub.com\nport 22\n"),
                    "prod-eu" => {
                        ok_stdout("user ops\nhostname 10.0.0.24\nport 22\nproxyjump bastion\n")
                    }
                    "dev-port-mismatch" => ok_stdout("user dev\nhostname 10.0.0.30\nport 22\n"),
                    "removed-box" => ok_stdout("user dev\nhostname 10.0.0.31\nport 22\n"),
                    "secret-alias" => ok_stdout(
                        "user ops\nhostname -----BEGIN OPENSSH PRIVATE KEY-----\nport 22\n",
                    ),
                    _ => BufferedCommandResult {
                        stdout: Vec::new(),
                        stderr: "bad".to_owned(),
                        code: Some(1),
                        timed_out: false,
                        truncated: false,
                        spawn_error_code: None,
                        spawn_error_message: None,
                    },
                }
            },
        };

        let reply = list_ssh_config_hosts(&env, &known, &runner, None);
        assert_eq!(
            reply,
            json!({
                "action": "sshConfig",
                "config": {
                    "state": "ok",
                    "hosts": [
                        {
                            "alias": "build-box",
                            "user": "deploy",
                            "hostname": "10.0.0.12",
                            "port": 2222,
                            "hostId": id_a
                        },
                        {
                            "alias": "prod-eu",
                            "user": "ops",
                            "hostname": "10.0.0.24",
                            "port": 22,
                            "proxyJump": "bastion"
                        },
                        {
                            "alias": "dev-port-mismatch",
                            "user": "dev",
                            "hostname": "10.0.0.30",
                            "port": 22
                        },
                        {
                            "alias": "removed-box",
                            "user": "dev",
                            "hostname": "10.0.0.31",
                            "port": 22
                        }
                    ]
                }
            })
        );
    }

    #[test]
    fn hosts_ssh_config_reports_missing_ssh_empty_config_and_200_cap() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let ssh_dir = home.join(".ssh");
        fs::create_dir_all(&ssh_dir).unwrap();
        let env = SshConfigEnv {
            home: home.clone(),
            config_file: ssh_dir.join("config"),
            windows: cfg!(windows),
        };

        // Missing config file yields empty ok list without invoking ssh.
        let never_runner = MockSshRunner {
            handler: |_: &str, _: &[String]| {
                panic!("must not spawn ssh when config has no aliases")
            },
        };
        assert_eq!(
            list_ssh_config_hosts(&env, &[], &never_runner, None),
            json!({
                "action": "sshConfig",
                "config": { "state": "ok", "hosts": [] }
            })
        );

        // Missing ssh binary surfaces `ssh_missing`.
        fs::write(&env.config_file, "Host dev\n").unwrap();
        let enoent_runner = MockSshRunner {
            handler: |_: &str, _: &[String]| BufferedCommandResult {
                stdout: Vec::new(),
                stderr: String::new(),
                code: None,
                timed_out: false,
                truncated: false,
                spawn_error_code: Some("ENOENT".to_owned()),
                spawn_error_message: Some("ENOENT: SSH executable not found".to_owned()),
            },
        };
        assert_eq!(
            list_ssh_config_hosts(&env, &[], &enoent_runner, None),
            json!({
                "action": "sshConfig",
                "config": { "state": "failed", "reason": "ssh_missing" }
            })
        );

        // Stops at MAX_SSH_CONFIG_HOSTS (200) and preserves config order.
        let many: String = (0..220).map(|i| format!("Host m{i}\n")).collect();
        fs::write(&env.config_file, many).unwrap();
        let ok_runner = MockSshRunner {
            handler: |_: &str, args: &[String]| {
                let alias = args.last().map(String::as_str).unwrap_or("");
                ok_stdout(&format!(
                    "user lin\nhostname {alias}.example.com\nport 22\n"
                ))
            },
        };
        let reply = list_ssh_config_hosts(&env, &[], &ok_runner, None);
        let hosts = reply["config"]["hosts"].as_array().unwrap();
        assert_eq!(hosts.len(), MAX_SSH_CONFIG_HOSTS);
        assert_eq!(hosts[0]["alias"], "m0");
        assert_eq!(hosts[199]["alias"], "m199");

        // Pre-cancel returns unreadable without spawning ssh.
        let cancel = AtomicBool::new(true);
        let cancelled = list_ssh_config_hosts(&env, &[], &never_runner, Some(&cancel));
        assert_eq!(cancelled["config"]["state"], "failed");
        assert_eq!(cancelled["config"]["reason"], "unreadable");
    }

    #[test]
    fn read_known_hosts_validates_device_id_and_fails_closed_on_corrupt_or_v2() {
        let dir = tempdir().unwrap();
        assert_eq!(read_known_hosts_for_profile(dir.path()), Ok(Vec::new()));
        assert_eq!(
            read_known_hosts_for_profile(Path::new("relative-profile")),
            Err(OPERATION_RESTRICTED)
        );

        let remote_dir = dir.path().join("remote");
        fs::create_dir_all(&remote_dir).unwrap();
        let hosts_file = remote_dir.join("hosts.json");

        let (key_ok, id_ok) = make_key_and_id(9);
        let (key_mismatch, _) = make_key_and_id(10);
        fs::write(
            &hosts_file,
            serde_json::to_string(&json!({
                "version": 1,
                "hosts": [
                    {
                        "id": id_ok,
                        "publicKey": key_ok,
                        "removed": false,
                        "wsl": { "distro": "Ubuntu-24.04", "port": 41234, "startup": "on_demand" }
                    },
                    {
                        "id": "ffffffffffffffffffffffffffffffff",
                        "publicKey": key_mismatch,
                        "removed": false,
                        "wsl": { "distro": "Spoofed", "port": 41235, "startup": "on_demand" }
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let loaded = read_known_hosts_for_profile(dir.path()).unwrap();
        assert_eq!(
            loaded,
            vec![KnownHostEntry {
                id: id_ok,
                wsl_distro: Some("Ubuntu-24.04".to_owned()),
                ssh_target: None,
                ssh_port: None,
            }]
        );

        // Corrupt JSON fails closed with request_failed.
        fs::write(&hosts_file, "{bad").unwrap();
        assert_eq!(
            read_known_hosts_for_profile(dir.path()),
            Err(REQUEST_FAILED)
        );

        // Future schema version fails closed with unsupported_version.
        fs::write(&hosts_file, r#"{"version":2,"hosts":[]}"#).unwrap();
        assert_eq!(
            read_known_hosts_for_profile(dir.path()),
            Err(UNSUPPORTED_VERSION)
        );

        // Non-regular entry in place of remote dir fails closed to operation_restricted.
        let bad_profile = dir.path().join("bad-profile");
        fs::create_dir_all(&bad_profile).unwrap();
        fs::write(bad_profile.join("remote"), "not-a-dir").unwrap();
        assert_eq!(
            read_known_hosts_for_profile(&bad_profile),
            Err(OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn guards_match_live_contracts_and_never_reject_valid_hub_actions() {
        let dir = tempdir().unwrap();

        // Unexpected fields on wslDistros and sshConfig fail locally before any side effect.
        assert_eq!(
            handle_hosts_for_profile(dir.path(), &json!({ "action": "wslDistros", "extra": 1 })),
            Err(UNEXPECTED_FIELD)
        );
        assert_eq!(
            handle_hosts_for_profile(dir.path(), &json!({ "action": "sshConfig", "extra": 1 })),
            Err(UNEXPECTED_FIELD)
        );

        // probeDraft trustedKey extra fields map to invalid_request (matching live-ssh.ts).
        let bad_trusted = json!({
            "action": "probeDraft",
            "requestId": "req-1",
            "host": "198.51.100.10",
            "username": "ops",
            "login": { "kind": "saved", "credentialId": "c1" },
            "trustedKey": { "algorithm": "ssh-ed25519", "fingerprint": "SHA256:abc", "extra": true }
        });
        assert_eq!(
            validate_ssh_runtime_action("probeDraft", bad_trusted.as_object().unwrap()),
            Err(INVALID_REQUEST)
        );

        // remote tunnels rejects wildcard workspaceId just like live-remote-workspace.ts.
        assert_eq!(
            handle_remote(&json!({
                "action": "tunnels",
                "workspaceId": "ws-*",
                "generation": 1,
                "op": "status"
            })),
            Err(INVALID_REQUEST)
        );

        // Valid stateless live-hosts actions pass envelope validation and return unsupported_op.
        let live_host_actions = [
            json!({ "action": "list" }),
            json!({ "action": "refresh" }),
            json!({ "action": "pair", "link": "https://kettu.app/pair#abc" }),
            json!({ "action": "updateRelay", "link": "https://kettu.app/pair#abc", "hostId": "host-1", "expectedRevision": 1 }),
            json!({ "action": "addSsh", "target": "user@10.0.0.1", "confirmedDeploy": true }),
            json!({ "action": "changeSsh", "hostId": "host-1", "target": "user@10.0.0.2", "sshPort": 2222 }),
            json!({ "action": "uninstallSsh", "hostId": "host-1", "confirmed": true, "data": false }),
            json!({ "action": "sshRunningWork", "hostId": "host-1" }),
            json!({ "action": "setSshPolicy", "hostId": "host-1", "policy": { "kind": "startup", "startup": "on_demand" } }),
            json!({ "action": "hostSettings", "hostId": "host-1", "section": "workflows" }),
            json!({ "action": "addWsl", "distro": "Ubuntu-24.04", "startup": "on_demand" }),
            json!({ "action": "cancelWslAdd", "pairId": 1 }),
            json!({ "action": "dismissWslAdd", "distro": "Ubuntu-24.04" }),
            json!({ "action": "wakeWsl", "hostId": "host-1" }),
            json!({ "action": "disconnectWsl", "hostId": "host-1" }),
            json!({ "action": "setWslStartup", "hostId": "host-1", "startup": "manual" }),
            json!({ "action": "uninstallWsl", "hostId": "host-1", "confirmed": true, "data": true }),
            json!({ "action": "enableRelay", "confirmed": true, "revision": 1 }),
            json!({ "action": "refreshRelay" }),
            json!({ "action": "disableRelay" }),
            json!({ "action": "pairRelay", "candidateId": "cand-1", "confirmed": true, "revision": 1 }),
            json!({ "action": "pairRelayAll", "revision": 1 }),
            json!({ "action": "matchPairing", "pairId": 1, "match": true }),
            json!({ "action": "matchPairingAll", "match": true }),
            json!({ "action": "cancelPairing", "pairId": 1 }),
            json!({ "action": "dismissPairing" }),
            json!({ "action": "cancelPairingAll" }),
            json!({ "action": "dismissPairingAll" }),
            json!({ "action": "reconnect", "hostId": "host-1" }),
            json!({ "action": "disconnect", "hostId": "host-1", "confirmed": true, "expectedRevision": 1 }),
            json!({ "action": "rename", "hostId": "host-1", "generation": 1, "expectedRevision": 1, "name": "Box" }),
            json!({ "action": "renameDevice", "hostId": "host-1", "generation": 1, "expectedRevision": 1, "name": "Laptop" }),
            json!({ "action": "remove", "hostId": "host-1", "confirmed": true, "expectedRevision": 1 }),
            json!({ "action": "hostAddresses", "hostId": "host-1", "selection": [], "expectedRevision": 1 }),
            json!({ "action": "hostRoute", "hostId": "host-1", "selection": "auto", "expectedRevision": 1 }),
            json!({ "action": "relayPreference", "selection": null, "expectedRevision": 1 }),
            json!({ "action": "measureNodes", "expectedRevision": 1 }),
            json!({ "action": "sshAutoUpdate", "enabled": true, "expectedRevision": 1 }),
            json!({ "action": "remoteDevices", "hostId": "host-1" }),
            json!({ "action": "remoteDeviceActivity", "hostId": "host-1", "deviceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }),
            json!({ "action": "remoteRenameDevice", "hostId": "host-1", "deviceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "name": "Phone" }),
            json!({ "action": "remoteRemoveDevice", "hostId": "host-1", "deviceId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "confirmed": true }),
            json!({ "action": "remotePairStart", "hostId": "host-1" }),
            json!({ "action": "remotePairAnswer", "hostId": "host-1", "codeId": 1, "add": true, "name": "Tablet" }),
            json!({ "action": "remotePairClose", "hostId": "host-1" }),
            json!({ "action": "remotePairShortCode", "hostId": "host-1", "codeId": 1 }),
            json!({ "action": "fleetTopology", "active": true }),
            json!({ "action": "fleetUpdates", "hostId": "host-1", "operation": "status" }),
            json!({ "action": "workspacePage", "hostId": "host-1", "kind": "sessions" }),
        ];
        for req in live_host_actions {
            assert_eq!(
                handle_hosts_for_profile(dir.path(), &req),
                Err(UNSUPPORTED_OP),
                "valid stateless live-hosts action must return unsupported_op: {req}"
            );
        }

        // parse_ssh_target matches src/shared/remote/hosts.ts semantics.
        assert_eq!(parse_ssh_target("dev").as_deref(), Some("dev"));
        assert_eq!(parse_ssh_target("-oProxyCommand=x"), None);
        assert_eq!(
            parse_ssh_target("ssh://user@box:2222").as_deref(),
            Some("ssh://user@box:2222")
        );
        assert_eq!(parse_ssh_target("ssh://user@box:70000"), None);
        assert_eq!(parse_ssh_target("[::1]:2222"), None);
        assert_eq!(parse_ssh_target("::1").as_deref(), Some("::1"));
        assert_eq!(parse_ssh_target(":22"), None);

        // Blocked config path fails safely as unreadable without executing anything.
        let bad_env = SshConfigEnv {
            home: PathBuf::from(if cfg!(windows) { r"C:\Temp" } else { "/tmp" }),
            config_file: PathBuf::from(if cfg!(windows) {
                r"C:\Temp\evil.cmd"
            } else {
                "/tmp/evil.sh"
            }),
            windows: cfg!(windows),
        };
        let never = MockSshRunner {
            handler: |_: &str, _: &[String]| panic!("must not spawn ssh for blocked config path"),
        };
        let blocked = list_ssh_config_hosts(&bad_env, &[], &never, None);
        assert_eq!(blocked["config"]["state"], "failed");
        assert_eq!(blocked["config"]["reason"], "unreadable");
    }
}
