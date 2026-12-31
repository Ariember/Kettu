//! Single-index edits while the broker holds the profile lock. Active handles
//! are capabilities of this connection. Archived handles never grant file access.

use super::*;
use serde_json::json;
use std::io::Write;

mod projects;
mod sessions;
pub use sessions::{prepared,turn};

const INVALID: &str = "invalid_request";
const HOST: &str = "needs_host";
const FAILED: &str = "request_failed";
const RESTRICTED: &str = "operation_restricted";
type ResultOf<T> = Result<T, &'static str>;
type Handles = [(String, String)];

// Only a local sidecar can exchange this header. The current catalog must
// still authorize each saved handle at the same archive timestamp.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Management {
    archived_projects: HashMap<String, (u64, String)>,
    archived_sessions: HashMap<String, (u64, String)>,
    cursors: Vec<String>,
}

impl Management {
    pub fn is_empty(&self) -> bool {
        self.archived_projects.is_empty()
            && self.archived_sessions.is_empty()
            && self.cursors.is_empty()
    }

    pub fn archived_session(&self, handle: &str) -> Option<&str> {
        self.archived_sessions
            .iter()
            .find_map(|(id, (_, h))| (h == handle).then_some(id.as_str()))
    }
}

struct Index<'a> {
    profile: &'a Path,
    name: &'static str,
    limit: usize,
    original: Option<Vec<u8>>,
    value: Value,
}

fn index_bytes(profile: &Path, name: &str, limit: usize) -> ResultOf<Option<Vec<u8>>> {
    validate_profile_root(profile)?;
    let Some((path, meta)) = probe_rel_entry(profile, &["state", name])? else {
        return Ok(None);
    };
    if meta.len() > limit as u64 {
        return Err(HOST);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    open_safe_regular_file(&path, &meta)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FAILED)?;
    if bytes.len() > limit {
        return Err(HOST);
    }
    Ok(Some(bytes))
}

impl<'a> Index<'a> {
    fn read(profile: &'a Path, name: &'static str, limit: usize, empty: Value) -> ResultOf<Self> {
        let original = index_bytes(profile, name, limit)?;
        let value = match &original {
            Some(bytes) => serde_json::from_slice(bytes).map_err(|_| HOST)?,
            None => empty,
        };
        Ok(Self {
            profile,
            name,
            limit,
            original,
            value,
        })
    }

    fn projects(profile: &'a Path) -> ResultOf<Self> {
        Self::read(
            profile,
            "projects.json",
            MAX_PROJECTS_JSON_BYTES,
            json!({"version":1,"projects":[]}),
        )
    }

    fn sessions(profile: &'a Path) -> ResultOf<Self> {
        Self::read(
            profile,
            "sessions.json",
            MAX_SESSIONS_JSON_BYTES,
            json!({"version":1,"sessions":[]}),
        )
    }

    fn save(&self) -> ResultOf<()> {
        let bytes = serde_json::to_vec(&self.value).map_err(|_| FAILED)?;
        if bytes.len() > self.limit {
            return Err(FAILED);
        }
        // An external edit or a redirected directory must not be replaced by
        // the copy read at the beginning of this request.
        let _guard = (self.name == "sessions.json").then(session_write_guard).transpose()?;
        if index_bytes(self.profile, self.name, self.limit)? != self.original {
            return Err("conflict");
        }
        if self.original.as_ref() == Some(&bytes) {
            return Ok(());
        }
        let dir = self.profile.join("state");
        if probe_rel_entry(self.profile, &["state"])?.is_none() {
            fs::create_dir(&dir).map_err(|_| FAILED)?;
        }
        let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|_| FAILED)?;
        temp.write_all(&bytes)
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|_| FAILED)?;
        // Everything after this point must be a terminal result. In particular,
        // never ask the sidecar to repeat a mutation after the rename.
        temp.persist(dir.join(self.name)).map_err(|_| FAILED)?;
        Ok(())
    }
}

fn fields(data: &Value, allowed: &[&str]) -> ResultOf<()> {
    if data
        .as_object()
        .ok_or(INVALID)?
        .keys()
        .any(|k| k != "action" && !allowed.contains(&k.as_str()))
    {
        return Err("unexpected_field");
    }
    Ok(())
}

fn text(value: &Value, max: usize) -> ResultOf<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && !has_control_char(s) && utf16_len(s) <= max)
        .ok_or(INVALID)
}

fn forget(row: &mut Value, key: &str) {
    if let Some(object) = row.as_object_mut() {
        object.remove(key);
    }
}

fn set_optional(row: &mut Value, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        row[key] = value;
    } else {
        forget(row, key);
    }
}

fn lookup<'a>(handles: &'a Handles, handle: &Value) -> ResultOf<&'a str> {
    let handle = text(handle, 64)?;
    handles
        .iter()
        .find(|(_, h)| h == handle)
        .map(|(key, _)| key.as_str())
        .ok_or("not_found")
}

fn check_host_pending_state(profile: &Path) -> ResultOf<()> {
    validate_profile_root(profile)?;
    if probe_rel_entry(profile, &["update-resume.json"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
        || probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some()
    {
        return Err(HOST);
    }
    check_running_sessions_file(profile)
}

fn has_folder_question(profile: &Path, session_id: &str) -> ResultOf<bool> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "folder-questions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(false);
    };
    let obj = require_object(&raw)?;
    require_version(obj, FOLDER_QUESTIONS_VERSION)?;
    let sessions = obj.get("sessions").and_then(Value::as_object).ok_or(HOST)?;
    Ok(sessions.contains_key(session_id))
}

fn handle_in_use(
    candidate: &str,
    active: &Handles,
    archived: &HashMap<String, (u64, String)>,
    ignore_key: Option<&str>,
) -> bool {
    active.iter().any(|(_, h)| h == candidate)
        || archived
            .iter()
            .any(|(k, (_, h))| ignore_key != Some(k.as_str()) && h == candidate)
}

fn mint_exclusive_handle(
    active: &Handles,
    archived: &HashMap<String, (u64, String)>,
) -> ResultOf<String> {
    for _ in 0..8 {
        let candidate = random_uuid_v4()?;
        if !handle_in_use(&candidate, active, archived, None) {
            return Ok(candidate);
        }
    }
    Err(HOST)
}

fn archived_handle_exclusive(
    map: &mut HashMap<String, (u64, String)>,
    active: &Handles,
    key: &str,
    at: u64,
) -> ResultOf<String> {
    if let Some((time, handle)) = map.get(key)
        && *time == at
        && !handle_in_use(handle, active, map, Some(key))
    {
        return Ok(handle.clone());
    }
    let handle = mint_exclusive_handle(active, map)?;
    map.insert(key.to_owned(), (at, handle.clone()));
    Ok(handle)
}

#[cfg(test)]
mod tests;
