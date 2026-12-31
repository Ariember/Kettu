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
    let id = normalize_account_id(&account.profile.id).ok_or(NEEDS_HOST)?;
    if id != account.profile.id {
        return Err(NEEDS_HOST);
    }
    Ok((config, state, id))
}

fn eligible(_profile: &Path, prefs: &SyncPreferences) -> bool {
    if prefs.collections.is_empty() {
        return prefs.settings || prefs.client_prefs;
    }
    prefs.collections.len() == 1 && prefs.collections.contains_key("themes")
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
    if config.remote_enabled || raw.pointer("/hosting/enabled") == Some(&Value::Bool(true)) {
        return Err(NEEDS_HOST);
    }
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
}

enum Action {
    Refresh,
    Sync,
    Configure,
    Create,
    Fresh,
    Restore,
    Copy,
    Rollback(Value),
}

pub struct Task {
    profile: PathBuf,
    raw: Value,
    id: String,
    sync: Option<Binding>,
    local: Value,
    automatic: bool,
    action: Action,
    grant: Option<SyncPreferences>,
    original: Option<SyncPreferences>,
    revision: Option<u64>,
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
    pub handoff: bool,
}

#[derive(Default)]
pub struct Session(Option<reqwest::blocking::Client>);

fn revision_matches(profile: &Path, id: &str, revision: u64) -> bool {
    with_profile_state(profile, |st| {
        revision != 0
            && revision == st.sync_revision
            && st.last_sync_cloud == Some(true)
            && st.last_sync_account_hash == Some(sync_account_dir_hash(id))
    })
}

impl Task {
    pub fn prepare(
        profile: &Path,
        raw: &Value,
        settings: &Value,
        request: Option<&Value>,
    ) -> ResultOf<Self> {
        let (_, _, id) = current(profile, raw)?;
        let mut task = Self {
            profile: profile.into(),
            raw: raw.clone(),
            id: id.clone(),
            sync: None,
            local: Value::Null,
            automatic: request.is_none(),
            action: Action::Refresh,
            grant: None,
            original: None,
            revision: None,
        };
        if let Some(data) = request {
            let obj = data.as_object().ok_or(INVALID_REQUEST)?;
            let action = data["action"].as_str().ok_or(INVALID_REQUEST)?;
            if action == "refresh" && obj.len() == 1 {
                return if oauth::supported(profile, raw) {
                    Ok(task)
                } else {
                    Err(NEEDS_HOST)
                };
            }
            parse_sync_wire_request(action, obj)?;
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
            _ => return Err(NEEDS_HOST),
        };
        let offline = matches!(task.action, Action::Copy | Action::Rollback(_))
            || (matches!(task.action, Action::Configure) && !selected.enabled);
        if !offline && !oauth::supported(profile, raw) {
            return Err(NEEDS_HOST);
        }
        let exchanges = matches!(
            task.action,
            Action::Sync | Action::Fresh | Action::Rollback(_)
        ) || (matches!(task.action, Action::Configure) && selected.enabled);
        if exchanges && !eligible(profile, &selected) {
            return Err(NEEDS_HOST);
        }
        if !matches!(
            inspect_local_meta_readonly(profile, &id),
            LocalMetaResult::Ok(_)
        ) {
            return Err(REQUEST_FAILED);
        }
        // Copying the key and revoking automatic sync never modify the
        // collection cursor. Pending workspace reviews must not prevent either.
        let state = if offline && !exchanges {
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
            let client = session.client()?;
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
            let client = session.client()?;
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
        let client = session.client()?;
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
    fn client(&mut self) -> ResultOf<&reqwest::blocking::Client> {
        if self.0.is_none() {
            self.0 = Some(transport::client()?);
        }
        self.0.as_ref().ok_or("network")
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
        let (config, state, account_id) =
            current(profile, raw).map_err(|_| OPERATION_RESTRICTED)?;
        if account_id != task.id {
            return Err(CONFLICT);
        }
        let Some(binding) = task.sync else {
            let agents =
                account::read_local_agents_summary(profile, raw).map_err(|_| REQUEST_FAILED)?;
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
                handoff: false,
            });
        };
        let (owner, prefs) = preferences(profile, raw).map_err(|_| CONFLICT)?;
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
        let handoff = problem == Some(NEEDS_HOST);
        let mut response = snapshot(
            profile,
            &binding.id,
            &prefs,
            match problem {
                Some(NEEDS_HOST) => Some("conflict"),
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
            handoff,
        })
    }
}
