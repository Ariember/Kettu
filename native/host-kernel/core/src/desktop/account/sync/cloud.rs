//! Official account service. The worker performs network requests and
//! credential I/O. Only the profile owner applies settings and publishes state.
mod backup;
mod bootstrap;
mod client;
mod envelope;
mod merge;
mod settings;
mod themes;
mod transport;

#[cfg(test)]
mod tests;

use super::*;
use crate::desktop::account::{self, SecretBytes, SystemCredentialCipher, oauth, store, vault};
use envelope::DomainKey;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

type ResultOf<T> = Result<T, &'static str>;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn same_account(profile: &Path, id: &str) -> bool {
    matches!(store::read_account_state(profile), AccountLoadState::SignedIn(a) if a.profile.id == id)
}

fn current(profile: &Path, raw: &Value) -> ResultOf<(AccountSettings, AccountLoadState, String)> {
    let config = account::parse_account_settings(raw)?;
    let onboarding = &raw["onboarding"];
    if !config.cloud
        || (!onboarding.is_null()
            && onboarding["done"] != true
            && !matches!(onboarding["step"].as_str(), Some("sign-in" | "agents")))
    {
        return Err(OPERATION_RESTRICTED);
    }
    let state = store::read_account_state(profile);
    let AccountLoadState::SignedIn(account) = &state else {
        return Err(OPERATION_RESTRICTED);
    };
    let id = normalize_account_id(&account.profile.id).ok_or(OPERATION_RESTRICTED)?;
    if id != account.profile.id {
        return Err(OPERATION_RESTRICTED);
    }
    Ok((config, state, id))
}

pub(super) fn eligible_for_sync(prefs: &SyncPreferences) -> bool {
    if prefs.collections.is_empty() {
        return prefs.settings || prefs.client_prefs;
    }
    prefs.collections.len() == 1 && prefs.collections.contains_key("themes")
}

fn eligible(_profile: &Path, prefs: &SyncPreferences) -> bool {
    eligible_for_sync(prefs)
}

pub(super) fn offers_themes(profile: &Path) -> bool {
    themes::scan(profile).is_ok()
}

struct Binding {
    themes: Option<themes::Files>,
    id: String,
    prefs: SyncPreferences,
    device: String,
    key: SecretBytes,
    state: Value,
    expected_generation: Option<u64>,
    decision: Option<(String, bool)>,
}

fn read_state(profile: &Path, id: &str) -> ResultOf<Value> {
    let Some(bytes) = read_checked_file(
        &sync_account_data_dir(profile, id).join("state.json"),
        MAX_META_FILE_BYTES,
    )
    .map_err(|_| "storage")?
    else {
        return Ok(
            json!({"version":1,"vaultGeneration":0,"cursor":0,"lamport":0,"lastSyncAt":null,
            "usedBytes":null,"quotaBytes":null,"settingsGroups":{},"items":{},"conflicts":[],"stagedExecutables":{}}),
        );
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "storage")?;
    settings::validate_state(&value)?;
    Ok(value)
}

fn preferences(profile: &Path, raw: &Value) -> ResultOf<(String, SyncPreferences)> {
    let (config, state, id) = current(profile, raw)?;
    check_sync_paths_readonly(profile, &id)?;
    let relay_push =
        check_official_backend_for_sync(profile, &config, &state, &SystemCredentialCipher)?;
    let prefs = read_sync_preferences_file(
        &sync_preferences_file(profile, &id),
        &SystemCredentialCipher,
        &id,
    )?
    .unwrap_or_else(|| SyncPreferences::desktop_default(relay_push));
    Ok((id, prefs))
}

pub fn handles_sync(profile: &Path, raw: &Value) -> bool {
    matches!(preferences(profile, raw), Ok((_, p)) if !p.enabled) || active(profile, raw)
}

pub fn failure_snapshot(profile: &Path, raw: &Value, reason: &'static str) -> ResultOf<Value> {
    let (id, prefs) = preferences(profile, raw)?;
    let problem = match reason {
        "account" | "storage" | "permissions" | "conflict" | "network" | "key" => reason,
        _ => "sync",
    };
    snapshot(profile, &id, &prefs, Some(problem))
}

pub fn active(profile: &Path, raw: &Value) -> bool {
    let Ok((id, prefs)) = preferences(profile, raw) else {
        return false;
    };
    prefs.enabled
        && eligible(profile, &prefs)
        && oauth::supported(profile, raw)
        && inspect_sync_key_readonly(profile, &id, &SystemCredentialCipher)
            == SyncKeyInspection::Present
        && matches!(
            inspect_local_meta_readonly(profile, &id),
            LocalMetaResult::Ok(_)
        )
        && read_state(profile, &id).is_ok()
}

fn snapshot(
    profile: &Path,
    id: &str,
    prefs: &SyncPreferences,
    problem: Option<&'static str>,
) -> ResultOf<Value> {
    let LocalMetaResult::Ok(meta) = inspect_local_meta_readonly(profile, id) else {
        return Err(REQUEST_FAILED);
    };
    let has_key = inspect_sync_key_readonly(profile, id, &SystemCredentialCipher)
        == SyncKeyInspection::Present;
    Ok(issue_sync_snapshot(
        profile,
        true,
        Some(id.to_owned()),
        if problem.is_some() {
            "error"
        } else if has_key {
            "ready"
        } else {
            "no-key"
        },
        has_key,
        problem,
        Some(&meta),
        Some(prefs),
        Some(&supported_collections(profile)),
        true,
    ))
}

pub fn service(profile: &Path, raw: &Value, data: &Value) -> ResultOf<Value> {
    if data["action"] == "syncStatus"
        && data.as_object().is_some_and(|o| o.len() == 1)
        && let Ok((id, prefs)) = preferences(profile, raw)
        && prefs.enabled
        && inspect_sync_key_readonly(profile, &id, &SystemCredentialCipher)
            == SyncKeyInspection::Present
    {
        return snapshot(
            profile,
            &id,
            &prefs,
            (!active(profile, raw)).then_some("sync"),
        );
    }
    account::service(profile, raw, data)
}

fn validate_target(domain: &str, name: &str) -> ResultOf<()> {
    if !CONFIG_SYNC_DOMAINS.contains(&domain)
        || name.is_empty()
        || name.len() > 128
        || name == "."
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err("sync");
    }
    Ok(())
}

fn valid_etag(etag: &str) -> bool {
    !etag.is_empty()
        && etag.len() <= 512
        && etag.bytes().all(|b| (33..127).contains(&b))
        && etag != "*"
        && !etag.contains(',')
}

#[derive(PartialEq)]
struct Version {
    etag: String,
    revision: u64,
}

impl Version {
    fn from_item(item: &Value) -> ResultOf<Self> {
        Ok(Self {
            revision: json_safe_u64(&item["revision"])
                .filter(|r| *r > 0)
                .ok_or("sync")?,
            etag: item["etag"]
                .as_str()
                .filter(|s| valid_etag(s))
                .ok_or("sync")?
                .into(),
        })
    }
}

trait Backend {
    fn status(&mut self) -> ResultOf<Value>;
    fn list(&mut self, since: u64) -> ResultOf<Value>;
    fn get(
        &mut self,
        domain: &str,
        group: &str,
        generation: u64,
        version: &Version,
    ) -> ResultOf<Vec<u8>>;
    fn put(
        &mut self,
        domain: &str,
        group: &str,
        generation: u64,
        device: &str,
        etag: Option<&str>,
        bytes: Vec<u8>,
    ) -> ResultOf<Version>;
    fn reset(&mut self) -> ResultOf<(u64, u64)>;
}

const RESET_REVIEW_WINDOW_MS: u64 = 60_000;

struct ResetReviewOutput {
    device_id: String,
    key_hash: String,
    remote_generation: u64,
    cursor: u64,
    used_bytes: u64,
    quota_bytes: Option<u64>,
    item_count: Option<u64>,
}

enum Action {
    Refresh,
    SignOut { cloud_enabled: bool },
    Manage,
    Devices,
    Points,
    Sync,
    Configure,
    Create,
    Fresh,
    Restore,
    Copy,
    Rollback(Value),
    ResetReview,
    ResetVault(account::PendingVaultReset),
}

pub struct Task {
    profile: PathBuf,
    raw: Value,
    id: String,
    zh: bool,
    sync: Option<Binding>,
    local: Value,
    automatic: bool,
    action: Action,
    grant: Option<SyncPreferences>,
    original: Option<SyncPreferences>,
    revision: Option<u64>,
    reset_review: Option<ResetReviewOutput>,
    reset_paused: bool,
    reset_sent: bool,
    reset_completed: bool,
}

pub struct Completed {
    task: Task,
    result: ResultOf<Option<settings::Changes>>,
}

pub struct Outcome {
    pub response: Value,
    pub settings_changed: bool,
    pub retry: bool,
    pub blocked: bool,
    pub signed_out: bool,
}

#[derive(Default)]
pub struct Session(Option<(String, reqwest::blocking::Client)>);

pub struct SignIn {
    profile: PathBuf,
    raw: Value,
    inner: oauth::PreparedSignIn,
}

impl SignIn {
    pub fn prepare(profile: &Path, raw: &Value, zh: bool) -> ResultOf<Self> {
        let inner = oauth::PreparedSignIn::prepare(profile, raw, zh)?;
        Ok(Self {
            profile: profile.to_path_buf(),
            raw: raw.clone(),
            inner,
        })
    }

    pub fn open_browser(&self) -> ResultOf<Value> {
        self.inner.open_browser()?;
        let settings = account::parse_account_settings(&self.raw)?;
        let state = store::read_account_state(&self.profile);
        Ok(account::build_account_snapshot(
            &self.profile,
            &settings,
            &state,
            None,
            Value::Null,
        ))
    }

    pub fn wait_and_finish(self, cancelled: Arc<AtomicBool>) -> ResultOf<Value> {
        self.inner.wait_and_complete(&cancelled);
        let settings = account::parse_account_settings(&self.raw)?;
        let state = store::read_account_state(&self.profile);
        Ok(account::build_account_snapshot(
            &self.profile,
            &settings,
            &state,
            None,
            Value::Null,
        ))
    }

    pub fn cancel(profile: &Path) {
        with_profile_state(profile, |st| {
            if st.sign_in_phase == account::SignInPhase::SigningIn {
                st.sign_in_phase = account::SignInPhase::Idle;
            }
        });
    }
}

fn revision_matches(profile: &Path, id: &str, revision: u64) -> bool {
    with_profile_state(profile, |st| {
        revision != 0
            && revision == st.sync_revision
            && st.last_sync_cloud == Some(true)
            && st.last_sync_account_hash == Some(sync_account_dir_hash(id))
    })
}

fn validate_remote_reset_status(status: &Value) -> ResultOf<(u64, u64, u64, Option<u64>)> {
    if status["proRequired"] == true || status["enabled"] != true {
        return Err(OPERATION_RESTRICTED);
    }
    let generation = json_safe_u64(&status["vaultGeneration"])
        .filter(|n| *n >= 1)
        .ok_or(REQUEST_FAILED)?;
    let cursor = json_safe_u64(&status["cursor"]).ok_or(REQUEST_FAILED)?;
    let used_bytes = json_safe_u64(&status["usedBytes"]).ok_or(REQUEST_FAILED)?;
    let item_count = match status.get("itemCount") {
        None | Some(Value::Null) => None,
        Some(v) => Some(json_safe_u64(v).ok_or(REQUEST_FAILED)?),
    };
    Ok((generation, cursor, used_bytes, item_count))
}

impl Task {
    pub fn prepare(
        profile: &Path,
        raw: &Value,
        settings: &Value,
        request: Option<&Value>,
    ) -> ResultOf<Self> {
        Self::prepare_with_locale(profile, raw, settings, request, false)
    }

    pub fn prepare_with_locale(
        profile: &Path,
        raw: &Value,
        settings: &Value,
        request: Option<&Value>,
        zh: bool,
    ) -> ResultOf<Self> {
        if let Some(data) = request {
            let obj = data.as_object().ok_or(INVALID_REQUEST)?;
            let action = data["action"].as_str().ok_or(INVALID_REQUEST)?;
            if matches!(action, "sign-out" | "manage" | "devices" | "points") {
                if obj.len() != 1 {
                    return Err(INVALID_REQUEST);
                }
                let config = account::parse_account_settings(raw)?;
                let state = store::read_account_state(profile);
                check_profile_dir(profile)?;
                let (id, act) = match action {
                    "sign-out" => match &state {
                        AccountLoadState::SignedIn(acc) => (
                            acc.profile.id.clone(),
                            Action::SignOut {
                                cloud_enabled: config.cloud,
                            },
                        ),
                        AccountLoadState::SignedOut | AccountLoadState::Unavailable => {
                            return Err(OPERATION_RESTRICTED);
                        }
                    },
                    "manage" => match &state {
                        AccountLoadState::SignedIn(acc) if config.cloud => {
                            (acc.profile.id.clone(), Action::Manage)
                        }
                        _ => return Err(OPERATION_RESTRICTED),
                    },
                    "devices" => {
                        let available = config.cloud
                            && matches!(state, AccountLoadState::SignedOut)
                            && with_profile_state(profile, |st| st.devices_url_available);
                        if !available {
                            return Err(OPERATION_RESTRICTED);
                        }
                        (String::new(), Action::Devices)
                    }
                    "points" => match &state {
                        AccountLoadState::SignedIn(acc)
                            if config.cloud
                                && with_profile_state(profile, |st| {
                                    st.limits.as_ref().is_some_and(|(lid, lim)| {
                                        lid == &acc.profile.id && lim.points.is_some()
                                    })
                                }) =>
                        {
                            (acc.profile.id.clone(), Action::Points)
                        }
                        _ => return Err(OPERATION_RESTRICTED),
                    },
                    _ => return Err(INVALID_REQUEST),
                };
                return Ok(Self {
                    profile: profile.into(),
                    raw: raw.clone(),
                    id,
                    zh,
                    sync: None,
                    local: Value::Null,
                    automatic: false,
                    action: act,
                    grant: None,
                    original: None,
                    revision: None,
                    reset_review: None,
                    reset_paused: false,
                    reset_sent: false,
                    reset_completed: false,
                });
            }
        }

        let (_, _, id) = current(profile, raw)?;
        let mut task = Self {
            profile: profile.into(),
            raw: raw.clone(),
            id: id.clone(),
            zh,
            sync: None,
            local: Value::Null,
            automatic: request.is_none(),
            action: Action::Refresh,
            grant: None,
            original: None,
            revision: None,
            reset_review: None,
            reset_paused: false,
            reset_sent: false,
            reset_completed: false,
        };
        if let Some(data) = request {
            let obj = data.as_object().ok_or(INVALID_REQUEST)?;
            let action = data["action"].as_str().ok_or(INVALID_REQUEST)?;
            if action == "refresh" && obj.len() == 1 {
                oauth::preflight_check(profile, raw)?;
                return Ok(task);
            }
            parse_sync_wire_request(action, obj)?;
            if action != "syncResetVault" {
                with_profile_state(profile, |st| st.pending_vault_reset = None);
            }
            let revision = json_safe_u64(&data["revision"]).ok_or(INVALID_REQUEST)?;
            if !revision_matches(profile, &id, revision) {
                return Err(CONFLICT);
            }
            task.revision = Some(revision);
        }
        let (owner, original) = preferences(profile, raw)?;
        if owner != id {
            return Err(CONFLICT);
        }
        let mut selected = original.clone();
        let mut decision = None;
        let data = request.unwrap_or(&Value::Null);
        task.action = match data["action"].as_str() {
            Some("syncCreate") => Action::Create,
            Some("syncCopy") => Action::Copy,
            Some("syncRestore") => Action::Restore,
            Some("syncResetReview") => Action::ResetReview,
            Some("syncResetVault") => {
                let revision = task.revision.ok_or(CONFLICT)?;
                let pending = with_profile_state(profile, |st| st.pending_vault_reset.take())
                    .ok_or(CONFLICT)?;
                if pending.revision != revision
                    || pending.account_id != id
                    || now().saturating_sub(pending.opened_at) >= RESET_REVIEW_WINDOW_MS
                {
                    return Err(CONFLICT);
                }
                Action::ResetVault(pending)
            }
            Some("syncEnableFresh") => {
                let starter = &data["starter"];
                selected = SyncPreferences::desktop_default(original.relay_push);
                selected.auto_trust_handoff = Some(original.auto_trust_handoff == Some(true));
                selected.executable_gate = Some(original.executable_gate != Some(false));
                selected.enabled = true;
                selected.settings = starter["settings"] == true;
                selected.client_prefs = starter["clientPrefs"] == true;
                if starter["themes"] == true {
                    selected.collections.insert("themes".into(), true);
                }
                task.grant = Some(selected.clone());
                Action::Fresh
            }
            Some("syncConfigure") => {
                selected = validate_sync_preferences(&data["preferences"])?;
                task.grant = Some(selected.clone());
                Action::Configure
            }
            Some("syncNow" | "syncRollback") => {
                let has = |name: &str| {
                    data["extras"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == name))
                };
                selected.settings = !has("clientOnly") && !has("collectionsOnly");
                selected.client_prefs = has("clientPrefs");
                selected.layout = has("layout");
                selected.terminal = has("terminal");
                selected.usage = has("usage");
                if !has("collections") {
                    selected.collections.clear();
                } else if selected.collections.is_empty() {
                    return Err(OPERATION_RESTRICTED);
                }
                if has("clientLocal") || has("clientRemote") {
                    if original.collections.contains_key("themes") {
                        selected.collections.insert("themes".into(), true);
                    }
                    let expected = with_profile_state(profile, |st| st.client_review.clone())
                        .ok_or(CONFLICT)?;
                    decision = Some((expected, has("clientLocal")));
                }
                if data["action"] == "syncRollback" {
                    let index = json_safe_u64(&data["backup"]).ok_or(INVALID_REQUEST)? as usize;
                    Action::Rollback(backup::read(profile, &id, index)?)
                } else {
                    Action::Sync
                }
            }
            None if request.is_none() && original.enabled => Action::Sync,
            None if request.is_none() => return Err(OPERATION_RESTRICTED),
            _ => return Err(INVALID_REQUEST),
        };
        let offline = matches!(task.action, Action::Copy | Action::Rollback(_))
            || (matches!(task.action, Action::Configure) && !selected.enabled);
        if !offline {
            oauth::preflight_check(profile, raw)?;
        }
        let exchanges = matches!(
            task.action,
            Action::Sync | Action::Fresh | Action::Rollback(_)
        ) || (matches!(task.action, Action::Configure) && selected.enabled);
        if exchanges && !eligible(profile, &selected) {
            return Err(OPERATION_RESTRICTED);
        }
        if !matches!(
            inspect_local_meta_readonly(profile, &id),
            LocalMetaResult::Ok(_)
        ) {
            return Err(REQUEST_FAILED);
        }
        // Copying the key, revoking automatic sync, and resetting the vault never
        // modify the collection cursor. Pending workspace reviews must not block them.
        let state = if (offline && !exchanges)
            || matches!(task.action, Action::ResetReview | Action::ResetVault(_))
        {
            Value::Null
        } else {
            read_state(profile, &id)?
        };
        let key = if matches!(
            task.action,
            Action::Create | Action::Fresh | Action::Restore
        ) {
            if !SystemCredentialCipher.available()
                || SystemCredentialCipher.plain_text()
                || inspect_sync_key_readonly(profile, &id, &SystemCredentialCipher)
                    != SyncKeyInspection::Missing
                || (!matches!(task.action, Action::Restore) && state["vaultGeneration"] != 0)
            {
                return Err(OPERATION_RESTRICTED);
            }
            if matches!(task.action, Action::Restore) {
                bootstrap::recovery(data["recoveryCode"].as_str().ok_or(INVALID_REQUEST)?)
                    .map_err(|_| INVALID_REQUEST)?
            } else {
                let mut random = vec![0; 32];
                getrandom::fill(&mut random).map_err(|_| REQUEST_FAILED)?;
                SecretBytes::new(random)
            }
        } else {
            vault::sync_key(profile, &id, &SystemCredentialCipher)
                .map_err(|_| OPERATION_RESTRICTED)?
        };
        if let Action::ResetVault(ref pending) = task.action {
            let current_hash = sha256_hex(key.as_bytes());
            let current_device = store::read_device_id(profile).ok().flatten();
            if current_hash != pending.key_hash
                || current_device.as_deref() != Some(pending.device_id.as_str())
            {
                return Err(CONFLICT);
            }
        }
        if exchanges {
            task.local = settings::portable(settings, &selected)?;
        }
        task.original = Some(original);
        let include_themes = exchanges
            && selected.collections.contains_key("themes")
            && !matches!(task.action, Action::Rollback(_))
            && (request.is_none()
                || task.grant.is_some()
                || data["extras"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == "collections")));
        task.sync = Some(Binding {
            themes: include_themes.then(themes::Files::new),
            id,
            prefs: selected,
            key,
            state,
            decision,
            expected_generation: None,
            device: String::new(),
        });
        Ok(task)
    }
    fn execute(
        &mut self,
        session: &mut Session,
        cancelled: &AtomicBool,
    ) -> ResultOf<Option<settings::Changes>> {
        let profile = &self.profile;
        let id = &self.id;
        match &self.action {
            Action::SignOut { cloud_enabled } => {
                if cancelled.load(Ordering::Acquire) {
                    return Err(OPERATION_RESTRICTED);
                }
                let cloud_enabled = *cloud_enabled;
                let refresh_token = if cloud_enabled {
                    match store::read_account_state(profile) {
                        AccountLoadState::SignedIn(stored) => {
                            vault::open_account_token(&stored, &SystemCredentialCipher).ok()
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                oauth::clear(profile);
                check_profile_dir(profile).map_err(|_| "storage")?;
                check_store_file(&store::account_file(profile)).map_err(|_| "storage")?;
                with_profile_state(profile, |st| {
                    st.invalidate_sync_and_backends();
                    st.clear_account_runtime();
                });
                if store::remove_account_file(profile).is_err() {
                    return Err("storage");
                }
                if !cloud_enabled {
                    return Err("revoke");
                }
                match refresh_token {
                    Some(token) if oauth::revoke_token(&self.raw, &token).is_ok() => {
                        return Ok(None);
                    }
                    _ => return Err("revoke"),
                }
            }
            Action::Manage => {
                if cancelled.load(Ordering::Acquire) || !same_account(profile, id) {
                    return Err(OPERATION_RESTRICTED);
                }
                oauth::open_official_page("/account/", self.zh)?;
                return Ok(None);
            }
            Action::Devices => {
                if cancelled.load(Ordering::Acquire) {
                    return Err(OPERATION_RESTRICTED);
                }
                oauth::open_official_page("/account/devices/", self.zh)?;
                return Ok(None);
            }
            Action::Points => {
                if cancelled.load(Ordering::Acquire) || !same_account(profile, id) {
                    return Err(OPERATION_RESTRICTED);
                }
                oauth::open_official_page("/account/points/", self.zh)?;
                return Ok(None);
            }
            _ => {}
        }

        let alive = || !cancelled.load(Ordering::Acquire) && same_account(profile, id);
        let valid = |prefs: &SyncPreferences| {
            alive()
                && preferences(profile, &self.raw)
                    .is_ok_and(|(owner, p)| owner == *id && p == *prefs)
        };
        if !alive() {
            return Err("account");
        }
        let Some(binding) = self.sync.as_mut() else {
            let client = session.client(&self.raw)?;
            transport::Connection::new(client, profile, &self.raw, id)?.refresh()?;
            return Ok(None);
        };
        let original = self.original.as_ref().ok_or("account")?;
        if !valid(original)
            || self
                .revision
                .is_some_and(|r| !revision_matches(profile, id, r))
        {
            return Err("conflict");
        }
        if matches!(self.action, Action::ResetReview) {
            let device_id = bootstrap::device(profile).map_err(|_| "storage")?;
            let key_hash = sha256_hex(binding.key.as_bytes());
            let client = session.client(&self.raw)?;
            let mut backend = transport::Connection::new(client, profile, &self.raw, id)?;
            let status = backend.status()?;
            let (remote_generation, cursor, used_bytes, item_count) =
                validate_remote_reset_status(&status)?;
            let quota_bytes = status.get("quotaBytes").and_then(json_safe_u64);
            if !valid(original)
                || self
                    .revision
                    .is_none_or(|r| !revision_matches(profile, id, r))
            {
                return Err("conflict");
            }
            self.reset_review = Some(ResetReviewOutput {
                device_id,
                key_hash,
                remote_generation,
                cursor,
                used_bytes,
                quota_bytes,
                item_count,
            });
            return Ok(None);
        }
        if let Action::ResetVault(pending) = &self.action {
            let pending = pending.clone();
            let check_scope = |status: &Value| -> ResultOf<()> {
                let (remote_gen, cursor, used, items) = validate_remote_reset_status(status)?;
                let current_device = store::read_device_id(profile).ok().flatten();
                let current_key = vault::sync_key(profile, id, &SystemCredentialCipher)
                    .ok()
                    .map(|k| sha256_hex(k.as_bytes()));
                if now().saturating_sub(pending.opened_at) >= RESET_REVIEW_WINDOW_MS
                    || current_device.as_deref() != Some(pending.device_id.as_str())
                    || current_key.as_deref() != Some(pending.key_hash.as_str())
                    || remote_gen != pending.remote_generation
                    || cursor != pending.cursor
                    || used != pending.used_bytes
                    || items != pending.item_count
                {
                    return Err("conflict");
                }
                Ok(())
            };
            let client = session.client(&self.raw)?;
            let mut backend = transport::Connection::new(client, profile, &self.raw, id)?;
            let status = backend.status()?;
            if !valid(original)
                || self
                    .revision
                    .is_none_or(|r| !revision_matches(profile, id, r))
            {
                return Err("conflict");
            }
            check_scope(&status)?;

            // Persist the pause before sending the single destructive reset request.
            let mut paused = original.clone();
            paused.enabled = false;
            ensure_private_dir(profile, &sync_account_data_dir(profile, id))
                .map_err(|_| "storage")?;
            check_sync_paths_readonly(profile, id)?;
            save_local_grant(
                &sync_preferences_file(profile, id),
                &SystemCredentialCipher,
                id,
                &paused.to_json(),
            )
            .map_err(|_| "storage")?;
            self.reset_paused = true;
            if !alive()
                || self
                    .revision
                    .is_none_or(|r| !revision_matches(profile, id, r))
            {
                return Err("conflict");
            }
            let latest = backend.status()?;
            check_scope(&latest)?;
            self.reset_sent = true;
            let (new_gen, used_after) = backend.reset()?;
            if new_gen <= pending.remote_generation || used_after != 0 {
                return Err("sync");
            }
            self.reset_completed = true;
            let current_key = vault::sync_key(profile, id, &SystemCredentialCipher)
                .ok()
                .map(|k| sha256_hex(k.as_bytes()));
            if current_key.as_deref() != Some(pending.key_hash.as_str()) {
                return Err("conflict");
            }
            let state_path = sync_account_data_dir(profile, id).join("state.json");
            let key_path = profile
                .join("sync")
                .join(format!("sync-key-{}.json", sync_key_hash(id)));
            check_store_file(&state_path).map_err(|_| "storage")?;
            check_store_file(&key_path).map_err(|_| "storage")?;
            match fs::remove_file(&state_path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err("storage"),
            }
            fs::remove_file(&key_path).map_err(|_| "storage")?;
            return Ok(None);
        }
        if let Some(files) = binding.themes.as_mut() {
            *files = themes::scan(profile)?;
            if let Some(theme) = self.local["appearance.colorTheme"].as_str()
                && theme != "kettu"
                && !files.contains_key(theme)
            {
                return Err("conflict");
            }
        }
        match &self.action {
            Action::Copy => {
                bootstrap::copy(&binding.key)?;
                return Ok(None);
            }
            Action::Rollback(values) => {
                let mut selected = json!({});
                for (key, value) in values.as_object().ok_or("storage")? {
                    if self.local.get(key).is_some() {
                        selected[key] = value.clone();
                    }
                }
                if selected.as_object().is_none_or(Map::is_empty) {
                    return Err("storage");
                }
                let patch = settings::patch(&self.local, &selected)?;
                return Ok(Some(settings::Changes {
                    patch,
                    state: binding.state.clone(),
                    pulled: 1,
                    pushed: 0,
                    review: None,
                }));
            }
            _ => {}
        }
        if matches!(
            self.action,
            Action::Create | Action::Fresh | Action::Restore
        ) {
            let client = session.client(&self.raw)?;
            let mut backend = transport::Connection::new(client, profile, &self.raw, id)?;
            let generation = if matches!(self.action, Action::Restore) {
                bootstrap::verify(&mut backend, binding)?
            } else {
                bootstrap::empty_vault(&mut backend)?
            };
            if !valid(original)
                || self
                    .revision
                    .is_none_or(|r| !revision_matches(profile, id, r))
                || read_state(profile, id)? != binding.state
            {
                return Err("conflict");
            }
            if binding.state["vaultGeneration"] != 0
                && binding.state["vaultGeneration"] != generation
            {
                return Err("generation");
            }
            bootstrap::install(profile, id, &binding.key, &SystemCredentialCipher)?;
            binding.expected_generation = Some(generation);
            if !matches!(self.action, Action::Fresh) {
                return Ok(None);
            }
        }
        if let Some(grant) = &self.grant {
            if !valid(original)
                || self
                    .revision
                    .is_none_or(|r| !revision_matches(profile, id, r))
            {
                return Err("conflict");
            }
            ensure_private_dir(profile, &sync_account_data_dir(profile, id))
                .map_err(|_| "storage")?;
            check_sync_paths_readonly(profile, id)?;
            save_local_grant(
                &sync_preferences_file(profile, id),
                &SystemCredentialCipher,
                id,
                &grant.to_json(),
            )
            .map_err(|_| "storage")?;
            if !grant.enabled {
                return Ok(None);
            }
        }
        let expected = self.grant.as_ref().unwrap_or(original);
        binding.device = bootstrap::device(profile).map_err(|_| "storage")?;
        let client = session.client(&self.raw)?;
        let mut backend = transport::Connection::new(client, profile, &self.raw, id)?;
        settings::exchange(binding, &self.local, &mut backend, now(), || {
            valid(expected)
                && eligible(profile, &binding.prefs)
                && binding
                    .themes
                    .as_ref()
                    .is_none_or(|files| themes::scan(profile).as_ref().ok() == Some(files))
                && vault::sync_key(profile, id, &SystemCredentialCipher)
                    .is_ok_and(|key| key.as_bytes() == binding.key.as_bytes())
        })
        .map(Some)
    }

    pub fn run(mut self, session: &mut Session, cancelled: Arc<AtomicBool>) -> Completed {
        let result = self.execute(session, &cancelled);
        Completed { task: self, result }
    }
}

impl Session {
    fn client(&mut self, raw: &Value) -> ResultOf<&reqwest::blocking::Client> {
        let fp = oauth::proxy_fingerprint(raw).map_err(|err| match err {
            "operation_restricted" => "account",
            _ => "network",
        })?;
        if self
            .0
            .as_ref()
            .is_none_or(|(cached_fp, _)| cached_fp != &fp)
        {
            let (client, built_fp) = transport::client(raw)?;
            self.0 = Some((built_fp, client));
        }
        self.0.as_ref().map(|(_, c)| c).ok_or("network")
    }
}

impl Completed {
    pub fn commit(
        self,
        raw: &mut Value,
        settings: &mut Value,
        system_zh: bool,
        launch_zh: Option<bool>,
    ) -> ResultOf<Outcome> {
        let task = self.task;
        let profile = &task.profile;
        if matches!(
            task.action,
            Action::SignOut { .. } | Action::Manage | Action::Devices | Action::Points
        ) {
            let config = account::parse_account_settings(raw)?;
            let state = store::read_account_state(profile);
            if matches!(task.action, Action::SignOut { .. }) {
                let problem = self.result.err();
                let response =
                    account::build_account_snapshot(profile, &config, &state, problem, Value::Null);
                return Ok(Outcome {
                    response,
                    settings_changed: false,
                    retry: false,
                    blocked: false,
                    signed_out: matches!(state, AccountLoadState::SignedOut),
                });
            }
            self.result?;
            let response =
                account::build_account_snapshot(profile, &config, &state, None, Value::Null);
            return Ok(Outcome {
                response,
                settings_changed: false,
                retry: false,
                blocked: false,
                signed_out: false,
            });
        }

        let (config, state, account_id) =
            current(profile, raw).map_err(|_| OPERATION_RESTRICTED)?;
        if account_id != task.id {
            return Err(CONFLICT);
        }
        let Some(binding) = task.sync else {
            let agents = account::read_local_agents_summary(profile, raw);
            let response = account::build_account_snapshot(
                profile,
                &config,
                &state,
                self.result.err().map(|_| "refresh"),
                agents,
            );
            return Ok(Outcome {
                response,
                settings_changed: false,
                retry: false,
                blocked: false,
                signed_out: false,
            });
        };
        let (owner, prefs) = preferences(profile, raw).map_err(|_| CONFLICT)?;
        if matches!(task.action, Action::ResetReview) {
            let mut response = match self.result {
                Ok(_) => {
                    let review = task.reset_review.ok_or(REQUEST_FAILED)?;
                    let LocalMetaResult::Ok(mut meta) =
                        inspect_local_meta_readonly(profile, &binding.id)
                    else {
                        return Err(REQUEST_FAILED);
                    };
                    meta.used_bytes = Some(review.used_bytes);
                    if review.quota_bytes.is_some() {
                        meta.quota_bytes = review.quota_bytes;
                    }
                    let mut snap = issue_sync_snapshot(
                        profile,
                        true,
                        Some(binding.id.clone()),
                        "ready",
                        true,
                        None,
                        Some(&meta),
                        Some(&prefs),
                        Some(&supported_collections(profile)),
                        false,
                    );
                    let next_rev = snap["revision"].as_u64().ok_or(REQUEST_FAILED)?;
                    snap["resetReview"] = json!(true);
                    with_profile_state(profile, |st| {
                        st.pending_vault_reset = Some(account::PendingVaultReset {
                            account_id: binding.id.clone(),
                            device_id: review.device_id,
                            key_hash: review.key_hash,
                            remote_generation: review.remote_generation,
                            cursor: review.cursor,
                            used_bytes: review.used_bytes,
                            item_count: review.item_count,
                            opened_at: now(),
                            revision: next_rev,
                        });
                    });
                    snap
                }
                Err(reason @ (CONFLICT | OPERATION_RESTRICTED)) => return Err(reason),
                Err(reason) => snapshot(
                    profile,
                    &binding.id,
                    &prefs,
                    Some(match reason {
                        "account" | "network" | "storage" | "permissions" | "conflict" | "sync" => {
                            reason
                        }
                        _ => "sync",
                    }),
                )?,
            };
            if response["state"] == "ready" {
                response["resetReview"] = json!(true);
            }
            return Ok(Outcome {
                response,
                settings_changed: false,
                retry: false,
                blocked: false,
                signed_out: false,
            });
        }
        if matches!(task.action, Action::ResetVault(_)) {
            let response = match self.result {
                Ok(_) => {
                    let mut snap = issue_sync_snapshot(
                        profile,
                        true,
                        Some(binding.id.clone()),
                        "no-key",
                        false,
                        None,
                        None,
                        None,
                        None,
                        false,
                    );
                    snap["resetCompleted"] = json!(true);
                    snap
                }
                Err(reason)
                    if !task.reset_paused && matches!(reason, CONFLICT | OPERATION_RESTRICTED) =>
                {
                    return Err(reason);
                }
                Err(reason) => {
                    let problem = if task.reset_completed {
                        "reset-local"
                    } else if task.reset_sent {
                        "reset-unknown"
                    } else if task.reset_paused {
                        "reset-cancelled"
                    } else {
                        match reason {
                            "account" | "network" | "storage" | "permissions" | "conflict"
                            | "sync" => reason,
                            _ => "sync",
                        }
                    };
                    snapshot(profile, &binding.id, &prefs, Some(problem))?
                }
            };
            return Ok(Outcome {
                response,
                settings_changed: false,
                retry: false,
                blocked: false,
                signed_out: false,
            });
        }

        let mut settings_changed = false;
        let mut review = None;
        let applied = self.result.and_then(|changes| {
            if owner != task.id
                || task.grant.as_ref().or(task.original.as_ref()) != Some(&prefs)
                || !vault::sync_key(profile, &task.id, &SystemCredentialCipher)
                    .is_ok_and(|k| k.as_bytes() == binding.key.as_bytes())
            {
                return Err("conflict");
            }
            let Some(changes) = changes else {
                return Ok(None);
            };
            if (!binding.device.is_empty()
                && store::read_device_id(profile).ok().flatten().as_ref() != Some(&binding.device))
                || read_state(profile, &task.id)? != binding.state
                || binding
                    .themes
                    .as_ref()
                    .is_some_and(|files| themes::scan(profile).as_ref().ok() != Some(files))
                || task.local != settings::portable(settings, &binding.prefs)?
            {
                return Err("conflict");
            }
            if changes.review.is_some() {
                review = changes.review;
                return Err("conflict");
            }
            let bytes = serde_json::to_vec(&changes.state).map_err(|_| "storage")?;
            if bytes.len() as u64 > MAX_META_FILE_BYTES {
                return Err("storage");
            }
            ensure_private_dir(profile, &sync_account_data_dir(profile, &task.id))
                .map_err(|_| "storage")?;
            themes::install(profile, &binding, &changes.state, || {
                preferences(profile, raw).is_ok_and(|(owner, p)| owner == task.id && p == prefs)
                    && read_state(profile, &task.id).is_ok_and(|state| state == binding.state)
                    && vault::sync_key(profile, &task.id, &SystemCredentialCipher)
                        .is_ok_and(|key| key.as_bytes() == binding.key.as_bytes())
            })?;
            if !changes.patch.is_null() {
                backup::backup(
                    profile,
                    &binding.id,
                    &task.local,
                    task.automatic,
                    changes.pulled,
                )?;
                let (_, next) = crate::desktop::settings::service(
                    profile,
                    raw,
                    settings,
                    &json!({"action":"patch","patch":changes.patch}),
                    system_zh,
                    launch_zh,
                )
                .map_err(|_| "sync")?;
                (*raw, *settings) = next.ok_or("sync")?;
                settings_changed = true;
            }
            if !matches!(task.action, Action::Rollback(_)) {
                let state_path = sync_account_data_dir(profile, &binding.id).join("state.json");
                store::write_file_atomic(&state_path, &bytes).map_err(|_| "storage")?;
            }
            Ok(Some((changes.pulled, changes.pushed)))
        });
        let problem = applied.as_ref().err().copied();
        let mut response = snapshot(
            profile,
            &binding.id,
            &prefs,
            match problem {
                Some(
                    "account" | "network" | "generation" | "storage" | "sync" | "permissions"
                    | "conflict" | "vault-not-empty" | "clipboard" | "key",
                ) => problem,
                Some(_) => Some("sync"),
                None => None,
            },
        )?;
        let pending = review.is_some();
        if let Some((fingerprint, summary)) = review {
            with_profile_state(profile, |st| st.client_review = Some(fingerprint));
            response["clientConflict"] = summary;
        }
        if let Ok(counts) = applied {
            match task.action {
                Action::Copy => response["copied"] = json!(true),
                Action::Rollback(_) => response["rolledBack"] = json!(true),
                _ => {
                    if let Some((pulled, pushed)) = counts {
                        response["pulled"] = json!(pulled);
                        response["pushed"] = json!(pushed);
                    }
                }
            }
        }
        let retry = !pending && matches!(problem, Some("network" | "conflict"));
        Ok(Outcome {
            response,
            settings_changed,
            retry,
            blocked: problem.is_some() && !retry,
            signed_out: false,
        })
    }
}
