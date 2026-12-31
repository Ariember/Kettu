//! Local Managed SSH Servers and remote-transport desktop service entrypoint.
//!
//! Handles native local SSH profile management (`service: "ssh"`):
//! - Cold read snapshots (`get`, `refresh`) directly from `<profile>/ssh-servers.json`,
//!   `<profile>/ssh-secrets.json` (metadata only, zero decryption), and
//!   `<profile>/ssh-audit.jsonl(.1)` without touching `~/.ssh` or spawning processes.
//! - Native profile mutations (`setEnabled`, `upsertServer`, `bulkUpdateServers`,
//!   `deleteServer`, `deleteServers`, `upsertCredential`, `deleteCredential`, `trustKey`,
//!   `previewCsv`, `importCsv`, `discoverConfig`, `importConfig`, `openConfig`,
//!   `inspectKeyFile`, `listKeyFiles`) with monotonic `revision` tracking, `expectedRevision`
//!   conflict checks, atomic `0600` persistence, and safe Windows DPAPI credential storage
//!   (failing closed with `operation_restricted` instead of writing plaintext secrets).
//! - Real non-interactive host probing (`probeServers` for SSH config, system agent
//!   and unencrypted key-file servers when
//!   `signIn != true`) using [`crate::transport::ssh`] subprocess primitives with bounded
//!   output, hard timeout, and ephemeral `0600` host-key capture.
//! - Native host discovery for `hosts.wslDistros` (Windows `wsl.exe` discovery with UTF-16LE
//!   decoding, Job Object cleanup, bounded timeout/output, and `<profile>/remote/hosts.json`
//!   `hostId` annotation) and `hosts.sshConfig` (`~/.ssh/config` `Include` expansion + bounded
//!   `ssh -G` resolution without deploying).
//! - Strict validation and fail-closed `Err("needs_host")` delegation BEFORE any side effect
//!   for actions requiring live Node runtime state or `ssh2` cryptography (`probeDraft`,
//!   `cancelDraftProbe`, `claimSignIn`, `answerSignIn`, `listAgentKeys`, `revokeLease`,
//!   `stopForward`, interactive and secret-backed `probeServers`, encrypted/legacy-PEM `managed_key`
//!   passphrase validation, and live `remote` / `tunnels` / `hosts` hub operations).
//!
//! Shared pure-Rust codec, framing, transfer, and SSH subprocess primitives live in
//! [`crate::transport`] and are used directly by both `kettu-host-kernel` (N-API) and
//! `kettu-desktop`.

pub mod binding;
pub mod channel;
mod config;
pub mod host_files;
pub mod hub;
pub mod identity;
mod keys;
mod known_hosts;
mod mutate;
mod probe;
mod remote;
mod secrets;
pub mod transfers;
pub mod tunnels;
mod vault;
pub mod workspace;
mod wsl;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::Value;

pub use mutate::Ssh;
pub use vault::{read_snapshot, sanitize_diagnostic_text, sanitize_ssh_raw_error};

/// Dispatches local SSH and remote-transport desktop service requests in single-shot mode.
///
/// Preserves compatibility with callers that pass `revision` by value. Prefer [`Ssh::service`]
/// or [`Ssh::handle`] when integrating in the desktop broker so updated revisions persist in
/// `Resume.ssh_revision` and `previewCsv` / `discoverConfig` import batches survive across calls.
pub fn service(
    profile: &Path,
    service: &str,
    data: &Value,
    revision: u64,
) -> Result<Value, &'static str> {
    service_with_revision(profile, service, data, revision).map(|(value, _)| value)
}

/// Dispatches a single-shot local SSH or remote-transport request and returns
/// `(response, next_revision)`.
///
/// Prefer [`Ssh::service`] or [`Ssh::handle`] on a broker-owned [`Ssh`] instance so
/// `previewCsv` -> `importCsv` and `discoverConfig` -> `importConfig` batches persist between
/// requests.
pub fn service_with_revision(
    profile: &Path,
    service: &str,
    data: &Value,
    revision: u64,
) -> Result<(Value, u64), &'static str> {
    if service == "hosts" {
        return remote::handle_hosts_for_profile(profile, data).map(|value| (value, revision));
    }
    Ssh::default().service(profile, service, data, revision)
}

/// Dispatches `hosts` desktop service requests with profile-scoped `<profile>/remote/hosts.json`
/// lookup, serving `wslDistros` and `sshConfig` natively and delegating live hub actions to
/// `Err("needs_host")` before any side effect.
pub fn hosts_service(profile: &Path, data: &Value) -> Result<Value, &'static str> {
    remote::handle_hosts_for_profile(profile, data)
}

/// Discovers local Windows WSL distributions for `hosts.wslDistros` with optional cooperative
/// cancellation and `<profile>/remote/hosts.json` `hostId` annotation.
pub fn list_wsl_distros(
    profile: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    remote::list_wsl_distros_for_profile(profile, cancel)
}

/// Lists resolved `~/.ssh/config` hosts for `hosts.sshConfig` with optional cooperative
/// cancellation and `<profile>/remote/hosts.json` `hostId` annotation.
pub fn list_ssh_config(profile: &Path, cancel: Option<&AtomicBool>) -> Result<Value, &'static str> {
    remote::list_ssh_config_for_profile(profile, cancel)
}
