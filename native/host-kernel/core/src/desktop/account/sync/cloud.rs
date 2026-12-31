//! Native official account service and incremental encrypted settings sync.
//! Host-only destinations, workspace review and initial vault setup remain
//! delegated. Network work runs on a worker. The profile owner commits replies.
mod envelope;
mod settings;
mod transport;

#[cfg(test)]
mod tests;

use super::*;
use crate::desktop::account::{self, SecretBytes, SystemCredentialCipher, oauth, store, vault};
use envelope::SettingsKey;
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

fn eligible(prefs: &SyncPreferences) -> bool {
    prefs.settings
        && !prefs.client_prefs
        && !prefs.layout
        && !prefs.usage
        && !prefs.terminal
        && prefs.collections.is_empty()
}

struct Binding {
    id: String,
    prefs: SyncPreferences,
    device: String,
    key: SecretBytes,
    state: Value,
}

fn read_state(profile: &Path, id: &str) -> ResultOf<Value> {
    let bytes = read_checked_file(
        &sync_account_data_dir(profile, id).join("state.json"),
        MAX_META_FILE_BYTES,
    )
    .map_err(|_| "storage")?
    .ok_or(NEEDS_HOST)?;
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
    check_official_backend_for_sync(profile, &config, &state, &SystemCredentialCipher)?;
    let prefs = read_sync_preferences_file(
        &sync_preferences_file(profile, &id),
        &SystemCredentialCipher,
        &id,
    )?
    .ok_or(NEEDS_HOST)?;
    Ok((id, prefs))
}

fn bind(profile: &Path, raw: &Value) -> ResultOf<Binding> {
    let (id, prefs) = preferences(profile, raw)?;
    if !prefs.enabled || !eligible(&prefs) || !oauth::supported(profile, raw) {
        return Err(NEEDS_HOST);
    }
    let device = store::read_device_id(profile)?.ok_or(NEEDS_HOST)?;
    let state = read_state(profile, &id)?;
    let key = vault::sync_key(profile, &id, &SystemCredentialCipher).map_err(|_| NEEDS_HOST)?;
    if !matches!(
        inspect_local_meta_readonly(profile, &id),
        LocalMetaResult::Ok(meta) if meta.backups.len() < SYNC_MAX_BACKUPS
    ) {
        return Err(NEEDS_HOST);
    }
    Ok(Binding {
        id,
        prefs,
        device,
        key,
        state,
    })
}

/// Encrypted preferences alone need not keep the host alive. Only claim
/// grants whose owner, selected destination and contents can be verified.
pub fn handles_sync(profile: &Path, raw: &Value) -> bool {
    matches!(preferences(profile, raw), Ok((_, p)) if !p.enabled) || active(profile, raw)
}

pub fn active(profile: &Path, raw: &Value) -> bool {
    bind(profile, raw).is_ok()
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
    Ok(issue_sync_snapshot(
        profile,
        true,
        Some(id.to_owned()),
        if problem.is_some() { "error" } else { "ready" },
        true,
        problem,
        Some(&meta),
        Some(prefs),
        Some(&supported_collections(profile)),
        false,
    ))
}

pub fn service(profile: &Path, raw: &Value, data: &Value) -> ResultOf<Value> {
    if data["action"] == "syncStatus"
        && data.as_object().is_some_and(|o| o.len() == 1)
        && let Ok(binding) = bind(profile, raw)
    {
        return snapshot(profile, &binding.id, &binding.prefs, None);
    }
    account::service(profile, raw, data)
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

trait Backend {
    fn status(&mut self) -> ResultOf<Value>;
    fn list(&mut self, since: u64) -> ResultOf<Value>;
    fn get(&mut self, group: &str, generation: u64, version: &Version) -> ResultOf<Vec<u8>>;
    fn put(
        &mut self,
        group: &str,
        generation: u64,
        device: &str,
        etag: &str,
        bytes: Vec<u8>,
    ) -> ResultOf<Version>;
}

pub struct Task {
    profile: PathBuf,
    raw: Value,
    id: String,
    sync: Option<Binding>,
    local: Value,
    automatic: bool,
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

impl Task {
    /// Validate a user action or an automatic pull before launching a worker.
    pub fn prepare(
        profile: &Path,
        raw: &Value,
        settings: &Value,
        request: Option<&Value>,
    ) -> ResultOf<Self> {
        let automatic = request.is_none();
        if let Some(data) = request {
            let obj = data.as_object().ok_or(INVALID_REQUEST)?;
            match data["action"].as_str() {
                Some("refresh") if obj.len() == 1 => {
                    let (_, _, id) = current(profile, raw)?;
                    if !oauth::supported(profile, raw) {
                        return Err(NEEDS_HOST);
                    }
                    return Ok(Self {
                        profile: profile.into(),
                        raw: raw.clone(),
                        id,
                        sync: None,
                        local: Value::Null,
                        automatic,
                    });
                }
                Some("syncNow") => {
                    parse_sync_wire_request("syncNow", obj)?;
                    if data
                        .get("extras")
                        .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
                    {
                        return Err(NEEDS_HOST);
                    }
                }
                _ => return Err(NEEDS_HOST),
            }
        }
        let binding = bind(profile, raw).map_err(|_| NEEDS_HOST)?;
        if let Some(data) = request {
            let valid = with_profile_state(profile, |st| {
                st.sync_revision != 0
                    && data["revision"] == st.sync_revision
                    && st.last_sync_cloud == Some(true)
                    && st.last_sync_account_hash == Some(sync_account_dir_hash(&binding.id))
            });
            if !valid {
                return Err(CONFLICT);
            }
        }
        Ok(Self {
            profile: profile.into(),
            raw: raw.clone(),
            id: binding.id.clone(),
            sync: Some(binding),
            local: settings::portable(settings)?,
            automatic,
        })
    }

    pub fn run(self, session: &mut Session, cancelled: Arc<AtomicBool>) -> Completed {
        let result = (|| {
            if cancelled.load(Ordering::Acquire) {
                return Err("account");
            }
            if session.0.is_none() {
                session.0 = Some(transport::client()?);
            }
            let client = session.0.as_ref().ok_or("network")?;
            let mut remote =
                transport::Connection::new(client, &self.profile, &self.raw, &self.id)?;
            if let Some(binding) = &self.sync {
                settings::exchange(binding, &self.local, &mut remote, now(), || {
                    !cancelled.load(Ordering::Acquire)
                        && same_account(&self.profile, &self.id)
                        && preferences(&self.profile, &self.raw)
                            .is_ok_and(|(id, p)| id == self.id && p == binding.prefs)
                })
                .map(Some)
            } else {
                remote.refresh()?;
                Ok(None)
            }
        })();
        Completed { task: self, result }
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
        let fresh = bind(profile, raw).map_err(|_| CONFLICT)?;
        if fresh.id != task.id
            || fresh.prefs != binding.prefs
            || fresh.device != binding.device
            || fresh.key.as_bytes() != binding.key.as_bytes()
            || fresh.state != binding.state
        {
            return Err(CONFLICT);
        }
        let mut settings_changed = false;
        let applied = self.result.and_then(|changes| {
            let changes = changes.ok_or("sync")?;
            let updated = !changes.patch.is_null();
            if updated {
                if task.local != settings::portable(settings)? {
                    return Err("conflict");
                }
                settings::backup(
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
            let state_path = sync_account_data_dir(profile, &binding.id).join("state.json");
            let bytes = serde_json::to_vec(&changes.state).map_err(|_| "storage")?;
            if bytes.len() as u64 > MAX_META_FILE_BYTES {
                return Err("storage");
            }
            store::write_file_atomic(&state_path, &bytes).map_err(|_| "storage")?;
            Ok((changes.pulled, changes.pushed))
        });
        let problem = applied.as_ref().err().copied();
        let handoff = problem == Some(NEEDS_HOST);
        let mut response = snapshot(
            profile,
            &binding.id,
            &binding.prefs,
            if handoff { Some("conflict") } else { problem },
        )?;
        if let Ok((pulled, pushed)) = applied {
            response["pulled"] = json!(pulled);
            response["pushed"] = json!(pushed);
        }
        let retry = matches!(problem, Some("network" | "conflict"));
        Ok(Outcome {
            response,
            settings_changed,
            retry,
            blocked: problem.is_some() && !retry,
            handoff,
        })
    }
}
