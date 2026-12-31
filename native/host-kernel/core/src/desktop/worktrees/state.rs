//! Safe bounded profile state readers (`sessions.json`, `projects.json`, `settings.json`)
//! and project repository discovery for the native desktop `worktrees` service.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::paths::{
    canonicalize_clean, has_control_char, is_absolute_for_platform, is_existing_dir, is_inside,
    is_symlink_or_reparse, normalize_relative_repo_path, path_key, relative_key, resolve_path,
    utf16_len,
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
pub(super) struct ProjectRecord {
    pub(super) path: String,
    pub(super) folders: Vec<String>,
    pub(super) ignore_repositories: Vec<String>,
    pub(super) remembered_repositories: Vec<String>,
    pub(super) archived: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ProfileState {
    pub(super) sessions: Vec<SessionRecord>,
    pub(super) projects: Vec<ProjectRecord>,
    pub(super) zh_locale: bool,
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

    pub(super) fn find_project(&self, target: &str, is_windows: bool) -> Option<&ProjectRecord> {
        let target_key = path_key(target, is_windows);
        if let Some(found) = self
            .projects
            .iter()
            .find(|p| path_key(&p.path, is_windows) == target_key)
        {
            return Some(found);
        }
        let canon = canonicalize_clean(target, is_windows)?;
        let canon_key = path_key(&canon, is_windows);
        self.projects.iter().find(|p| {
            canonicalize_clean(&p.path, is_windows)
                .is_some_and(|cp| path_key(&cp, is_windows) == canon_key)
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
            zh_locale: false,
        });
    }

    if probe_rel_entry(profile, &["update-resume.json"])?.is_some() {
        return Err("needs_host");
    }

    let zh_locale = load_zh_locale(profile)?;

    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Ok(ProfileState {
            sessions: Vec::new(),
            projects: Vec::new(),
            zh_locale,
        });
    };
    if !state_meta.is_dir() {
        return Err("needs_host");
    }

    if probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
        || probe_rel_entry(profile, &["state", "sessions-unreadable.json"])?.is_some()
    {
        return Err("needs_host");
    }

    check_running_sessions(profile)?;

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
        zh_locale,
    })
}

fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("needs_host");
    }
    if profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("needs_host");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("needs_host");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("needs_host"),
    }
}

fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err("needs_host");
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
            return Err("needs_host");
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("needs_host");
                }
                if !is_last {
                    if !meta.is_dir() {
                        return Err("needs_host");
                    }
                } else {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("needs_host"),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) || !lstat_meta.is_file() {
        return Err("needs_host");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| "needs_host")?;
    let opened_meta = file.metadata().map_err(|_| "needs_host")?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err("needs_host");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err("needs_host");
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
        return Err("needs_host");
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "needs_host")?;
    if buf.len() > max_bytes {
        return Err("needs_host");
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|_| "needs_host")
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

fn load_zh_locale(profile: &Path) -> Result<bool, &'static str> {
    let Some(raw) = read_safe_json(profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = raw.as_object().ok_or("needs_host")?;
    if let Some(v) = obj.get("version") {
        let ver = json_safe_nonneg_u64(v).ok_or("needs_host")?;
        if ver > SETTINGS_VERSION {
            return Err("needs_host");
        }
    }
    let lang = obj
        .get("general")
        .and_then(Value::as_object)
        .and_then(|g| g.get("language"))
        .and_then(Value::as_str);
    Ok(lang.is_some_and(|l| l.eq_ignore_ascii_case("zh-CN") || l.starts_with("zh")))
}

fn check_running_sessions(profile: &Path) -> Result<(), &'static str> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "running-sessions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = raw.as_object().ok_or("needs_host")?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(RUNNING_SESSIONS_VERSION) {
        return Err("needs_host");
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if !sessions.is_empty() {
        return Err("needs_host");
    }
    Ok(())
}

fn parse_sessions_file(raw: &Value) -> Result<Vec<SessionRecord>, &'static str> {
    let obj = raw.as_object().ok_or("needs_host")?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(SESSIONS_VERSION) {
        return Err("needs_host");
    }
    let list = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if list.len() > MAX_SESSIONS {
        return Err("needs_host");
    }

    let mut seen_ids = HashSet::with_capacity(list.len());
    let mut sessions = Vec::with_capacity(list.len());
    for item in list {
        let rec = item.as_object().ok_or("needs_host")?;
        let id = rec
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("needs_host")?;
        if !seen_ids.insert(id.to_owned()) {
            return Err("needs_host");
        }
        let project_path = rec
            .get("projectPath")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        let project_owner = rec
            .get("projectOwner")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let title = match rec.get("title") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err("needs_host"),
        };
        let custom_title = rec
            .get("customTitle")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let parent_id = match rec.get("parentId") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err("needs_host"),
        };
        let raw_origin = match rec.get("origin").and_then(Value::as_str) {
            Some("user") => SessionOrigin::User,
            Some("subagent") => SessionOrigin::Subagent,
            Some("routine") => SessionOrigin::Routine,
            Some("task") => SessionOrigin::Task,
            Some("bot_main") => SessionOrigin::BotMain,
            Some("bot_work") => SessionOrigin::BotWork,
            _ => return Err("needs_host"),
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
            Some(v) => Some(json_safe_nonneg_u64(v).ok_or("needs_host")?),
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
    let obj = raw.as_object().ok_or("needs_host")?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(PROJECTS_VERSION) {
        return Err("needs_host");
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or("needs_host")?;
    if list.len() > MAX_PROJECTS {
        return Err("needs_host");
    }

    let mut seen_keys = HashSet::with_capacity(list.len());
    let mut records = Vec::with_capacity(list.len());
    for item in list {
        let rec = item.as_object().ok_or("needs_host")?;
        let path_str = rec
            .get("path")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        rec.get("name")
            .and_then(Value::as_str)
            .ok_or("needs_host")?;
        if rec.get("addedAt").and_then(json_time_f64).is_none()
            || rec.get("lastOpenedAt").and_then(json_time_f64).is_none()
            || path_str.is_empty()
            || utf16_len(path_str) > MAX_PATH_U16
            || has_control_char(path_str)
            || !is_absolute_for_platform(path_str, is_windows)
        {
            return Err("needs_host");
        }
        let key = path_key(path_str, is_windows);
        if !seen_keys.insert(key.clone()) {
            return Err("needs_host");
        }
        let archived = match rec.get("archivedAt") {
            None | Some(Value::Null) => false,
            Some(v) => {
                if json_time_f64(v).is_none() {
                    return Err("needs_host");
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

        records.push(ProjectRecord {
            path: path_str.to_owned(),
            folders,
            ignore_repositories,
            remembered_repositories,
            archived,
        });
    }

    Ok(records)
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
