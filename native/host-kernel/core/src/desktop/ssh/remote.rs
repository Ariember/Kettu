//! Request validation, permission/generation fencing, and fail-closed `needs_host` boundaries
//! for local SSH mutations and remote transport services (`ssh`, `hosts`, `tunnels`, `remote`).
//!
//! Aligned with:
//! - `native/desktop/preview/live-ssh.ts`
//! - `native/desktop/preview/live-ssh-hosts.ts`
//! - `native/desktop/preview/live-host-ssh.ts`
//! - `native/desktop/preview/live-host-transfer.ts`
//! - `native/desktop/preview/live-hosts.ts`
//! - `native/desktop/preview/live-remote-tunnels.ts`
//! - `native/desktop/preview/live-remote-workspace.ts`
//!
//! Never opens real outbound connections, never binds local TCP ports, never reads `~/.ssh` or
//! private key files, and always returns `Err("needs_host")` before any side effect whenever a
//! live Node host or `RemoteHub` connection is required.

use serde_json::{Map, Value, json};

use super::vault::{is_safe_string, json_i64_opt, utf16_len};
use crate::transport::transfer::{check_transfer_size, validate_transfer_filename};

const NEEDS_HOST: &str = "needs_host";
const INVALID_REQUEST: &str = "invalid_request";
const UNEXPECTED_FIELD: &str = "unexpected_field";
const UNSUPPORTED_OP: &str = "unsupported_op";
const UNSUPPORTED_VERSION: &str = "unsupported_version";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const TEXT_TOO_LONG: &str = "text_too_long";

const MAX_ID_CHARS: usize = 128;
const MAX_TARGET_CHARS: usize = 256;
const MAX_REQUEST_BYTES: usize = 7 * 1024 * 1024;
const MAX_MANAGED_SSH_SERVERS: usize = 500;
const MAX_SSH_ALIAS_CHARS: usize = 64;
const MAX_NOTE_CHARS: usize = 240;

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

/// Validates non-read `ssh` service actions before returning `Err("needs_host")`.
///
/// Rejects malformed envelopes, unknown actions, and unexpected fields locally without starting
/// Node, while ensuring every valid mutating, key-inspecting, config-reading, probing, or live
/// lease/forward action delegates to Node before any side effect.
pub(crate) fn guard_ssh_host_action(
    action: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    match action {
        "setEnabled" => {
            check_ssh_keys(
                body,
                &["action", "enabled", "confirmed", "expectedRevision"],
            )?;
            if body.get("enabled").and_then(Value::as_bool).is_none() {
                return Err(INVALID_REQUEST);
            }
            validate_optional_revision(body)?;
            Err(NEEDS_HOST)
        }
        "openConfig" => {
            check_ssh_keys(
                body,
                &["action", "serverId", "confirmed", "expectedRevision"],
            )?;
            require_non_empty_safe_str(body.get("serverId"), MAX_ID_CHARS)?;
            validate_optional_revision(body)?;
            Err(NEEDS_HOST)
        }
        "trustKey" => {
            check_ssh_keys(
                body,
                &[
                    "action",
                    "serverId",
                    "algorithm",
                    "fingerprint",
                    "expected",
                    "confirmed",
                    "expectedRevision",
                ],
            )?;
            validate_optional_revision(body)?;
            require_non_empty_safe_str(body.get("serverId"), MAX_ID_CHARS)?;
            require_safe_str(body.get("algorithm"), 128)?;
            require_safe_str(body.get("fingerprint"), 64)?;
            match body.get("expected") {
                Some(Value::Null) => {}
                Some(Value::String(s)) if is_safe_string(s, 64) => {}
                _ => return Err(INVALID_REQUEST),
            }
            Err(NEEDS_HOST)
        }
        "previewCsv" => {
            check_ssh_keys(body, &["action", "text"])?;
            let text = body
                .get("text")
                .and_then(Value::as_str)
                .ok_or(INVALID_REQUEST)?;
            if text.trim().is_empty() || text.len() > 65_536 || text.contains('\0') {
                return Err(INVALID_REQUEST);
            }
            Err(NEEDS_HOST)
        }
        "importCsv" => {
            check_ssh_keys(
                body,
                &[
                    "action",
                    "importToken",
                    "credentialId",
                    "inlineLogin",
                    "confirmed",
                    "expectedRevision",
                ],
            )?;
            validate_optional_revision(body)?;
            let token = require_safe_str(body.get("importToken"), MAX_ID_CHARS)?;
            if !token.starts_with("ssh_csv_") {
                return Err(INVALID_REQUEST);
            }
            if let Some(cred) = body.get("credentialId")
                && !cred.is_null()
            {
                let s = require_safe_str(Some(cred), MAX_ID_CHARS)?;
                if s.trim().is_empty() {
                    return Err(INVALID_REQUEST);
                }
            }
            if let Some(inline) = body.get("inlineLogin")
                && !inline.is_object()
            {
                return Err(INVALID_REQUEST);
            }
            Err(NEEDS_HOST)
        }
        "discoverConfig" => {
            check_ssh_keys(body, &["action"])?;
            Err(NEEDS_HOST)
        }
        "importConfig" => {
            check_ssh_keys(
                body,
                &[
                    "action",
                    "importToken",
                    "aliases",
                    "tier",
                    "group",
                    "confirmed",
                    "expectedRevision",
                ],
            )?;
            validate_optional_revision(body)?;
            let token = require_safe_str(body.get("importToken"), MAX_ID_CHARS)?;
            if !token.starts_with("ssh_imp_") {
                return Err(INVALID_REQUEST);
            }
            let aliases = body
                .get("aliases")
                .and_then(Value::as_array)
                .ok_or(INVALID_REQUEST)?;
            if aliases.is_empty()
                || aliases.len() > MAX_MANAGED_SSH_SERVERS
                || !aliases
                    .iter()
                    .all(|a| a.as_str().is_some_and(is_valid_ssh_alias))
            {
                return Err(INVALID_REQUEST);
            }
            if let Some(tier) = body.get("tier")
                && !matches!(tier.as_str(), Some("standard" | "production"))
            {
                return Err(INVALID_REQUEST);
            }
            Err(NEEDS_HOST)
        }
        "upsertServer" => {
            check_ssh_keys(
                body,
                &[
                    "action",
                    "id",
                    "alias",
                    "name",
                    "host",
                    "port",
                    "username",
                    "tier",
                    "group",
                    "jumpServerId",
                    "note",
                    "signIn",
                    "credentialId",
                    "trustKey",
                    "inlineLogin",
                    "confirmed",
                    "expectedRevision",
                ],
            )?;
            validate_optional_revision(body)?;
            if let Some(note) = body.get("note") {
                require_safe_str(Some(note), MAX_NOTE_CHARS)?;
            }
            if !matches!(
                body.get("tier").and_then(Value::as_str),
                Some("standard" | "production")
            ) {
                return Err(INVALID_REQUEST);
            }
            if !matches!(
                body.get("signIn").and_then(Value::as_str),
                Some("ssh_config" | "credential")
            ) {
                return Err(INVALID_REQUEST);
            }
            Err(NEEDS_HOST)
        }
        "bulkUpdateServers" => {
            check_ssh_keys(
                body,
                &["action", "ids", "patch", "confirmed", "expectedRevision"],
            )?;
            validate_optional_revision(body)?;
            validate_id_array(body.get("ids"), MAX_MANAGED_SSH_SERVERS)?;
            let patch = body
                .get("patch")
                .and_then(Value::as_object)
                .ok_or(INVALID_REQUEST)?;
            check_allowed_keys(
                patch,
                &[
                    "addGroup",
                    "replaceGroups",
                    "tier",
                    "signIn",
                    "credentialId",
                ],
            )?;
            Err(NEEDS_HOST)
        }
        "deleteServer" => {
            check_ssh_keys(
                body,
                &["action", "serverId", "confirmed", "expectedRevision"],
            )?;
            validate_optional_revision(body)?;
            require_trimmed_non_empty_safe_str(body.get("serverId"), MAX_ID_CHARS)?;
            Err(NEEDS_HOST)
        }
        "deleteServers" => {
            check_ssh_keys(
                body,
                &["action", "serverIds", "confirmed", "expectedRevision"],
            )?;
            validate_optional_revision(body)?;
            validate_id_array(body.get("serverIds"), MAX_MANAGED_SSH_SERVERS)?;
            Err(NEEDS_HOST)
        }
        "inspectKeyFile" => {
            check_ssh_keys(
                body,
                &["action", "keyFilePath", "confirmed", "expectedRevision"],
            )?;
            validate_optional_revision(body)?;
            Err(NEEDS_HOST)
        }
        "upsertCredential" => {
            validate_optional_revision(body)?;
            if let Some(id) = body.get("id") {
                require_trimmed_non_empty_safe_str(Some(id), MAX_ID_CHARS)?;
            }
            Err(NEEDS_HOST)
        }
        "deleteCredential" => {
            check_ssh_keys(
                body,
                &["action", "credentialId", "confirmed", "expectedRevision"],
            )?;
            validate_optional_revision(body)?;
            require_trimmed_non_empty_safe_str(body.get("credentialId"), MAX_ID_CHARS)?;
            Err(NEEDS_HOST)
        }
        "probeServers" => {
            check_ssh_keys(body, &["action", "serverIds", "signIn"])?;
            validate_id_array(body.get("serverIds"), MAX_MANAGED_SSH_SERVERS)?;
            if let Some(sign_in) = body.get("signIn")
                && !sign_in.is_boolean()
            {
                return Err(INVALID_REQUEST);
            }
            Err(NEEDS_HOST)
        }
        "probeDraft" => {
            check_ssh_keys(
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
            Err(NEEDS_HOST)
        }
        "cancelDraftProbe" => {
            check_ssh_keys(body, &["action", "requestId"])?;
            require_trimmed_non_empty_safe_str(body.get("requestId"), MAX_ID_CHARS)?;
            Err(NEEDS_HOST)
        }
        "claimSignIn" => {
            check_ssh_keys(body, &["action", "askId"])?;
            require_trimmed_non_empty_safe_str(body.get("askId"), MAX_ID_CHARS)?;
            Err(NEEDS_HOST)
        }
        "answerSignIn" => {
            check_ssh_keys(body, &["action", "askId", "round", "answers"])?;
            require_trimmed_non_empty_safe_str(body.get("askId"), MAX_ID_CHARS)?;
            require_positive_safe_int(body.get("round"))?;
            Err(NEEDS_HOST)
        }
        "listKeyFiles" => {
            check_ssh_keys(body, &["action"])?;
            Err(NEEDS_HOST)
        }
        "listAgentKeys" => {
            check_ssh_keys(body, &["action", "agentProvider", "agentSocketPath"])?;
            if let Some(provider) = body.get("agentProvider")
                && !matches!(provider.as_str(), Some("1password" | "system" | "custom"))
            {
                return Err(INVALID_REQUEST);
            }
            Err(NEEDS_HOST)
        }
        "revokeLease" => {
            check_ssh_keys(body, &["action", "leaseId", "sessionId", "serverId", "all"])?;
            let all = body.get("all").and_then(Value::as_bool) == Some(true);
            if !all {
                require_trimmed_non_empty_safe_str(body.get("leaseId"), MAX_ID_CHARS)?;
            }
            Err(NEEDS_HOST)
        }
        "stopForward" => {
            check_ssh_keys(body, &["action", "id", "sessionId", "all"])?;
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
            Err(NEEDS_HOST)
        }
        _ => Err(INVALID_REQUEST),
    }
}

/// Validates `tunnels` service requests (`live-remote-tunnels.ts`) before delegating to Node.
pub(crate) fn handle_tunnels(data: &Value) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or(INVALID_REQUEST)?;
    if let Some(action) = body.get("action")
        && !matches!(action.as_str(), Some("hostTunnels" | "tunnels"))
    {
        return Err(INVALID_REQUEST);
    }
    validate_tunnel_fields(body, false)?;
    Err(NEEDS_HOST)
}

fn validate_tunnel_fields(
    body: &Map<String, Value>,
    from_workspace: bool,
) -> Result<(), &'static str> {
    if from_workspace {
        if body.contains_key("hostId") {
            return Err(UNEXPECTED_FIELD);
        }
        parse_strict_id(body.get("workspaceId"), MAX_ID_CHARS)?;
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
/// When cold (no Node host running, so no remote workspace slot can exist), `close` and
/// `loadUnwatch` return their exact closed-slot wire responses without starting Node. All
/// operations that open or use a live remote connection validate inputs and return
/// `Err("needs_host")` before any side effect.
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
            Err(NEEDS_HOST)
        }
        "send" => {
            check_allowed_keys(body, &["action", "workspaceId", "generation", "request"])?;
            parse_workspace_identifier(body.get("workspaceId"))?;
            require_positive_safe_int(body.get("generation"))?;
            validate_remote_command(body.get("request").ok_or(INVALID_REQUEST)?)?;
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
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

/// Validates `hosts` service requests (`live-hosts.ts`, `live-ssh-hosts.ts`, `live-host-ssh.ts`,
/// `live-host-files.ts`, `live-host-transfer.ts`) before returning `Err("needs_host")`.
pub(crate) fn handle_hosts(data: &Value) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;

    match action {
        "hostFiles" => {
            validate_host_files_request(body)?;
            Err(NEEDS_HOST)
        }
        "setSshPolicy" => {
            for key in body.keys() {
                if !matches!(key.as_str(), "action" | "hostId" | "policy") {
                    return Err(INVALID_REQUEST);
                }
            }
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            validate_ssh_policy(body.get("policy"))?;
            Err(NEEDS_HOST)
        }
        "sshRunningWork" => {
            for key in body.keys() {
                if !matches!(key.as_str(), "action" | "hostId") {
                    return Err(INVALID_REQUEST);
                }
            }
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            Err(NEEDS_HOST)
        }
        "sshConfig" => {
            check_allowed_keys(body, &["action"])?;
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "changeSsh" => {
            check_allowed_keys(
                body,
                &["action", "hostId", "target", "sshPort", "identityFile"],
            )?;
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            Err(NEEDS_HOST)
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
            Err(NEEDS_HOST)
        }
        "list" | "refresh" => {
            check_allowed_keys(body, &["action"])?;
            // Live HostsService tracks revision/shownHostIds and connects to paired hosts.
            Err(NEEDS_HOST)
        }
        "hostSettings" => {
            check_allowed_keys(body, &["action", "hostId", "section", "edit"])?;
            parse_strict_id(body.get("hostId"), MAX_ID_CHARS)?;
            Err(NEEDS_HOST)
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
        | "wslDistros"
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
        | "workspacePage" => Err(NEEDS_HOST),
        _ => Err(INVALID_REQUEST),
    }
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

fn check_ssh_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        let k = key.as_str();
        if k != "loginDetails" && !allowed.contains(&k) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn check_allowed_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in body.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(UNEXPECTED_FIELD);
        }
    }
    Ok(())
}

fn validate_optional_revision(body: &Map<String, Value>) -> Result<(), &'static str> {
    if let Some(confirmed) = body.get("confirmed")
        && !confirmed.is_boolean()
    {
        return Err(INVALID_REQUEST);
    }
    if let Some(rev) = body.get("expectedRevision") {
        require_positive_safe_int(Some(rev))?;
    }
    Ok(())
}

fn require_safe_str<'a>(value: Option<&'a Value>, max_len: usize) -> Result<&'a str, &'static str> {
    let s = value.and_then(Value::as_str).ok_or(INVALID_REQUEST)?;
    if !is_safe_string(s, max_len) {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn require_non_empty_safe_str<'a>(
    value: Option<&'a Value>,
    max_len: usize,
) -> Result<&'a str, &'static str> {
    let s = require_safe_str(value, max_len)?;
    if s.is_empty() {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn require_trimmed_non_empty_safe_str<'a>(
    value: Option<&'a Value>,
    max_len: usize,
) -> Result<&'a str, &'static str> {
    let s = require_safe_str(value, max_len)?;
    if s.trim().is_empty() {
        return Err(INVALID_REQUEST);
    }
    Ok(s)
}

fn validate_id_array(value: Option<&Value>, max_items: usize) -> Result<(), &'static str> {
    let arr = value.and_then(Value::as_array).ok_or(INVALID_REQUEST)?;
    if arr.is_empty() || arr.len() > max_items {
        return Err(INVALID_REQUEST);
    }
    for item in arr {
        require_trimmed_non_empty_safe_str(Some(item), MAX_ID_CHARS)?;
    }
    Ok(())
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

fn is_valid_ssh_alias(alias: &str) -> bool {
    let bytes = alias.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_SSH_ALIAS_CHARS
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
