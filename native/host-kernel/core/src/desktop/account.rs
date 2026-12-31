//! Desktop `account` service and background cloud worker.
//!
//! Handles read-only account profile/status snapshots, local-only sign-out when
//! Kettu Cloud is off, authorization checks, offline sync status/preferences,
//! official sync backend selection, and OS credential vault primitives without
//! network calls, live credentials, or waking the Node.js host unnecessarily.
//!
//! Mirrors `native/desktop/preview/live-account.ts`,
//! `native/desktop/preview/live-account-sync.ts`,
//! `native/desktop/preview/live-config-sync.ts`,
//! `native/desktop/preview/live-sync-backends.ts`, and
//! `src/host-services/account/store.ts`.
//!
//! Invariants:
//! - Never returns refresh tokens, access tokens, account IDs, avatar URLs, or
//!   external URLs in wire responses.
//! - Read-only actions (`profile`, `status`, `syncStatus`, `syncBackends` list)
//!   never create directories, mutate files, or quarantine corrupt/newer records.
//! - Genuine host/network actions (`sign-in`, `refresh`, `manage`, cloud-on
//!   `sign-out`, networked sync operations, own-relay probes) return
//!   `Err("needs_host")` strictly BEFORE any mutation.

pub mod oauth;
pub(super) mod store;
mod sync;
pub mod vault;
pub use sync::cloud::{self, handles_sync};

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value, json};

pub use store::{StoredAccount, StoredProfile, read_device_id};
pub use vault::{
    CredentialCipher, SealedAccountToken, SecretBytes, SystemCredentialCipher, open_account_token,
    read_local_grant, save_local_grant, seal_account_token,
};

use store::{
    AccountLoadState, INVALID_REQUEST, NEEDS_HOST, OPERATION_RESTRICTED, REQUEST_FAILED,
    account_file, check_profile_dir, check_store_file, json_i64_opt, opt_bool_field,
    read_account_state, remove_account_file,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct AccountSettings {
    pub(crate) cloud: bool,
    pub(crate) hide_account: bool,
    pub(crate) remote_enabled: bool,
    pub(crate) has_enabled_own_relays: bool,
}

#[derive(Default)]
pub(crate) struct ProfileState {
    pub(crate) account_revision: u64,
    pub(crate) sync_revision: u64,
    pub(crate) last_sync_cloud: Option<bool>,
    pub(crate) last_sync_account_hash: Option<String>,
    pub(crate) last_backup_count: Option<usize>,
    pub(crate) backup_ids: Vec<String>,
    pub(crate) client_review: Option<String>,
    pub(crate) backends_revision: u64,
    pub(crate) last_backends_owner: Option<Option<String>>,
}

impl ProfileState {
    pub(crate) fn invalidate_sync(&mut self) {
        self.last_sync_cloud = None;
        self.last_sync_account_hash = None;
        self.last_backup_count = None;
        self.backup_ids.clear();
        self.client_review = None;
    }

    pub(crate) fn invalidate_sync_and_backends(&mut self) {
        self.invalidate_sync();
        self.last_backends_owner = None;
    }
}

fn profile_states() -> &'static Mutex<HashMap<PathBuf, ProfileState>> {
    static STATES: OnceLock<Mutex<HashMap<PathBuf, ProfileState>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopResume {
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sync: Option<SyncResume>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SyncResume {
    revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cloud: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    backup_count: Option<usize>,
}

/// The private resume header carries revision fences only. The next owner
/// must independently open the credential store and match the active account.
pub fn take_resume(profile: &Path) -> Option<DesktopResume> {
    oauth::clear(profile);
    let state = profile_states().lock().unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&profile_state_key(profile))?;
    let revision = (state.account_revision > 0).then_some(state.account_revision);
    let sync = (state.sync_revision > 0).then_some(SyncResume {
        revision: state.sync_revision,
        cloud: state.last_sync_cloud,
        account_hash: state.last_sync_account_hash,
        backup_count: state.last_backup_count,
    });
    (revision.is_some() || sync.is_some()).then_some(DesktopResume { revision, sync })
}

pub fn restore_resume(profile: &Path, resume: DesktopResume) -> Result<(), &'static str> {
    let valid = |n: u64| (1..=9_007_199_254_740_991).contains(&n);
    if resume.revision.is_some_and(|n| !valid(n)) || resume.sync.as_ref().is_some_and(|sync| {
        !valid(sync.revision)
            || sync.account_hash.as_ref().is_some_and(|value| sync.cloud != Some(true)
                || value.len() != 32 || !value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
            || (sync.backup_count.is_some() && sync.account_hash.is_none())
    }) {
        return Err(INVALID_REQUEST);
    }
    with_profile_state(profile, |state| {
        state.account_revision = resume.revision.unwrap_or(0);
        state.invalidate_sync_and_backends();
        if let Some(sync) = resume.sync {
            state.sync_revision = sync.revision;
            state.last_sync_cloud = sync.cloud;
            state.last_sync_account_hash = sync.account_hash;
            state.last_backup_count = sync.backup_count;
        }
    });
    Ok(())
}

fn profile_state_key(profile: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(profile.to_string_lossy().to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        profile.to_path_buf()
    }
}

pub(crate) fn with_profile_state<R>(profile: &Path, f: impl FnOnce(&mut ProfileState) -> R) -> R {
    let key = profile_state_key(profile);
    let mut guard = profile_states()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = guard.entry(key).or_default();
    f(state)
}

/// Executes a local desktop `account` service request against `profile` and raw `settings.json`.
///
/// Supported locally without waking the Node.js host:
/// - `profile`: read-only account state snapshot (`agents: null`) for sidebar paint.
/// - `status`: read-only account state snapshot + local read-only agent availability projection.
/// - `cancel`: idempotent read-only snapshot when signed in or signed out (no active loopback
///   sign-in exists in cold mode); `operation_restricted` when account store is unavailable.
/// - `sign-out` when `cloud.enabled == false`: local-only removal of `remote/account.json`
///   returning a `signed-out` snapshot with `problem: "revoke"`.
/// - Authorization guards: rejects `sign-in`, `refresh`, `manage`, `sign-out`, `devices`,
///   and `points` with `Err("operation_restricted")` when disallowed by cloud/account state.
/// - `syncStatus`, offline `syncConfigure` (`enabled: false`), and official-only `syncBackends`
///   with Windows DPAPI (or non-plaintext cipher) vault protection.
/// - Strict wire validation for all other sync actions, `syncCompare`, and `takeoverBot`.
///
/// Returns `Err("needs_host")` strictly before any side effect when network I/O, browser launch,
/// token refresh/revocation, active auto-sync, own-relay probes, or live host state are required.
pub fn service(profile: &Path, raw: &Value, data: &Value) -> Result<Value, &'static str> {
    service_with_cipher(profile, raw, data, &SystemCredentialCipher)
}

pub(crate) fn service_with_cipher(
    profile: &Path,
    raw: &Value,
    data: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<Value, &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;

    if action == "takeoverBot" {
        return sync::validate_takeover_bot_and_delegate(obj);
    }
    if action == "syncCompare" {
        return sync::validate_sync_compare_and_delegate(obj);
    }
    if action == "syncBackends" {
        let req = sync::parse_backend_request(obj)?;
        let settings = parse_account_settings(raw)?;
        let account = read_account_state(profile);
        return sync::handle_sync_backends(profile, &settings, &account, req, cipher);
    }
    if sync::is_sync_action(action) {
        let parsed = sync::parse_sync_wire_request(action, obj)?;
        let settings = parse_account_settings(raw)?;
        let account = read_account_state(profile);
        return sync::handle_sync_action(profile, &settings, &account, parsed, cipher);
    }

    if !is_core_account_action(action) || obj.len() != 1 {
        return Err(INVALID_REQUEST);
    }

    let settings = parse_account_settings(raw)?;
    let account = read_account_state(profile);
    match action {
        "profile" => Ok(build_account_snapshot(
            profile,
            &settings,
            &account,
            None,
            Value::Null,
        )),
        "status" => {
            let agents = read_local_agents_summary(profile, raw)?;
            Ok(build_account_snapshot(
                profile, &settings, &account, None, agents,
            ))
        }
        "cancel" => match account {
            AccountLoadState::Unavailable => Err(OPERATION_RESTRICTED),
            AccountLoadState::SignedOut | AccountLoadState::SignedIn(_) => Ok(
                build_account_snapshot(profile, &settings, &account, None, Value::Null),
            ),
        },
        "devices" | "points" => {
            // `devicesUrl` is only populated in memory after a live `device_limit` callback;
            // `points` is only populated after a live `/api/v1/me` fetch. Neither exists cold.
            Err(OPERATION_RESTRICTED)
        }
        "sign-in" => match account {
            AccountLoadState::SignedOut if settings.cloud => Err(NEEDS_HOST),
            _ => Err(OPERATION_RESTRICTED),
        },
        "refresh" | "manage" => match account {
            AccountLoadState::SignedIn(_) if settings.cloud => Err(NEEDS_HOST),
            _ => Err(OPERATION_RESTRICTED),
        },
        "sign-out" => match account {
            AccountLoadState::SignedIn(_) if settings.cloud => Err(NEEDS_HOST),
            AccountLoadState::SignedIn(_) => {
                // Cloud-off sign-out is strictly local (no `/api/oauth/revoke` call).
                oauth::clear(profile);
                check_profile_dir(profile)?;
                check_store_file(&account_file(profile)).map_err(|_| REQUEST_FAILED)?;
                with_profile_state(profile, ProfileState::invalidate_sync_and_backends);
                match remove_account_file(profile) {
                    Ok(()) => Ok(build_account_snapshot(
                        profile,
                        &settings,
                        &AccountLoadState::SignedOut,
                        Some("revoke"),
                        Value::Null,
                    )),
                    Err(_) => {
                        let reloaded = read_account_state(profile);
                        Ok(build_account_snapshot(
                            profile,
                            &settings,
                            &reloaded,
                            Some("storage"),
                            Value::Null,
                        ))
                    }
                }
            }
            AccountLoadState::SignedOut | AccountLoadState::Unavailable => {
                Err(OPERATION_RESTRICTED)
            }
        },
        _ => Err(INVALID_REQUEST),
    }
}

fn is_core_account_action(action: &str) -> bool {
    matches!(
        action,
        "profile"
            | "status"
            | "refresh"
            | "sign-in"
            | "cancel"
            | "sign-out"
            | "manage"
            | "devices"
            | "points"
    )
}

fn parse_account_settings(raw: &Value) -> Result<AccountSettings, &'static str> {
    let map = match raw {
        Value::Null => {
            return Ok(AccountSettings {
                cloud: true,
                hide_account: false,
                remote_enabled: false,
                has_enabled_own_relays: false,
            });
        }
        Value::Object(map) => map,
        _ => return Err(NEEDS_HOST),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(NEEDS_HOST);
    }
    if let Some(version) = map.get("version")
        && json_i64_opt(Some(version)) != Some(1)
    {
        return Err(NEEDS_HOST);
    }

    let cloud = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => opt_bool_field(obj, "enabled", true)?,
        Some(_) => return Err(NEEDS_HOST),
    };

    let hide_account = match map.get("privacy") {
        None | Some(Value::Null) => false,
        Some(Value::Object(obj)) => opt_bool_field(obj, "hideAccount", false)?,
        Some(_) => return Err(NEEDS_HOST),
    };

    let (remote_enabled, has_enabled_own_relays) = match map.get("remote") {
        None | Some(Value::Null) => (false, false),
        Some(Value::Object(obj)) => {
            let enabled = opt_bool_field(obj, "enabled", false)?;
            let own_relays = has_enabled_own_relay(obj)?;
            (enabled, own_relays)
        }
        Some(_) => return Err(NEEDS_HOST),
    };

    Ok(AccountSettings {
        cloud,
        hide_account,
        remote_enabled,
        has_enabled_own_relays,
    })
}

fn has_enabled_own_relay(remote: &Map<String, Value>) -> Result<bool, &'static str> {
    if let Some(list) = remote.get("ownRelays")
        && !list.is_null()
    {
        let arr = list.as_array().ok_or(NEEDS_HOST)?;
        for item in arr {
            let rec = item.as_object().ok_or(NEEDS_HOST)?;
            if opt_bool_field(rec, "enabled", false)? {
                let id_ok = rec
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                let url_ok = rec
                    .get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty());
                if id_ok && url_ok {
                    return Ok(true);
                }
            }
        }
    }
    if let Some(legacy) = remote.get("ownRelay")
        && !legacy.is_null()
    {
        let rec = legacy.as_object().ok_or(NEEDS_HOST)?;
        if opt_bool_field(rec, "enabled", false)?
            && rec
                .get("url")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_local_agents_summary(profile: &Path, raw: &Value) -> Result<Value, &'static str> {
    let empty = json!({});
    let settings_val = if raw.is_null() { &empty } else { raw };
    let frame = match crate::desktop::agents::agents(profile, settings_val) {
        Ok(frame) => frame,
        Err(NEEDS_HOST) => return Err(NEEDS_HOST),
        Err(_) => return Ok(Value::Null),
    };
    let Some(list) = frame.get("agents").and_then(Value::as_array) else {
        return Ok(Value::Null);
    };
    let mut projected = Vec::with_capacity(list.len());
    for entry in list {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let (Some(id), Some(name), Some(state)) = (
            obj.get("id").and_then(Value::as_str),
            obj.get("name").and_then(Value::as_str),
            obj.get("state").and_then(Value::as_str),
        ) else {
            continue;
        };
        projected.push(json!({
            "id": id,
            "name": name,
            "state": state,
        }));
    }
    Ok(Value::Array(projected))
}

fn build_account_snapshot(
    profile: &Path,
    settings: &AccountSettings,
    account: &AccountLoadState,
    problem: Option<&'static str>,
    agents: Value,
) -> Value {
    let revision = with_profile_state(profile, |st| {
        st.account_revision += 1;
        st.account_revision
    });

    let account_val = match account {
        AccountLoadState::SignedOut => json!({
            "state": "signed-out",
            "reason": Value::Null,
            "failure": Value::Null,
        }),
        AccountLoadState::SignedIn(stored) => {
            let mut obj = Map::new();
            obj.insert("state".to_owned(), Value::String("signed-in".to_owned()));
            obj.insert(
                "name".to_owned(),
                stored
                    .profile
                    .name
                    .as_ref()
                    .map_or(Value::Null, |n| Value::String(n.clone())),
            );
            obj.insert(
                "email".to_owned(),
                Value::String(stored.profile.email.clone()),
            );
            obj.insert(
                "subscription".to_owned(),
                Value::String(stored.subscription.clone()),
            );
            obj.insert("points".to_owned(), Value::Null);
            obj.insert("plainText".to_owned(), Value::Bool(stored.plain_text));
            Value::Object(obj)
        }
        AccountLoadState::Unavailable => json!({
            "state": "unavailable",
        }),
    };

    let mut snap = Map::new();
    snap.insert("revision".to_owned(), json!(revision));
    snap.insert("cloud".to_owned(), Value::Bool(settings.cloud));
    snap.insert("hideAccount".to_owned(), Value::Bool(settings.hide_account));
    snap.insert("account".to_owned(), account_val);
    if let Some(p) = problem
        && (p != "refresh" || matches!(account, AccountLoadState::SignedIn(_)))
    {
        snap.insert("problem".to_owned(), Value::String(p.to_owned()));
    }
    snap.insert("agents".to_owned(), agents);
    Value::Object(snap)
}
