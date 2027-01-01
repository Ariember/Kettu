//! Safe bounded profile state readers (`sessions.json`, `projects.json`, `settings.json`)
//! and project repository discovery for the native desktop `worktrees` service.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Map, Value};

use super::paths::{
    DEFAULT_BRANCH_TEMPLATE, canonicalize_clean, has_control_char, is_absolute_for_platform,
    is_clean_local_absolute_path, is_existing_dir, is_inside, is_symlink_or_reparse,
    normalize_relative_repo_path, path_key, relative_key, resolve_path, same_path, utf16_len,
};

const PROJECTS_VERSION: u64 = 1;
const SESSIONS_VERSION: u64 = 1;
const RUNNING_SESSIONS_VERSION: u64 = 1;
const SETTINGS_VERSION: u64 = 1;

const MAX_PROJECTS: usize = 4_096;
const MAX_SESSIONS: usize = 20_000;
const MAX_PROJECT_FOLDERS: usize = 64;
const MAX_REMEMBERED_REPOSITORIES: usize = 200;
const MAX_PATH_U16: usize = 32_768;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_AUX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SETTINGS_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionOrigin {
    User,
    Subagent,
    Routine,
    Task,
    BotMain,
    BotWork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BotWorkVisibility {
    Project,
    BotPrivate,
    Default,
}

#[derive(Debug, Clone)]
pub(super) struct StoredWorktreeRepo {
    pub(super) repo: String,
    pub(super) path: String,
    pub(super) base: String,
    pub(super) base_oid: String,
}

#[derive(Debug, Clone)]
pub(super) struct AgentDirCopy {
    pub(super) path: String,
    pub(super) source: String,
    pub(super) digest: String,
}

#[derive(Debug, Clone)]
pub(super) struct StoredWorktree {
    pub(super) path: String,
    pub(super) cwd: Option<String>,
    pub(super) repo: Option<String>,
    pub(super) branch: String,
    pub(super) base: String,
    pub(super) base_oid: String,
    pub(super) repositories: Vec<StoredWorktreeRepo>,
    pub(super) agent_copies: Vec<AgentDirCopy>,
    pub(super) removed: Option<String>,
    pub(super) pending: bool,
    pub(super) external_worktree: bool,
    pub(super) unreadable: bool,
}

impl StoredWorktree {
    pub(super) fn is_unreadable(&self) -> bool {
        self.unreadable || self.path.is_empty() || self.branch.is_empty()
    }

    pub(super) fn effective_state(&self) -> &'static str {
        if self.removed.as_deref() == Some("branch") {
            "gone"
        } else if self.removed.as_deref() == Some("worktree") {
            "removed"
        } else if self.pending {
            "setup-failed"
        } else if self.path.is_empty() || !is_existing_dir(&self.path) {
            "missing"
        } else {
            "ready"
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SessionRecord {
    pub(super) id: String,
    pub(super) project_path: String,
    pub(super) project_owner: Option<String>,
    pub(super) title: Option<String>,
    pub(super) custom_title: Option<String>,
    pub(super) parent_id: Option<String>,
    pub(super) origin: SessionOrigin,
    pub(super) bot_id: Option<String>,
    pub(super) bot_visibility: Option<BotWorkVisibility>,
    pub(super) archived_at: Option<u64>,
    pub(super) external_worktree: bool,
    pub(super) worktree: Option<StoredWorktree>,
}

impl SessionRecord {
    pub(super) fn is_external_worktree(&self) -> bool {
        self.external_worktree
            || self
                .worktree
                .as_ref()
                .is_some_and(|wt| wt.external_worktree)
    }

    pub(super) fn effective_title(&self) -> &str {
        if let Some(custom) = self.custom_title.as_deref()
            && !custom.trim().is_empty()
        {
            return custom;
        }
        self.title.as_deref().unwrap_or("")
    }
}

#[derive(Debug, Clone)]
pub(super) enum DefaultRepositoriesSetting {
    All,
    List(Vec<String>),
}

#[derive(Debug, Clone)]
pub(super) struct ProjectWorktreeSettings {
    pub(super) branch_template: String,
    pub(super) copy: Vec<String>,
    pub(super) setup: Option<String>,
    pub(super) setup_minutes: u64,
    #[allow(dead_code)]
    pub(super) wait_for_setup: bool,
    pub(super) repositories: Option<DefaultRepositoriesSetting>,
    #[allow(dead_code)]
    pub(super) bots_on_current_branch: bool,
}

impl Default for ProjectWorktreeSettings {
    fn default() -> Self {
        Self {
            branch_template: DEFAULT_BRANCH_TEMPLATE.to_owned(),
            copy: Vec::new(),
            setup: None,
            setup_minutes: 10,
            wait_for_setup: true,
            repositories: None,
            bots_on_current_branch: false,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ProjectRecord {
    pub(super) path: String,
    pub(super) folders: Vec<String>,
    pub(super) ignore_repositories: Vec<String>,
    pub(super) remembered_repositories: Vec<String>,
    pub(super) archived: bool,
    pub(super) worktree: ProjectWorktreeSettings,
}

#[derive(Debug, Clone)]
pub(super) struct ProfileState {
    pub(super) sessions: Vec<SessionRecord>,
    pub(super) projects: Vec<ProjectRecord>,
    pub(super) running_sessions: HashSet<String>,
    pub(super) zh_locale: bool,
    pub(super) worktree_root: Option<String>,
}

impl ProfileState {
    pub(super) fn find_session(&self, id: &str) -> Option<&SessionRecord> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub(super) fn is_archived(&self, record: &SessionRecord) -> bool {
        if record.archived_at.is_some() {
            return true;
        }
        let mut seen = HashSet::new();
        seen.insert(record.id.as_str());
        let mut current = record.parent_id.as_deref();
        while let Some(pid) = current {
            if !seen.insert(pid) {
                break;
            }
            let Some(parent) = self.find_session(pid) else {
                break;
            };
            if parent.archived_at.is_some() {
                return true;
            }
            current = parent.parent_id.as_deref();
        }
        false
    }

    pub(super) fn top_session_id<'a>(&'a self, record: &'a SessionRecord) -> &'a str {
        let mut seen = HashSet::new();
        seen.insert(record.id.as_str());
        let mut top = record;
        while let Some(pid) = top.parent_id.as_deref() {
            if !seen.insert(pid) {
                break;
            }
            let Some(parent) = self.find_session(pid) else {
                break;
            };
            top = parent;
        }
        top.id.as_str()
    }

    /// Active, non-archived, non-subagent sessions outside `target`'s session tree
    /// sharing the same worktree path.
    pub(super) fn other_worktree_sessions<'a>(
        &'a self,
        target: &'a SessionRecord,
        worktree_path: &str,
        is_windows: bool,
    ) -> Vec<&'a SessionRecord> {
        let target_key = path_key(worktree_path, is_windows);
        let target_top = self.top_session_id(target);
        let mut out = Vec::new();
        for user in &self.sessions {
            if user.id == target.id || user.origin == SessionOrigin::Subagent {
                continue;
            }
            let Some(wt) = user.worktree.as_ref() else {
                continue;
            };
            if wt.is_unreadable() || path_key(&wt.path, is_windows) != target_key {
                continue;
            }
            if self.is_archived(user) {
                continue;
            }
            if self.top_session_id(user) == target_top {
                continue;
            }
            out.push(user);
        }
        out
    }

    pub(super) fn worktree_users<'a>(
        &'a self,
        worktree_path: &str,
        is_windows: bool,
    ) -> Vec<&'a SessionRecord> {
        let target_key = path_key(worktree_path, is_windows);
        let mut out = Vec::new();
        for user in &self.sessions {
            let Some(wt) = user.worktree.as_ref() else {
                continue;
            };
            if wt.is_unreadable() {
                continue;
            }
            if path_key(&wt.path, is_windows) == target_key {
                out.push(user);
            }
        }
        out
    }

    pub(super) fn has_running_worktree_session(
        &self,
        target: &SessionRecord,
        worktree_path: &str,
        is_windows: bool,
    ) -> bool {
        if self.running_sessions.is_empty() {
            return false;
        }
        if self.running_sessions.contains(&target.id) {
            return true;
        }
        let target_key = path_key(worktree_path, is_windows);
        self.sessions.iter().any(|user| {
            if !self.running_sessions.contains(&user.id) || self.is_archived(user) {
                return false;
            }
            user.worktree.as_ref().is_some_and(|wt| {
                !wt.is_unreadable() && path_key(&wt.path, is_windows) == target_key
            })
        })
    }

    pub(super) fn find_project(&self, target: &str, is_windows: bool) -> Option<&ProjectRecord> {
        let target_key = path_key(target, is_windows);
        if let Some(found) = self
            .projects
            .iter()
            .find(|p| path_key(&p.path, is_windows) == target_key)
        {
            return Some(found);
        }
        if let Some(found) = self.projects.iter().find(|p| {
            p.folders
                .iter()
                .any(|f| path_key(f, is_windows) == target_key)
        }) {
            return Some(found);
        }
        let canon = canonicalize_clean(target, is_windows)?;
        let canon_key = path_key(&canon, is_windows);
        if let Some(found) = self.projects.iter().find(|p| {
            canonicalize_clean(&p.path, is_windows)
                .is_some_and(|cp| path_key(&cp, is_windows) == canon_key)
        }) {
            return Some(found);
        }
        self.projects.iter().find(|p| {
            p.folders.iter().any(|f| {
                canonicalize_clean(f, is_windows)
                    .is_some_and(|cf| path_key(&cf, is_windows) == canon_key)
            })
        })
    }
}

pub(super) fn load_profile_state(
    profile: &Path,
    is_windows: bool,
) -> Result<ProfileState, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(ProfileState {
            sessions: Vec::new(),
            projects: Vec::new(),
            running_sessions: HashSet::new(),
            zh_locale: false,
            worktree_root: None,
        });
    }

    if probe_rel_entry(profile, &["update-resume.json"])?.is_some() {
        return Err("conflict");
    }

    let (zh_locale, worktree_root) = load_settings_fields(profile, is_windows)?;

    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Ok(ProfileState {
            sessions: Vec::new(),
            projects: Vec::new(),
            running_sessions: HashSet::new(),
            zh_locale,
            worktree_root,
        });
    };
    if !state_meta.is_dir() {
        return Err("request_failed");
    }

    if probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
    {
        return Err("conflict");
    }
    if probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some() {
        return Err("request_failed");
    }

    let running_sessions = load_running_sessions(profile)?;

    let sessions = match read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )? {
        Some(raw) => parse_sessions_file(&raw)?,
        None => Vec::new(),
    };

    let projects = match read_safe_json(
        profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )? {
        Some(raw) => parse_projects_file(&raw, is_windows)?,
        None => Vec::new(),
    };

    Ok(ProfileState {
        sessions,
        projects,
        running_sessions,
        zh_locale,
        worktree_root,
    })
}

pub(super) fn bot_shows_work_in_projects(
    profile: &Path,
    bot_id: &str,
) -> Result<bool, &'static str> {
    if bot_id.is_empty() || bot_id == "." || bot_id == ".." || bot_id.contains(['/', '\\', '\0']) {
        return Ok(false);
    }
    let Some(raw) = read_safe_json(profile, &["bots", bot_id, "bot.json"], MAX_AUX_JSON_BYTES)?
    else {
        return Ok(false);
    };
    Ok(raw.get("showWorkInProjects").and_then(Value::as_bool) == Some(true))
}

fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("invalid_request");
    }
    if profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("invalid_request");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err("invalid_request");
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err("invalid_request");
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if !is_last {
                    if !meta.is_dir() {
                        return Err("request_failed");
                    }
                } else {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) {
        return Err("operation_restricted");
    }
    if !lstat_meta.is_file() {
        return Err("request_failed");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| "request_failed")?;
    let opened_meta = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&opened_meta) {
        return Err("operation_restricted");
    }
    if !opened_meta.is_file() {
        return Err("request_failed");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err("request_failed");
        }
    }
    Ok(file)
}

fn read_safe_json(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err("request_failed");
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("request_failed");
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|_| "request_failed")
}

fn json_safe_nonneg_u64(value: &Value) -> Option<u64> {
    let num = value.as_number()?;
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_INT).then_some(i as u64);
    }
    let f = num.as_f64()?;
    (f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64).then_some(f as u64)
}

fn json_time_f64(value: &Value) -> Option<f64> {
    let f = value.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f)
}

fn load_settings_fields(
    profile: &Path,
    is_windows: bool,
) -> Result<(bool, Option<String>), &'static str> {
    let Some(raw) = read_safe_json(profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)? else {
        return Ok((false, None));
    };
    let obj = raw.as_object().ok_or("request_failed")?;
    if let Some(v) = obj.get("version") {
        let ver = json_safe_nonneg_u64(v).ok_or("request_failed")?;
        if ver > SETTINGS_VERSION {
            return Err("request_failed");
        }
    }
    let lang = obj
        .get("general")
        .and_then(Value::as_object)
        .and_then(|g| g.get("language"))
        .and_then(Value::as_str);
    let zh = lang.is_some_and(|l| l.eq_ignore_ascii_case("zh-CN") || l.starts_with("zh"));
    let worktree_root = obj
        .get("git")
        .and_then(Value::as_object)
        .and_then(|g| g.get("worktreeRoot"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && is_clean_local_absolute_path(s, is_windows))
        .map(str::to_owned);
    Ok((zh, worktree_root))
}

fn load_running_sessions(profile: &Path) -> Result<HashSet<String>, &'static str> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "running-sessions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(HashSet::new());
    };
    let obj = raw.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(RUNNING_SESSIONS_VERSION) {
        return Err("request_failed");
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let mut ids = HashSet::with_capacity(sessions.len());
    for entry in sessions {
        if let Some(id) = entry.as_str().filter(|s| !s.is_empty()) {
            ids.insert(id.to_owned());
        } else if let Some(id) = entry
            .as_object()
            .and_then(|o| o.get("sessionId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

fn parse_sessions_file(raw: &Value) -> Result<Vec<SessionRecord>, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(SESSIONS_VERSION) {
        return Err("request_failed");
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    if list.len() > MAX_SESSIONS {
        return Err("request_failed");
    }

    let mut seen_ids = HashSet::with_capacity(list.len());
    let mut sessions = Vec::with_capacity(list.len());
    for item in list {
        let rec = item.as_object().ok_or("request_failed")?;
        let id = rec
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("request_failed")?;
        if !seen_ids.insert(id.to_owned()) {
            return Err("request_failed");
        }
        let project_path = rec
            .get("projectPath")
            .and_then(Value::as_str)
            .ok_or("request_failed")?;
        let project_owner = rec
            .get("projectOwner")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let title = match rec.get("title") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err("request_failed"),
        };
        let custom_title = rec
            .get("customTitle")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let parent_id = match rec.get("parentId") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err("request_failed"),
        };
        let raw_origin = match rec.get("origin").and_then(Value::as_str) {
            Some("user") => SessionOrigin::User,
            Some("subagent") => SessionOrigin::Subagent,
            Some("routine") => SessionOrigin::Routine,
            Some("task") => SessionOrigin::Task,
            Some("bot_main") => SessionOrigin::BotMain,
            Some("bot_work") => SessionOrigin::BotWork,
            _ => return Err("request_failed"),
        };
        let has_task = rec.get("task").and_then(Value::as_object).is_some_and(|t| {
            t.get("taskId").and_then(Value::as_str).is_some()
                && t.get("stepId").and_then(Value::as_str).is_some()
                && t.get("roundId").and_then(Value::as_str).is_some()
        });
        let origin = if raw_origin == SessionOrigin::User && has_task {
            SessionOrigin::Task
        } else {
            raw_origin
        };
        let bot_id = if origin == SessionOrigin::BotWork {
            rec.get("bot")
                .and_then(Value::as_object)
                .and_then(|b| b.get("botId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        let bot_visibility = if origin == SessionOrigin::BotWork {
            match rec
                .get("bot")
                .and_then(Value::as_object)
                .and_then(|b| b.get("visibility"))
                .and_then(Value::as_str)
            {
                Some("project") => Some(BotWorkVisibility::Project),
                Some("bot_private") => Some(BotWorkVisibility::BotPrivate),
                _ => Some(BotWorkVisibility::Default),
            }
        } else {
            None
        };
        let archived_at = match rec.get("archivedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_u64(v).ok_or("request_failed")?),
        };
        let external_worktree = rec.get("externalWorktree").and_then(Value::as_bool) == Some(true);
        let worktree = parse_worktree(rec.get("worktree"));

        sessions.push(SessionRecord {
            id: id.to_owned(),
            project_path: project_path.to_owned(),
            project_owner,
            title,
            custom_title,
            parent_id,
            origin,
            bot_id,
            bot_visibility,
            archived_at,
            external_worktree,
            worktree,
        });
    }

    Ok(sessions)
}

fn is_git_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn unreadable_worktree() -> StoredWorktree {
    StoredWorktree {
        path: String::new(),
        cwd: None,
        repo: None,
        branch: String::new(),
        base: String::new(),
        base_oid: String::new(),
        repositories: Vec::new(),
        agent_copies: Vec::new(),
        removed: Some("branch".to_owned()),
        pending: false,
        external_worktree: false,
        unreadable: true,
    }
}

fn parse_worktree(value: Option<&Value>) -> Option<StoredWorktree> {
    let val = value?;
    if val.is_null() {
        return Some(unreadable_worktree());
    }
    let Some(rec) = val.as_object() else {
        return Some(unreadable_worktree());
    };
    let is_external = rec.get("externalWorktree").and_then(Value::as_bool) == Some(true);
    let Some(path) = rec
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Some(unreadable_worktree());
    };
    let Some(branch) = rec
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Some(unreadable_worktree());
    };
    let Some(base) = rec.get("base").and_then(Value::as_str) else {
        return Some(unreadable_worktree());
    };
    let Some(base_oid) = rec.get("baseOid").and_then(Value::as_str) else {
        return Some(unreadable_worktree());
    };
    if (!is_external && !is_git_oid(base_oid))
        || (is_external && !base_oid.is_empty() && !is_git_oid(base_oid))
    {
        return Some(unreadable_worktree());
    }
    let cwd = match rec.get("cwd") {
        None => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Some(unreadable_worktree()),
    };
    let repo = match rec.get("repo") {
        None => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Some(unreadable_worktree()),
    };
    let removed = match rec.get("removed") {
        None => None,
        Some(Value::String(s)) if s == "worktree" || s == "branch" => Some(s.clone()),
        _ => return Some(unreadable_worktree()),
    };
    let mut repositories = Vec::new();
    if let Some(repos_val) = rec.get("repositories") {
        let Some(repos) = repos_val.as_array() else {
            return Some(unreadable_worktree());
        };
        if repos.is_empty() && removed.is_none() {
            return Some(unreadable_worktree());
        }
        for repo in repos {
            let Some(r) = repo.as_object() else {
                return Some(unreadable_worktree());
            };
            let Some(repo_path) = r
                .get("repo")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Some(unreadable_worktree());
            };
            let Some(wt_path) = r
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Some(unreadable_worktree());
            };
            let Some(r_base) = r.get("base").and_then(Value::as_str) else {
                return Some(unreadable_worktree());
            };
            let Some(r_base_oid) = r
                .get("baseOid")
                .and_then(Value::as_str)
                .filter(|s| is_git_oid(s))
            else {
                return Some(unreadable_worktree());
            };
            repositories.push(StoredWorktreeRepo {
                repo: repo_path.to_owned(),
                path: wt_path.to_owned(),
                base: r_base.to_owned(),
                base_oid: r_base_oid.to_owned(),
            });
        }
    }
    let mut agent_copies = Vec::new();
    if let Some(copies) = rec.get("agentCopies").and_then(Value::as_array) {
        for item in copies {
            let Some(c) = item.as_object() else {
                continue;
            };
            let (Some(cp), Some(src), Some(digest)) = (
                c.get("path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty()),
                c.get("source")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty()),
                c.get("digest")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty()),
            ) else {
                continue;
            };
            agent_copies.push(AgentDirCopy {
                path: cp.to_owned(),
                source: src.to_owned(),
                digest: digest.to_owned(),
            });
        }
    }
    let pending = rec.get("pending").and_then(Value::as_bool) == Some(true);
    Some(StoredWorktree {
        path: path.to_owned(),
        cwd,
        repo,
        branch: branch.to_owned(),
        base: base.to_owned(),
        base_oid: base_oid.to_owned(),
        repositories,
        agent_copies,
        removed,
        pending,
        external_worktree: is_external,
        unreadable: false,
    })
}

fn parse_projects_file(raw: &Value, is_windows: bool) -> Result<Vec<ProjectRecord>, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(PROJECTS_VERSION) {
        return Err("request_failed");
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    if list.len() > MAX_PROJECTS {
        return Err("request_failed");
    }

    let mut seen_keys = HashSet::with_capacity(list.len());
    let mut records = Vec::with_capacity(list.len());
    for item in list {
        let rec = item.as_object().ok_or("request_failed")?;
        let path_str = rec
            .get("path")
            .and_then(Value::as_str)
            .ok_or("request_failed")?;
        rec.get("name")
            .and_then(Value::as_str)
            .ok_or("request_failed")?;
        if rec.get("addedAt").and_then(json_time_f64).is_none()
            || rec.get("lastOpenedAt").and_then(json_time_f64).is_none()
            || path_str.is_empty()
            || utf16_len(path_str) > MAX_PATH_U16
            || has_control_char(path_str)
            || !is_absolute_for_platform(path_str, is_windows)
        {
            return Err("request_failed");
        }
        let key = path_key(path_str, is_windows);
        if !seen_keys.insert(key.clone()) {
            return Err("request_failed");
        }
        let archived = match rec.get("archivedAt") {
            None | Some(Value::Null) => false,
            Some(v) => {
                if json_time_f64(v).is_none() {
                    return Err("request_failed");
                }
                true
            }
        };

        let mut seen_folders = HashSet::new();
        seen_folders.insert(key);
        let mut folders = Vec::new();
        if let Some(arr) = rec.get("folders").and_then(Value::as_array) {
            for entry in arr {
                if folders.len() >= MAX_PROJECT_FOLDERS {
                    break;
                }
                let Some(f) = entry.as_str() else {
                    continue;
                };
                if f.is_empty()
                    || utf16_len(f) > MAX_PATH_U16
                    || has_control_char(f)
                    || !is_absolute_for_platform(f, is_windows)
                {
                    continue;
                }
                if seen_folders.insert(path_key(f, is_windows)) {
                    folders.push(f.to_owned());
                }
            }
        }

        let mut seen_ignore = HashSet::new();
        let mut ignore_repositories = Vec::new();
        if let Some(arr) = rec.get("ignoreRepositories").and_then(Value::as_array) {
            for entry in arr {
                let Some(s) = entry.as_str() else {
                    continue;
                };
                let Some(norm) = normalize_relative_repo_path(s) else {
                    continue;
                };
                if seen_ignore.insert(relative_key(&norm, is_windows)) {
                    ignore_repositories.push(norm);
                }
            }
        }

        let mut seen_rem = HashSet::new();
        let mut remembered_repositories = Vec::new();
        if let Some(arr) = rec.get("rememberedRepositories").and_then(Value::as_array) {
            for entry in arr {
                if remembered_repositories.len() >= MAX_REMEMBERED_REPOSITORIES {
                    break;
                }
                let Some(s) = entry.as_str() else {
                    continue;
                };
                if let Some(norm) = normalize_relative_repo_path(s) {
                    if seen_rem.insert(format!("rel:{}", relative_key(&norm, is_windows))) {
                        remembered_repositories.push(norm);
                    }
                } else if is_absolute_for_platform(s, is_windows)
                    && !has_control_char(s)
                    && folders.iter().any(|f| is_inside(s, f, is_windows))
                    && seen_rem.insert(format!("abs:{}", path_key(s, is_windows)))
                {
                    remembered_repositories.push(s.to_owned());
                }
            }
        }

        let worktree = parse_project_worktree_settings(rec.get("worktree"), is_windows);

        records.push(ProjectRecord {
            path: path_str.to_owned(),
            folders,
            ignore_repositories,
            remembered_repositories,
            archived,
            worktree,
        });
    }

    Ok(records)
}

fn parse_project_worktree_settings(
    value: Option<&Value>,
    is_windows: bool,
) -> ProjectWorktreeSettings {
    let mut settings = ProjectWorktreeSettings::default();
    let Some(obj) = value.and_then(Value::as_object) else {
        return settings;
    };
    if let Some(tpl) = obj
        .get("branchTemplate")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && utf16_len(s) <= 200 && !has_control_char(s))
    {
        settings.branch_template = tpl.to_owned();
    }
    if let Some(arr) = obj.get("copy").and_then(Value::as_array) {
        let mut copy = Vec::new();
        for item in arr.iter().take(128) {
            if let Some(raw) = item
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && utf16_len(s) <= 512 && !s.contains('\0'))
                && !copy.iter().any(|c| c == raw)
            {
                copy.push(raw.to_owned());
            }
        }
        settings.copy = copy;
    }
    if let Some(setup_val) = obj.get("setup") {
        match setup_val {
            Value::Null => settings.setup = None,
            Value::String(s) if utf16_len(s) <= 8_000 && !s.contains('\0') => {
                let trimmed = s.trim();
                settings.setup = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            }
            _ => {}
        }
    }
    if let Some(mins) = obj.get("setupMinutes").and_then(json_safe_nonneg_u64)
        && matches!(mins, 10 | 30 | 60)
    {
        settings.setup_minutes = mins;
    }
    if let Some(wait) = obj.get("waitForSetup").and_then(Value::as_bool) {
        settings.wait_for_setup = wait;
    }
    if let Some(bots) = obj.get("botsOnCurrentBranch").and_then(Value::as_bool) {
        settings.bots_on_current_branch = bots;
    }
    if let Some(repos_val) = obj.get("repositories") {
        if repos_val.as_str() == Some("all") {
            settings.repositories = Some(DefaultRepositoriesSetting::All);
        } else if let Some(arr) = repos_val.as_array() {
            let list: Vec<String> = arr
                .iter()
                .take(MAX_PROJECT_FOLDERS)
                .filter_map(Value::as_str)
                .filter(|s| {
                    !s.is_empty()
                        && utf16_len(s) <= MAX_PATH_U16
                        && !has_control_char(s)
                        && is_absolute_for_platform(s, is_windows)
                })
                .map(str::to_owned)
                .collect();
            settings.repositories = Some(DefaultRepositoriesSetting::List(list));
        }
    }
    settings
}

fn read_sessions_bytes(profile: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    if !validate_profile_root(profile).map_err(|_| "request_failed")? {
        return Ok(None);
    }
    let Some((path, meta)) =
        probe_rel_entry(profile, &["state", "sessions.json"]).map_err(|_| "request_failed")?
    else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > MAX_SESSIONS_JSON_BYTES as u64 {
        return Err("request_failed");
    }
    let file = open_safe_regular_file(&path, &meta).map_err(|_| "request_failed")?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_SESSIONS_JSON_BYTES));
    file.take((MAX_SESSIONS_JSON_BYTES as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > MAX_SESSIONS_JSON_BYTES {
        return Err("request_failed");
    }
    Ok(Some(buf))
}

/// Atomically mutates the `worktree` object of every session in `state/sessions.json` whose
/// `worktree.path` matches `worktree_path`, preserving all other fields and sessions verbatim.
///
/// Serializes against concurrent session management writes via `catalog::session_write_guard()`
/// strictly around the read-modify-CAS-rename transaction.
pub(super) fn update_worktree_sessions<F>(
    profile: &Path,
    worktree_path: &str,
    is_windows: bool,
    cancel: Option<&AtomicBool>,
    mut mutate: F,
) -> Result<usize, &'static str>
where
    F: FnMut(&mut Map<String, Value>) -> Result<(), &'static str>,
{
    let _write_guard =
        crate::desktop::catalog::session_write_guard().map_err(|_| "request_failed")?;
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err("cancelled");
    }
    let original = read_sessions_bytes(profile)?.ok_or("conflict")?;
    let mut doc: Value = serde_json::from_slice(&original).map_err(|_| "request_failed")?;
    let obj = doc.as_object_mut().ok_or("request_failed")?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(SESSIONS_VERSION) {
        return Err("request_failed");
    }
    let list = obj
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .ok_or("request_failed")?;

    let mut matched = 0usize;
    for item in list.iter_mut() {
        let Some(rec) = item.as_object_mut() else {
            continue;
        };
        let Some(wt) = rec.get_mut("worktree").and_then(Value::as_object_mut) else {
            continue;
        };
        let matches = wt
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.is_empty() && same_path(p, worktree_path, is_windows));
        if matches {
            mutate(wt)?;
            matched += 1;
        }
    }
    if matched == 0 {
        return Err("conflict");
    }

    let next_bytes = serde_json::to_vec(&doc).map_err(|_| "request_failed")?;
    if next_bytes.len() > MAX_SESSIONS_JSON_BYTES {
        return Err("request_failed");
    }

    // Compare-and-swap against disk before renaming to avoid clobbering concurrent writes.
    if read_sessions_bytes(profile)?.as_deref() != Some(original.as_slice()) {
        return Err("conflict");
    }
    if next_bytes == original {
        return Ok(matched);
    }

    let state_dir = profile.join("state");
    let mut temp = tempfile::NamedTempFile::new_in(&state_dir).map_err(|_| "request_failed")?;
    temp.write_all(&next_bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "request_failed")?;
    temp.persist(state_dir.join("sessions.json"))
        .map_err(|_| "request_failed")?;
    Ok(matched)
}

// ---------------------------------------------------------------------------
// Project repository discovery (shared directly with `desktop::git`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct DiscoveredProjectRepo {
    pub(super) path: String,
    pub(super) name: String,
}

pub(super) fn discover_project_repositories(
    project: &ProjectRecord,
    is_windows: bool,
) -> Vec<DiscoveredProjectRepo> {
    if project.archived || !is_existing_dir(&project.path) {
        return Vec::new();
    }

    let rows = crate::desktop::git::project_repositories(
        &project.path,
        &project.folders,
        &project.ignore_repositories,
        &project.remembered_repositories,
    );

    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        if row.get("git").and_then(Value::as_bool) != Some(true)
            || row.get("missing").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let Some(raw_path) = row
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !is_existing_dir(raw_path) {
            continue;
        }
        let resolved = resolve_path(raw_path, is_windows);
        let canon = canonicalize_clean(&resolved, is_windows).unwrap_or_else(|| resolved.clone());
        if !seen.insert(path_key(&canon, is_windows)) {
            continue;
        }
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| super::paths::display_repo_name(&resolved));
        out.push(DiscoveredProjectRepo {
            path: resolved,
            name,
        });
    }
    out
}
