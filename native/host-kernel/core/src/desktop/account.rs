//! Desktop `account` service and background cloud worker.
//!
//! Handles account profile/status snapshots, OAuth PKCE sign-in, token refresh,
//! sign-out revocation, official account page launch, authorization checks,
//! encrypted config sync, vault reset, official sync backend selection, and OS
//! credential vault primitives in pure Rust.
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
//! - Network, browser launch, and async sync actions are executed off the UI
//!   and broker threads via `account::cloud::Task` and `account::cloud::SignIn`.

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
    AccountLoadState, INVALID_REQUEST, OPERATION_RESTRICTED, REQUEST_FAILED, UNSUPPORTED_OP,
    account_file, check_profile_dir, check_store_file, json_i64_opt, opt_bool_field,
    read_account_state, remove_account_file,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OwnRelayEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) url: String,
    pub(crate) pin: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct AccountSettings {
    pub(crate) cloud: bool,
    pub(crate) hide_account: bool,
    pub(crate) own_relays: Vec<OwnRelayEntry>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SignInPhase {
    #[default]
    Idle,
    SigningIn,
    Saving,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AccountLimits {
    pub(crate) plan_name: Option<String>,
    pub(crate) max_devices: Option<u64>,
    pub(crate) max_storage_bytes: Option<u64>,
    pub(crate) devices: Option<u64>,
    pub(crate) storage_bytes: Option<u64>,
    pub(crate) points: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingVaultReset {
    pub(crate) account_id: String,
    pub(crate) device_id: String,
    pub(crate) key_hash: String,
    pub(crate) remote_generation: u64,
    pub(crate) cursor: u64,
    pub(crate) used_bytes: u64,
    pub(crate) item_count: Option<u64>,
    pub(crate) opened_at: u64,
    pub(crate) revision: u64,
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
    pub(crate) pending_vault_reset: Option<PendingVaultReset>,
    pub(crate) backends_revision: u64,
    pub(crate) last_backends_owner: Option<Option<String>>,
    pub(crate) sign_in_phase: SignInPhase,
    pub(crate) signed_out_reason: Option<&'static str>,
    pub(crate) signed_out_failure: Option<&'static str>,
    pub(crate) devices_url_available: bool,
    pub(crate) limits: Option<(String, AccountLimits)>,
}

impl ProfileState {
    pub(crate) fn invalidate_sync(&mut self) {
        self.last_sync_cloud = None;
        self.last_sync_account_hash = None;
        self.last_backup_count = None;
        self.backup_ids.clear();
        self.client_review = None;
        self.pending_vault_reset = None;
    }

    pub(crate) fn invalidate_sync_and_backends(&mut self) {
        self.invalidate_sync();
        self.last_backends_owner = None;
    }

    pub(crate) fn clear_account_runtime(&mut self) {
        self.sign_in_phase = SignInPhase::Idle;
        self.signed_out_reason = None;
        self.signed_out_failure = None;
        self.devices_url_available = false;
        self.limits = None;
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
    let state = profile_states()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    if resume.revision.is_some_and(|n| !valid(n))
        || resume.sync.as_ref().is_some_and(|sync| {
            !valid(sync.revision)
                || sync.account_hash.as_ref().is_some_and(|value| {
                    sync.cloud != Some(true)
                        || value.len() != 32
                        || !value
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                })
                || (sync.backup_count.is_some() && sync.account_hash.is_none())
        })
    {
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

/// Executes a synchronous desktop `account` service request against `profile` and raw `settings.json`.
///
/// Handles read-only snapshots (`profile`, `status`, `syncStatus`, `syncBackends`), `cancel`,
/// cloud-off local `sign-out`, offline `syncConfigure`, official backend selection, strict wire
/// validation, and authorization guards. Network, browser launch, and async sync actions are
/// driven off-thread through `account::cloud::Task` and `account::cloud::SignIn`.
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
        return sync::handle_takeover_bot(profile, obj);
    }
    if action == "syncCompare" {
        return sync::handle_sync_compare(profile, obj);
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
            let agents = read_local_agents_summary(profile, raw);
            Ok(build_account_snapshot(
                profile, &settings, &account, None, agents,
            ))
        }
        "cancel" => match account {
            AccountLoadState::Unavailable => Err(OPERATION_RESTRICTED),
            AccountLoadState::SignedOut | AccountLoadState::SignedIn(_) => {
                with_profile_state(profile, |st| {
                    if st.sign_in_phase == SignInPhase::SigningIn {
                        st.sign_in_phase = SignInPhase::Idle;
                    }
                });
                Ok(build_account_snapshot(
                    profile,
                    &settings,
                    &account,
                    None,
                    Value::Null,
                ))
            }
        },
        "devices" => {
            let available = settings.cloud
                && matches!(account, AccountLoadState::SignedOut)
                && with_profile_state(profile, |st| st.devices_url_available);
            if available {
                Err(UNSUPPORTED_OP)
            } else {
                Err(OPERATION_RESTRICTED)
            }
        }
        "points" => {
            let available = settings.cloud
                && matches!(&account, AccountLoadState::SignedIn(stored)
                if with_profile_state(profile, |st| {
                    st.limits.as_ref().is_some_and(|(id, lim)| {
                        id == &stored.profile.id && lim.points.is_some()
                    })
                }));
            if available {
                Err(UNSUPPORTED_OP)
            } else {
                Err(OPERATION_RESTRICTED)
            }
        }
        "sign-in" => match account {
            AccountLoadState::SignedOut if settings.cloud => Err(UNSUPPORTED_OP),
            _ => Err(OPERATION_RESTRICTED),
        },
        "refresh" | "manage" => match account {
            AccountLoadState::SignedIn(_) if settings.cloud => Err(UNSUPPORTED_OP),
            _ => Err(OPERATION_RESTRICTED),
        },
        "sign-out" => {
            let signing_in = with_profile_state(profile, |st| {
                if st.sign_in_phase == SignInPhase::SigningIn {
                    st.sign_in_phase = SignInPhase::Idle;
                    true
                } else {
                    false
                }
            });
            if signing_in {
                return Ok(build_account_snapshot(
                    profile,
                    &settings,
                    &AccountLoadState::SignedOut,
                    None,
                    Value::Null,
                ));
            }
            match account {
                AccountLoadState::SignedIn(_) if settings.cloud => Err(UNSUPPORTED_OP),
                AccountLoadState::SignedIn(_) => {
                    // Cloud-off sign-out is strictly local (no `/api/oauth/revoke` call).
                    oauth::clear(profile);
                    check_profile_dir(profile)?;
                    check_store_file(&account_file(profile)).map_err(|_| REQUEST_FAILED)?;
                    with_profile_state(profile, |st| {
                        st.invalidate_sync_and_backends();
                        st.clear_account_runtime();
                    });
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
            }
        }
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
                own_relays: Vec::new(),
            });
        }
        Value::Object(map) => map,
        _ => return Err(REQUEST_FAILED),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(REQUEST_FAILED);
    }
    if let Some(version) = map.get("version")
        && json_i64_opt(Some(version)) != Some(1)
    {
        return Err(REQUEST_FAILED);
    }

    let cloud = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => opt_bool_field(obj, "enabled", true)?,
        Some(_) => return Err(REQUEST_FAILED),
    };

    let hide_account = match map.get("privacy") {
        None | Some(Value::Null) => false,
        Some(Value::Object(obj)) => opt_bool_field(obj, "hideAccount", false)?,
        Some(_) => return Err(REQUEST_FAILED),
    };

    let own_relays = match map.get("remote") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(obj)) => {
            let _ = opt_bool_field(obj, "enabled", false)?;
            parse_enabled_own_relays(obj)?
        }
        Some(_) => return Err(REQUEST_FAILED),
    };

    Ok(AccountSettings {
        cloud,
        hide_account,
        own_relays,
    })
}

fn parse_enabled_own_relays(
    remote: &Map<String, Value>,
) -> Result<Vec<OwnRelayEntry>, &'static str> {
    let mut relays = Vec::new();
    if let Some(list) = remote.get("ownRelays")
        && !list.is_null()
    {
        let arr = list.as_array().ok_or(REQUEST_FAILED)?;
        for item in arr {
            let rec = item.as_object().ok_or(REQUEST_FAILED)?;
            if !opt_bool_field(rec, "enabled", false)? {
                continue;
            }
            let Some(id) = rec
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(url) = rec
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = rec
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(url)
                .to_owned();
            let pin = rec
                .get("pin")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            relays.push(OwnRelayEntry {
                id: id.to_owned(),
                name,
                url: url.to_owned(),
                pin,
            });
        }
    }
    if relays.is_empty()
        && let Some(legacy) = remote.get("ownRelay")
        && !legacy.is_null()
    {
        let rec = legacy.as_object().ok_or(REQUEST_FAILED)?;
        if opt_bool_field(rec, "enabled", false)?
            && let Some(url) = rec
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let name = rec
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(url)
                .to_owned();
            let pin = rec
                .get("pin")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            relays.push(OwnRelayEntry {
                id: "default".to_owned(),
                name,
                url: url.to_owned(),
                pin,
            });
        }
    }
    Ok(relays)
}

fn read_local_agents_summary(profile: &Path, raw: &Value) -> Value {
    let empty = json!({});
    let settings_val = if raw.is_null() { &empty } else { raw };
    let Ok(frame) = crate::desktop::agents::agents(profile, settings_val) else {
        return Value::Null;
    };
    let Some(list) = frame.get("agents").and_then(Value::as_array) else {
        return Value::Null;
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
    Value::Array(projected)
}

fn build_account_snapshot(
    profile: &Path,
    settings: &AccountSettings,
    account: &AccountLoadState,
    problem: Option<&'static str>,
    agents: Value,
) -> Value {
    let (revision, phase, reason, failure, devices_url_available, limits) =
        with_profile_state(profile, |st| {
            st.account_revision += 1;
            (
                st.account_revision,
                st.sign_in_phase,
                st.signed_out_reason,
                st.signed_out_failure,
                st.devices_url_available,
                st.limits.clone(),
            )
        });

    let account_val = if phase == SignInPhase::Saving {
        json!({ "state": "saving" })
    } else if phase == SignInPhase::SigningIn {
        json!({ "state": "signing-in" })
    } else {
        match account {
            AccountLoadState::SignedOut => {
                let mut obj = Map::new();
                obj.insert("state".to_owned(), Value::String("signed-out".to_owned()));
                obj.insert(
                    "reason".to_owned(),
                    reason.map_or(Value::Null, |r| Value::String(r.to_owned())),
                );
                obj.insert(
                    "failure".to_owned(),
                    failure.map_or(Value::Null, |f| Value::String(f.to_owned())),
                );
                if settings.cloud && devices_url_available {
                    obj.insert("manageDevices".to_owned(), Value::Bool(true));
                }
                Value::Object(obj)
            }
            AccountLoadState::SignedIn(stored) => {
                let active_limits = limits
                    .filter(|(id, _)| id == &stored.profile.id)
                    .map(|(_, lim)| lim);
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
                if let Some(lim) = &active_limits {
                    if let Some(plan) = &lim.plan_name {
                        obj.insert("plan".to_owned(), Value::String(plan.clone()));
                    }
                    if let Some(devices) = lim.devices {
                        obj.insert("devices".to_owned(), json!(devices));
                    }
                    if let Some(max_devices) = lim.max_devices {
                        obj.insert("maxDevices".to_owned(), json!(max_devices));
                    }
                    if let Some(storage) = lim.storage_bytes {
                        obj.insert("storageBytes".to_owned(), json!(storage));
                    }
                    if let Some(max_storage) = lim.max_storage_bytes {
                        obj.insert("maxStorageBytes".to_owned(), json!(max_storage));
                    }
                }
                obj.insert(
                    "points".to_owned(),
                    active_limits
                        .and_then(|l| l.points)
                        .map_or(Value::Null, |p| json!(p)),
                );
                obj.insert("plainText".to_owned(), Value::Bool(stored.plain_text));
                Value::Object(obj)
            }
            AccountLoadState::Unavailable => json!({
                "state": "unavailable",
            }),
        }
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
