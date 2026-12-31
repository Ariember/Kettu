//! Local Managed SSH Servers and remote-transport desktop service entrypoint.
//!
//! Handles read-only local SSH vault snapshots (`service: "ssh"`, `action: "get" | "refresh"`)
//! directly from the locked GPUI profile without starting Node.js, decrypting `ssh-secrets.json`,
//! reading `~/.ssh`, or opening network connections. Enforces credential, permission, and
//! generation isolation across `ssh`, `hosts`, `tunnels`, and `remote`, returning
//! `Err("needs_host")` before any side effect whenever a live Node host or `RemoteHub`
//! connection is required.
//!
//! Shared pure-Rust codec, framing, transfer, and SSH subprocess primitives live in
//! [`crate::transport`] and are used directly by both `kettu-host-kernel` (N-API) and
//! `kettu-desktop`.

mod remote;
mod vault;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde_json::Value;

pub use vault::{read_snapshot, sanitize_diagnostic_text, sanitize_ssh_raw_error};

/// Dispatches local SSH and remote-transport desktop service requests in cold Rust mode.
///
/// Supported `service` values:
/// - `"ssh"`: serves `get` and `refresh` directly from `<profile>/ssh-servers.json`,
///   `<profile>/ssh-secrets.json` (metadata only, zero decryption), and
///   `<profile>/ssh-audit.jsonl(.1)`. Validates all other actions and returns
///   `Err("needs_host")` before any side effect.
/// - `"remote"`: answers cold closed-workspace `close` and `loadUnwatch` locally; validates
///   generation/service allowlists and returns `Err("needs_host")` for live workspace actions.
/// - `"tunnels"` and `"hosts"`: validates request envelopes, generation/transfer bounds, and
///   returns `Err("needs_host")` before any side effect because live `RemoteHub` state and
///   revision tracking live in the Node host.
/// - Any other `service`: returns `Err("needs_host")`.
pub fn service(
    profile: &Path,
    service: &str,
    data: &Value,
    revision: u64,
) -> Result<Value, &'static str> {
    match service {
        "ssh" => handle_ssh(profile, data, revision),
        "remote" => remote::handle_remote(data),
        "tunnels" => remote::handle_tunnels(data),
        "hosts" => remote::handle_hosts(data),
        _ => Err("needs_host"),
    }
}

fn handle_ssh(profile: &Path, data: &Value, revision: u64) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or("invalid_request")?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let login_details = match body.get("loginDetails") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err("invalid_request"),
    };
    match action {
        "get" | "refresh" => {
            for key in body.keys() {
                if key != "action" && key != "loginDetails" {
                    return Err("unexpected_field");
                }
            }
            vault::read_snapshot(profile, login_details, revision)
        }
        _ => remote::guard_ssh_host_action(action, body),
    }
}
