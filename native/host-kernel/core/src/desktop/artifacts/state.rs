use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::parse::{parse_artifact_position, safe_i64};
use super::types::*;
use crate::desktop::agents::catalog::{find_harness, harness_of};

const MAX_SMALL_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_SETTINGS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const HOST_IS_WINDOWS: bool = cfg!(windows);

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

pub(crate) fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("request_failed");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

pub(crate) fn ensure_profile_root_for_create(profile: &Path) -> Result<(), &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("request_failed");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(profile).map_err(|_| "request_failed")?;
            let meta = fs::symlink_metadata(profile).map_err(|_| "request_failed")?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(())
        }
        Err(_) => Err("request_failed"),
    }
}

pub(crate) fn probe_rel_entry(
    root: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    let mut cur = root.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("request_failed");
                }
                let is_last = idx + 1 == segments.len();
                if !is_last && !meta.is_dir() {
                    return Err("request_failed");
                }
                if is_last {
                    return Ok(Some((cur, meta)));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(None)
}

pub(crate) fn read_safe_bytes(
    root: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(root, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    if meta.len() > max_bytes as u64 {
        return Err("request_failed");
    }
    let mut file = File::open(&path).map_err(|_| "request_failed")?;
    let opened_meta = file.metadata().map_err(|_| "request_failed")?;
    if !opened_meta.is_file() || opened_meta.len() > max_bytes as u64 {
        return Err("request_failed");
    }
    let mut buf = Vec::with_capacity((opened_meta.len() as usize).min(max_bytes));
    let mut limited = Read::by_ref(&mut file).take(max_bytes as u64 + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("request_failed");
    }
    Ok(Some(buf))
}

pub(crate) fn read_safe_json(
    root: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some(bytes) = read_safe_bytes(root, segments, max_bytes)? else {
        return Ok(None);
    };
    let slice = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let val = serde_json::from_slice(slice).map_err(|_| "request_failed")?;
    Ok(Some(val))
}

pub(crate) fn check_profile_ready_for_local(profile: &Path) -> Result<bool, &'static str> {
    let exists = validate_profile_root(profile)?;
    if !exists {
        return Ok(false);
    }
    if probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
    {
        return Err("conflict");
    }
    Ok(true)
}

pub(crate) fn read_signed_in_account_id(profile: &Path) -> Result<Option<String>, &'static str> {
    let Some(val) = read_safe_json(profile, &["remote", "account.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        return Ok(None);
    };
    if obj.get("version").and_then(safe_i64) != Some(MAX_ACCOUNT_VERSION) {
        return Ok(None);
    }
    let Some(token) = obj.get("token").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(subscription) = obj.get("subscription").and_then(Value::as_str) else {
        return Ok(None);
    };
    if token.is_empty()
        || token.len() > 8192
        || subscription.is_empty()
        || subscription.len() > 64
        || obj.get("encrypted").and_then(Value::as_bool).is_none()
        || obj.get("plainText").and_then(Value::as_bool).is_none()
    {
        return Ok(None);
    }
    let Some(prof) = obj.get("profile").and_then(Value::as_object) else {
        return Ok(None);
    };
    let Some(id) = prof.get("id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let Some(email) = prof.get("email").and_then(Value::as_str) else {
        return Ok(None);
    };
    for opt_field in ["name", "avatarUrl"] {
        if let Some(v) = prof.get(opt_field)
            && !v.is_null()
            && v.as_str()
                .is_none_or(|s| s.is_empty() || utf16_len(s) > 2048)
        {
            return Ok(None);
        }
    }
    if id.trim().is_empty()
        || utf16_len(id) > 1024
        || email.is_empty()
        || utf16_len(email) > 1024
        || has_control_chars(id)
    {
        return Ok(None);
    }
    Ok(Some(id.to_owned()))
}

pub(crate) fn read_legacy_kettu_owners(
    profile: &Path,
) -> Result<Vec<(String, String)>, &'static str> {
    let Some(bytes) =
        read_safe_bytes(profile, &["published-artifacts.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(Vec::new());
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(Vec::new());
    };
    let Some(obj) = val.as_object() else {
        return Ok(Vec::new());
    };
    let version = obj.get("version").and_then(safe_i64);
    if version != Some(2) && version != Some(3) {
        return Ok(Vec::new());
    }
    let Some(published) = obj.get("published").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut seen = HashSet::new();
    let mut owners = Vec::new();
    for entry in published {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        if rec.get("target").and_then(Value::as_str) != Some("kettu") {
            continue;
        }
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(acct) = rec.get("accountId").and_then(Value::as_str) else {
            continue;
        };
        if !is_artifact_id(id)
            || acct.is_empty()
            || acct.len() > 64
            || !acct.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            continue;
        }
        if seen.insert(id.to_owned()) {
            owners.push((id.to_owned(), acct.to_owned()));
        }
    }
    Ok(owners)
}

#[derive(Debug, Clone)]
pub(crate) struct SessionMeta {
    pub(crate) title: Option<String>,
    pub(crate) agent_id: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FileStamp {
    pub(crate) mtime: f64,
    pub(crate) size: i64,
}

impl FileStamp {
    pub(crate) fn to_json(&self) -> Value {
        if self.mtime.fract() == 0.0 && self.mtime >= 0.0 && self.mtime <= MAX_SAFE_INT as f64 {
            json!({ "mtime": self.mtime as i64, "size": self.size })
        } else {
            json!({ "mtime": self.mtime, "size": self.size })
        }
    }
}

pub(crate) struct ProfileContext {
    pub(crate) account_id: Option<String>,
    pub(crate) legacy_owners: HashMap<String, String>,
    pub(crate) sessions_meta: HashMap<String, SessionMeta>,
    pub(crate) project_files: ProjectFilesState,
    scratch_root: Option<String>,
    scratch_session_subdirs: bool,
    default_agent_name: Option<String>,
    project_agent_names: HashMap<String, String>,
    scratch: ScratchChecker,
}

impl ProfileContext {
    pub(crate) fn load(
        profile: &Path,
        allowed_sessions: &[(String, String)],
    ) -> Result<Self, &'static str> {
        let settings = load_profile_settings(profile)?;
        // Matches AccountService.restoreHostAccount() in live-account.ts: when
        // LiveSettings.cloud() is false, the host account is forced to null and
        // remote/account.json is not applied.
        let account_id = if settings.cloud_enabled {
            read_signed_in_account_id(profile)?
        } else {
            None
        };
        let legacy_owners: HashMap<String, String> =
            read_legacy_kettu_owners(profile)?.into_iter().collect();
        let project_files = load_project_files(profile)?;
        let allowed_set: HashSet<&str> =
            allowed_sessions.iter().map(|(id, _)| id.as_str()).collect();
        let (sessions_meta, scratch_sessions) = load_sessions_meta(profile, &allowed_set)?;
        let (registered_projects, project_agent_ids) = load_registered_projects(profile)?;
        let default_agent_name = settings
            .default_agent
            .as_deref()
            .and_then(|id| resolve_agent_display_name(id, &settings.custom_agent_names));
        let mut project_agent_names = HashMap::new();
        for (proj_path, agent_id) in project_agent_ids {
            if let Some(name) = resolve_agent_display_name(&agent_id, &settings.custom_agent_names)
            {
                project_agent_names.insert(path_key(&proj_path, HOST_IS_WINDOWS), name);
            }
        }
        let scratch = ScratchChecker::build(
            profile,
            settings.scratch_root.as_deref(),
            settings.scratch_session_subdirs,
            &registered_projects,
            &scratch_sessions,
        );
        Ok(Self {
            account_id,
            legacy_owners,
            sessions_meta,
            project_files,
            scratch_root: settings.scratch_root,
            scratch_session_subdirs: settings.scratch_session_subdirs,
            default_agent_name,
            project_agent_names,
            scratch,
        })
    }

    pub(crate) fn is_scratch(&self, folder: &str) -> bool {
        self.scratch.contains(folder)
    }

    pub(crate) fn sample_agent_name(&self, project: &str) -> Option<String> {
        if !project.is_empty() && !self.is_scratch(project) {
            let key = path_key(project, HOST_IS_WINDOWS);
            if let Some(name) = self.project_agent_names.get(&key) {
                return Some(name.clone());
            }
        }
        self.default_agent_name.clone()
    }

    pub(crate) fn create_scratch_dir(
        &self,
        profile: &Path,
        at_ms: i64,
    ) -> Result<(PathBuf, bool), &'static str> {
        if let Some(ref custom) = self.scratch_root {
            let root = ensure_safe_custom_scratch_root(Path::new(custom))?;
            if !self.scratch_session_subdirs {
                return Ok((root, false));
            }
            let dir = create_scratch_subdir_in(&root, at_ms)?;
            return Ok((dir, true));
        }
        let dir = create_isolated_scratch_dir(profile, at_ms)?;
        Ok((dir, true))
    }
}

fn resolve_agent_display_name(
    agent_id: &str,
    custom_names: &HashMap<String, String>,
) -> Option<String> {
    if let Some(name) = custom_names.get(agent_id) {
        return Some(name.clone());
    }
    let harness = harness_of(agent_id);
    if harness == "fake-agent" {
        return None;
    }
    find_harness(harness).map(|spec| spec.name.to_owned())
}

fn ensure_safe_custom_scratch_root(root: &Path) -> Result<PathBuf, &'static str> {
    if !root.is_absolute()
        || root
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("invalid_path");
    }
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("request_failed");
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(root).map_err(|_| "request_failed")?;
            let meta = fs::symlink_metadata(root).map_err(|_| "request_failed")?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("request_failed");
            }
        }
        Err(_) => return Err("request_failed"),
    }
    Ok(root.to_path_buf())
}

fn load_sessions_meta(
    profile: &Path,
    allowed_sessions: &HashSet<&str>,
) -> Result<(HashMap<String, SessionMeta>, Vec<String>), &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Ok((HashMap::new(), Vec::new()));
    };
    let obj = val.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(safe_i64) != Some(1) {
        return Err("request_failed");
    }
    let arr = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let mut meta = HashMap::new();
    let mut scratch_folders = Vec::new();
    for entry in arr {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        if rec.get("scratch").and_then(Value::as_bool) == Some(true)
            && let Some(p) = rec.get("projectPath").and_then(Value::as_str)
            && !p.is_empty()
        {
            scratch_folders.push(p.to_owned());
        }
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !allowed_sessions.contains(id) {
            continue;
        }
        let title = rec
            .get("title")
            .and_then(Value::as_str)
            .map(|t| sanitize_line(t, 160))
            .filter(|t| !t.is_empty());
        let agent_id = safe_agent_id(rec.get("agentId").and_then(Value::as_str));
        meta.insert(id.to_owned(), SessionMeta { title, agent_id });
    }
    Ok((meta, scratch_folders))
}

fn load_registered_projects(
    profile: &Path,
) -> Result<(Vec<String>, HashMap<String, String>), &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )?
    else {
        return Ok((Vec::new(), HashMap::new()));
    };
    let obj = val.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(safe_i64) != Some(1) {
        return Err("request_failed");
    }
    let Some(arr) = obj.get("projects").and_then(Value::as_array) else {
        return Ok((Vec::new(), HashMap::new()));
    };
    let mut out = Vec::new();
    let mut agents = HashMap::new();
    for entry in arr {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let default_agent = rec
            .get("defaultAgent")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        if let Some(p) = rec.get("path").and_then(Value::as_str)
            && !p.is_empty()
        {
            out.push(p.to_owned());
            if let Some(aid) = default_agent {
                agents.insert(p.to_owned(), aid.to_owned());
            }
        }
        if let Some(folders) = rec.get("folders").and_then(Value::as_array) {
            for f in folders {
                if let Some(fp) = f.as_str()
                    && !fp.is_empty()
                {
                    out.push(fp.to_owned());
                    if let Some(aid) = default_agent {
                        agents.insert(fp.to_owned(), aid.to_owned());
                    }
                }
            }
        }
    }
    Ok((out, agents))
}

struct ProfileSettings {
    cloud_enabled: bool,
    scratch_root: Option<String>,
    scratch_session_subdirs: bool,
    default_agent: Option<String>,
    custom_agent_names: HashMap<String, String>,
}

fn load_profile_settings(profile: &Path) -> Result<ProfileSettings, &'static str> {
    let Some(val) = read_safe_json(profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)? else {
        return Ok(ProfileSettings {
            cloud_enabled: true,
            scratch_root: None,
            scratch_session_subdirs: true,
            default_agent: None,
            custom_agent_names: HashMap::new(),
        });
    };
    let obj = val.as_object().ok_or("request_failed")?;
    if matches!(obj.get("unread"), Some(Value::Bool(true))) {
        return Err("request_failed");
    }
    if obj.get("version").and_then(safe_i64) != Some(1) {
        return Err("request_failed");
    }

    // Matches LiveSettings.cloud() in native/desktop/preview/live-settings.ts:
    // cloud ownership follows settings.cloud.enabled (defaulting to true when
    // omitted) and does not depend on onboarding state.
    let cloud_enabled = match obj.get("cloud") {
        None => true,
        Some(Value::Object(cloud)) => match cloud.get("enabled") {
            None => true,
            Some(Value::Bool(enabled)) => *enabled,
            Some(_) => return Err("request_failed"),
        },
        Some(_) => return Err("request_failed"),
    };

    let (scratch_root, scratch_session_subdirs, default_agent) = match obj.get("general") {
        None => (None, true, None),
        Some(Value::Object(general)) => {
            let custom_root = general
                .get("scratchRoot")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned);
            let session_subdirs = general
                .get("scratchSessionSubdirs")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let def_agent = general
                .get("defaultAgent")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned);
            (custom_root, session_subdirs, def_agent)
        }
        Some(_) => return Err("request_failed"),
    };

    let mut custom_agent_names = HashMap::new();
    if let Some(custom_arr) = obj
        .get("agents")
        .and_then(Value::as_object)
        .and_then(|a| a.get("custom"))
        .and_then(Value::as_array)
    {
        for entry in custom_arr {
            if let Some(rec) = entry.as_object()
                && let Some(id) = rec.get("id").and_then(Value::as_str)
                && let Some(name) = rec.get("name").and_then(Value::as_str)
                && !id.is_empty()
                && !name.trim().is_empty()
            {
                custom_agent_names.insert(id.to_owned(), sanitize_line(name, 80));
            }
        }
    }

    Ok(ProfileSettings {
        cloud_enabled,
        scratch_root,
        scratch_session_subdirs,
        default_agent,
        custom_agent_names,
    })
}

fn path_key(path: &str, is_windows: bool) -> String {
    let stripped = if is_windows {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = path.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            path.to_owned()
        }
    } else {
        path.to_owned()
    };
    let normalized = if is_windows {
        stripped.replace('/', "\\")
    } else {
        stripped
    };
    let trimmed = if is_windows {
        let t = normalized.trim_end_matches('\\');
        if t.len() == 2 && t.as_bytes()[1] == b':' {
            format!("{t}\\")
        } else if t.is_empty() && normalized.starts_with('\\') {
            "\\".to_owned()
        } else {
            t.to_owned()
        }
    } else {
        let t = normalized.trim_end_matches('/');
        if t.is_empty() && normalized.starts_with('/') {
            "/".to_owned()
        } else {
            t.to_owned()
        }
    };
    if is_windows {
        trimmed.to_lowercase()
    } else {
        trimmed
    }
}

fn is_scratch_subdir_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("scratch-") else {
        return false;
    };
    let b = rest.as_bytes();
    b.len() == 17
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'-'
        && b[11..17]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

fn resolve_root_variants(path: &Path, is_windows: bool) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(s) = path.to_str() {
        keys.push(path_key(s, is_windows));
    }
    if let Ok(canon) = fs::canonicalize(path)
        && let Some(s) = canon.to_str()
    {
        let k = path_key(s, is_windows);
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

fn key_prefix(root: &str, sep: char) -> String {
    if root.ends_with(sep) {
        root.to_owned()
    } else {
        format!("{root}{sep}")
    }
}

fn is_key_inside(candidate: &str, root: &str, sep: char) -> bool {
    candidate.starts_with(&key_prefix(root, sep))
}

struct ScratchChecker {
    default_roots: Vec<String>,
    custom_roots: Vec<String>,
    direct_custom_root: bool,
    known_isolated: HashSet<String>,
    known_direct: HashSet<String>,
    registered_projects: HashSet<String>,
}

impl ScratchChecker {
    fn build(
        profile: &Path,
        custom_root: Option<&str>,
        session_subdirs: bool,
        registered_projects: &[String],
        scratch_sessions: &[String],
    ) -> Self {
        let is_windows = HOST_IS_WINDOWS;
        let sep = if is_windows { '\\' } else { '/' };
        let default_roots = resolve_root_variants(&profile.join("scratch"), is_windows);
        let bot_roots = resolve_root_variants(&profile.join("bots"), is_windows);
        let custom_roots = custom_root
            .map(|r| resolve_root_variants(Path::new(r), is_windows))
            .unwrap_or_default();
        let direct_custom_root = !custom_roots.is_empty() && !session_subdirs;
        let reg_set: HashSet<String> = registered_projects
            .iter()
            .map(|p| path_key(p, is_windows))
            .collect();
        let mut known_isolated = HashSet::new();
        let mut known_direct = HashSet::new();
        for folder in scratch_sessions {
            let key = path_key(folder, is_windows);
            if bot_roots
                .iter()
                .any(|root| key == *root || is_key_inside(&key, root, sep))
            {
                continue;
            }
            let base = key.rsplit(sep).next().unwrap_or("");
            let is_direct_match = direct_custom_root && custom_roots.contains(&key);
            if is_scratch_subdir_name(base) && !is_direct_match {
                known_isolated.insert(key);
            } else {
                known_direct.insert(key);
            }
        }
        Self {
            default_roots,
            custom_roots,
            direct_custom_root,
            known_isolated,
            known_direct,
            registered_projects: reg_set,
        }
    }

    fn contains(&self, folder: &str) -> bool {
        if folder.is_empty() {
            return false;
        }
        let is_windows = HOST_IS_WINDOWS;
        let sep = if is_windows { '\\' } else { '/' };
        let key = path_key(folder, is_windows);
        for def_root in &self.default_roots {
            if is_key_inside(&key, def_root, sep) {
                return true;
            }
        }
        for known in &self.known_isolated {
            if key == *known || is_key_inside(&key, known, sep) {
                return true;
            }
        }
        for custom in &self.custom_roots {
            let prefix = key_prefix(custom, sep);
            if let Some(rest) = key.strip_prefix(&prefix) {
                let first_seg = rest.split(sep).next().unwrap_or("");
                if is_scratch_subdir_name(first_seg) {
                    return true;
                }
            }
        }
        let matches_active_direct = self.direct_custom_root && self.custom_roots.contains(&key);
        if matches_active_direct || self.known_direct.contains(&key) {
            return !self.registered_projects.contains(&key);
        }
        false
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ProjectFilesState {
    pub(crate) synced: HashMap<String, String>,
    pub(crate) office: HashMap<String, Value>,
    raw_doc: Option<Value>,
}

impl ProjectFilesState {
    pub(crate) fn is_actively_synced(&self, id: &str) -> bool {
        if self.synced.contains_key(id) {
            return true;
        }
        self.office
            .get(id)
            .and_then(|v| v.get("sync"))
            .and_then(Value::as_bool)
            == Some(true)
    }

    pub(crate) fn synced_entry_raw(&self, id: &str) -> Option<&Value> {
        self.raw_doc.as_ref()?.get("synced")?.as_object()?.get(id)
    }

    pub(crate) fn office_link_raw(&self, id: &str) -> Option<&Value> {
        self.raw_doc.as_ref()?.get("office")?.as_object()?.get(id)
    }

    pub(crate) fn is_images_dir_claimed_by_other<F>(
        &self,
        id: &str,
        folder: &str,
        file: &str,
        candidate: &str,
        exists: F,
    ) -> bool
    where
        F: Fn(&str) -> bool,
    {
        let Some(synced) = self
            .raw_doc
            .as_ref()
            .and_then(|v| v.get("synced"))
            .and_then(Value::as_object)
        else {
            return false;
        };
        let folder_lower = folder.to_lowercase();
        let file_lower = file.to_lowercase();
        let candidate_lower = candidate.to_lowercase();
        for (other_id, entry) in synced {
            if other_id == id {
                continue;
            }
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(other_dir) = obj.get("imagesDir").and_then(Value::as_str) else {
                continue;
            };
            if other_dir.to_lowercase() != candidate_lower {
                continue;
            }
            let Some(other_path) = obj.get("path").and_then(Value::as_str) else {
                continue;
            };
            let norm = normalize_project_file(other_path);
            let other_folder = match norm.rfind('/') {
                Some(idx) => &norm[..idx],
                None => "",
            };
            if other_folder.to_lowercase() != folder_lower || norm.to_lowercase() == file_lower {
                continue;
            }
            if exists(&norm) {
                return true;
            }
        }
        false
    }
}

pub(crate) fn sanitize_office_file(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let path = obj.get("path")?.as_str()?;
    let format = obj.get("format")?.as_str()?;
    if has_control_chars(path)
        || office_file_problem(path).is_some()
        || !OFFICE_FORMATS.contains(&format)
    {
        return None;
    }
    let sync = obj.get("sync").and_then(Value::as_bool) == Some(true);
    let ask = obj.get("ask").and_then(Value::as_bool) != Some(false);
    let mut out = Map::new();
    out.insert("path".into(), json!(normalize_project_file(path)));
    out.insert("format".into(), json!(format));
    out.insert("sync".into(), json!(sync));
    out.insert("ask".into(), json!(ask));
    if obj.get("stopped").and_then(Value::as_str) == Some("changed") && !sync {
        out.insert("stopped".into(), json!("changed"));
    }
    Some(Value::Object(out))
}

pub(crate) fn load_project_files(profile: &Path) -> Result<ProjectFilesState, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "artifact-project-files.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(ProjectFilesState::default());
    };
    let obj = val.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(safe_i64) != Some(1) {
        return Err("request_failed");
    }
    let synced_obj = obj
        .get("synced")
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    let mut synced = HashMap::new();
    for (id, entry) in synced_obj {
        if !is_artifact_id(id) {
            continue;
        }
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let Some(file) = rec.get("path").and_then(Value::as_str) else {
            continue;
        };
        let Some(at) = rec.get("at").and_then(safe_i64) else {
            continue;
        };
        if at < 0 || has_control_chars(file) || project_file_problem(file, &["md"]).is_some() {
            continue;
        }
        synced.insert(id.clone(), normalize_project_file(file));
    }
    let mut office = HashMap::new();
    if let Some(office_obj) = obj.get("office").and_then(Value::as_object) {
        for (id, entry) in office_obj {
            if !is_artifact_id(id) {
                continue;
            }
            let Some(rec) = entry.as_object() else {
                continue;
            };
            let Some(at) = rec.get("at").and_then(safe_i64) else {
                continue;
            };
            if at < 0
                || rec.get("sync").and_then(Value::as_bool).is_none()
                || rec.get("ask").and_then(Value::as_bool).is_none()
            {
                continue;
            }
            if let Some(clean) = sanitize_office_file(entry) {
                office.insert(id.clone(), clean);
            }
        }
    }
    Ok(ProjectFilesState {
        synced,
        office,
        raw_doc: Some(val),
    })
}

pub(crate) fn stop_project_file_sync(profile: &Path, id: &str) -> Result<bool, &'static str> {
    let state = load_project_files(profile)?;
    let Some(Value::Object(mut root)) = state.raw_doc else {
        return Ok(false);
    };
    let mut changed = false;
    if let Some(synced) = root.get_mut("synced").and_then(Value::as_object_mut)
        && synced.remove(id).is_some()
    {
        changed = true;
    }
    if let Some(office) = root.get_mut("office").and_then(Value::as_object_mut)
        && let Some(link) = office.get_mut(id).and_then(Value::as_object_mut)
    {
        if link.get("sync").and_then(Value::as_bool) == Some(true) {
            link.insert("sync".into(), json!(false));
            changed = true;
        } else if link.remove("stopped").is_some() {
            changed = true;
        }
    }
    if !changed {
        return Ok(false);
    }
    let bytes = serde_json::to_vec(&Value::Object(root)).map_err(|_| "request_failed")?;
    write_atomic_state_file(profile, "artifact-project-files.json", &bytes)?;
    Ok(true)
}

fn load_or_init_project_files_root(profile: &Path) -> Result<Map<String, Value>, &'static str> {
    let state = load_project_files(profile)?;
    if let Some(Value::Object(mut root)) = state.raw_doc {
        if !root.get("synced").is_some_and(Value::is_object) {
            root.insert("synced".into(), Value::Object(Map::new()));
        }
        return Ok(root);
    }
    let mut root = Map::new();
    root.insert("version".into(), json!(1));
    root.insert("synced".into(), Value::Object(Map::new()));
    Ok(root)
}

pub(crate) fn save_project_file_sync(
    profile: &Path,
    id: &str,
    file: &str,
    at: i64,
    images_dir: Option<&str>,
    stamp: &FileStamp,
    pictures: Option<&HashMap<String, String>>,
) -> Result<bool, &'static str> {
    let mut root = load_or_init_project_files_root(profile)?;
    let synced = root
        .get_mut("synced")
        .and_then(Value::as_object_mut)
        .ok_or("request_failed")?;
    let prev = synced.get(id).and_then(Value::as_object);
    let same_file = prev
        .and_then(|o| o.get("path").and_then(Value::as_str))
        .is_some_and(|p| normalize_project_file(p) == file);
    let kept_at = if same_file {
        prev.and_then(|o| o.get("at").and_then(safe_i64))
            .unwrap_or(at)
    } else {
        at
    };
    let mut entry = Map::new();
    entry.insert("path".into(), json!(file));
    entry.insert("at".into(), json!(kept_at));
    if let Some(dir) = images_dir {
        entry.insert("imagesDir".into(), json!(dir));
    }
    entry.insert("stamp".into(), stamp.to_json());
    if let Some(pics) = pictures
        && !pics.is_empty()
    {
        let mut pmap = Map::new();
        for (k, v) in pics {
            pmap.insert(k.clone(), json!(v));
        }
        entry.insert("pictures".into(), Value::Object(pmap));
    }
    synced.insert(id.to_owned(), Value::Object(entry));
    let bytes = serde_json::to_vec(&Value::Object(root)).map_err(|_| "request_failed")?;
    write_atomic_state_file(profile, "artifact-project-files.json", &bytes)?;
    Ok(!same_file)
}

pub(crate) fn clear_project_file_sync(profile: &Path, id: &str) -> Result<bool, &'static str> {
    let state = load_project_files(profile)?;
    let Some(Value::Object(mut root)) = state.raw_doc else {
        return Ok(false);
    };
    let removed = root
        .get_mut("synced")
        .and_then(Value::as_object_mut)
        .is_some_and(|m| m.remove(id).is_some());
    if !removed {
        return Ok(false);
    }
    let bytes = serde_json::to_vec(&Value::Object(root)).map_err(|_| "request_failed")?;
    write_atomic_state_file(profile, "artifact-project-files.json", &bytes)?;
    Ok(true)
}

pub(crate) fn save_office_link(profile: &Path, id: &str, link: Value) -> Result<(), &'static str> {
    let mut root = load_or_init_project_files_root(profile)?;
    if !root.get("office").is_some_and(Value::is_object) {
        root.insert("office".into(), Value::Object(Map::new()));
    }
    let office = root
        .get_mut("office")
        .and_then(Value::as_object_mut)
        .ok_or("request_failed")?;
    office.insert(id.to_owned(), link);
    let bytes = serde_json::to_vec(&Value::Object(root)).map_err(|_| "request_failed")?;
    write_atomic_state_file(profile, "artifact-project-files.json", &bytes)
}

fn utc_date_ymd(ms: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil-from-days algorithm (UTC, exact for Gregorian calendar).
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    if m <= 2 {
        y += 1;
    }
    (y, m, d)
}

fn create_scratch_subdir_in(root: &Path, at_ms: i64) -> Result<PathBuf, &'static str> {
    let (year, month, day) = utc_date_ymd(at_ms);
    for _ in 0..8 {
        let mut rand = [0u8; 3];
        getrandom::fill(&mut rand).map_err(|_| "request_failed")?;
        let name = format!(
            "scratch-{year:04}-{month:02}-{day:02}-{:02x}{:02x}{:02x}",
            rand[0], rand[1], rand[2]
        );
        let dir = root.join(name);
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("request_failed"),
        }
    }
    Err("request_failed")
}

pub(crate) fn create_isolated_scratch_dir(
    profile: &Path,
    at_ms: i64,
) -> Result<PathBuf, &'static str> {
    let scratch_root = ensure_safe_dir(profile, &["scratch"])?;
    create_scratch_subdir_in(&scratch_root, at_ms)
}

pub(crate) fn read_local_position(profile: &Path, id: &str) -> Result<Option<Value>, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "artifact-positions.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(None);
    };
    let Some(obj) = val.as_object() else {
        return Ok(None);
    };
    if obj.get("version").and_then(safe_i64) != Some(1) {
        return Err("request_failed");
    }
    let Some(devices) = obj.get("devices").and_then(Value::as_object) else {
        return Ok(None);
    };
    let Some(local) = devices.get(LOCAL_DEVICE).and_then(Value::as_object) else {
        return Ok(None);
    };
    let Some(entry) = local.get(id) else {
        return Ok(None);
    };
    let Some(at) = entry.get("at").and_then(safe_i64) else {
        return Ok(None);
    };
    if at < 0 {
        return Ok(None);
    }
    Ok(parse_artifact_position(entry))
}

pub(crate) fn keep_local_position(
    profile: &Path,
    id: &str,
    position: &Value,
    at: i64,
) -> Result<(), &'static str> {
    let mut devices_map: HashMap<String, Vec<(String, i64, Value)>> = HashMap::new();
    if let Some(val) = read_safe_json(
        profile,
        &["state", "artifact-positions.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or("request_failed")?;
        if obj.get("version").and_then(safe_i64) != Some(1) {
            return Err("request_failed");
        }
        let devices = obj
            .get("devices")
            .and_then(Value::as_object)
            .ok_or("request_failed")?;
        for (dev, kept) in devices {
            if dev.is_empty() || utf16_len(dev) > 200 {
                continue;
            }
            let Some(kept_obj) = kept.as_object() else {
                continue;
            };
            let mut entries = Vec::new();
            for (aid, raw_pos) in kept_obj {
                if !is_artifact_id(aid) {
                    continue;
                }
                let Some(entry_at) = raw_pos.get("at").and_then(safe_i64) else {
                    continue;
                };
                if entry_at < 0 {
                    continue;
                }
                if let Some(mut clean) = parse_artifact_position(raw_pos) {
                    clean["at"] = json!(entry_at);
                    entries.push((aid.clone(), entry_at, clean));
                }
            }
            if !entries.is_empty() {
                devices_map.insert(dev.clone(), entries);
            }
        }
    }

    let mut next_entry = position.clone();
    next_entry["at"] = json!(at);
    let local_list = devices_map.entry(LOCAL_DEVICE.to_owned()).or_default();
    local_list.retain(|(aid, _, _)| aid != id);
    local_list.push((id.to_owned(), at, next_entry));

    let mut dev_ranked: Vec<(String, i64, Map<String, Value>)> = Vec::new();
    for (dev, mut list) in devices_map {
        list.sort_by(|a, b| b.1.cmp(&a.1));
        list.truncate(POSITIONS_PER_DEVICE);
        let max_at = list.iter().map(|e| e.1).max().unwrap_or(0);
        let mut m = Map::new();
        for (aid, _, v) in list {
            m.insert(aid, v);
        }
        if !m.is_empty() {
            dev_ranked.push((dev, max_at, m));
        }
    }
    dev_ranked.sort_by(|a, b| b.1.cmp(&a.1));
    dev_ranked.truncate(POSITION_DEVICES);
    let mut out_devices = Map::new();
    for (dev, _, m) in dev_ranked {
        out_devices.insert(dev, Value::Object(m));
    }
    let out = json!({ "version": 1, "devices": out_devices });
    let bytes = serde_json::to_vec(&out).map_err(|_| "request_failed")?;
    write_atomic_state_file(profile, "artifact-positions.json", &bytes)
}

fn ensure_safe_dir(root: &Path, segments: &[&str]) -> Result<PathBuf, &'static str> {
    let mut cur = root.to_path_buf();
    for seg in segments {
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err("request_failed");
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|_| "request_failed")?;
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(cur)
}

fn rename_with_retry(from: &Path, to: &Path) -> Result<(), &'static str> {
    for attempt in 0..5 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 4 && e.kind() == ErrorKind::PermissionDenied => {
                thread::sleep(Duration::from_millis(50 * (attempt as u64 + 1)));
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Err("request_failed")
}

fn write_atomic_file(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    if let Ok(meta) = fs::symlink_metadata(target)
        && (is_symlink_or_reparse(&meta) || !meta.is_file())
    {
        return Err("request_failed");
    }
    let mut rand = [0u8; 4];
    getrandom::fill(&mut rand).map_err(|_| "request_failed")?;
    let suffix = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        rand[0], rand[1], rand[2], rand[3]
    );
    let mut temp_os = target.as_os_str().to_os_string();
    temp_os.push(format!(".{suffix}.tmp"));
    let temp = PathBuf::from(temp_os);

    let write_res = (|| -> Result<(), &'static str> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|_| "request_failed")?;
        f.write_all(bytes).map_err(|_| "request_failed")?;
        f.sync_all().map_err(|_| "request_failed")?;
        drop(f);
        rename_with_retry(&temp, target)
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_res
}

fn write_atomic_state_file(
    profile: &Path,
    filename: &str,
    bytes: &[u8],
) -> Result<(), &'static str> {
    let state_dir = ensure_safe_dir(profile, &["state"])?;
    write_atomic_file(&state_dir.join(filename), bytes)
}

pub(crate) fn content_hash(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) fn read_content_bytes(
    profile: &Path,
    hash: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, &'static str> {
    if !is_valid_hash(hash) {
        return Err("request_failed");
    }
    let prefix = &hash[..2];
    let file_name = format!("{hash}.html");
    let Some((path, meta)) =
        probe_rel_entry(profile, &["artifacts", "content", prefix, &file_name])?
    else {
        return Err("request_failed");
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    if meta.len() > max_bytes as u64 {
        return Err("text_too_long");
    }
    let mut f = File::open(&path).map_err(|_| "request_failed")?;
    let opened_meta = f.metadata().map_err(|_| "request_failed")?;
    if !opened_meta.is_file() || opened_meta.len() > max_bytes as u64 {
        return Err("text_too_long");
    }
    let mut buf = Vec::with_capacity(opened_meta.len() as usize);
    let mut limited = Read::by_ref(&mut f).take(max_bytes as u64 + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("text_too_long");
    }
    Ok(buf)
}

pub(crate) fn put_content(profile: &Path, data: &[u8]) -> Result<String, &'static str> {
    let hash = content_hash(data);
    let prefix = &hash[..2];
    let file_name = format!("{hash}.html");
    if let Some((_, meta)) =
        probe_rel_entry(profile, &["artifacts", "content", prefix, &file_name])?
    {
        if !meta.is_file() {
            return Err("request_failed");
        }
        return Ok(hash);
    }
    let dir = ensure_safe_dir(profile, &["artifacts", "content", prefix])?;
    let target = dir.join(file_name);
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err("request_failed");
            }
            return Ok(hash);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err("request_failed"),
    }
    write_atomic_file(&target, data)?;
    Ok(hash)
}

pub(crate) fn remove_content_hashes(profile: &Path, hashes: &[String]) {
    for hash in hashes {
        if !is_valid_hash(hash) {
            continue;
        }
        let prefix = &hash[..2];
        let file_name = format!("{hash}.html");
        if let Ok(Some((path, meta))) =
            probe_rel_entry(profile, &["artifacts", "content", prefix, &file_name])
            && meta.is_file()
        {
            let _ = fs::remove_file(&path);
            if let Some(parent) = path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }
}
