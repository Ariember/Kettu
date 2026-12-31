//! Safe bounded readers for desktop profile `projects.json` and `sessions.json`
//! state used to authorize multi-repository workspaces and task-folder worktrees.

use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::Path;

use serde_json::Value;

use super::paths::{
    canonicalize_clean, is_absolute_for_platform, is_inside, is_symlink_or_reparse,
    normalize_repository_path, path_key, read_bounded_utf8_nofollow, relative_key, utf16_len,
};

const PROJECTS_VERSION: u64 = 1;
const SESSIONS_VERSION: u64 = 1;
const MAX_PROJECTS: usize = 4_096;
const MAX_SESSIONS: usize = 10_000;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_PATH_U16: usize = 32_768;
pub(super) const MAX_REMEMBERED_REPOSITORIES: usize = 200;

#[derive(Debug, Clone)]
pub(super) struct ProjectRecord {
    pub(super) path: String,
    pub(super) folders: Vec<String>,
    pub(super) ignore_repositories: Vec<String>,
    pub(super) remembered_repositories: Vec<String>,
    pub(super) archived: bool,
}

#[derive(Debug, Clone)]
pub(super) struct WorktreeRepoEntry {
    pub(super) repo: String,
    pub(super) path: String,
}

#[derive(Debug, Clone)]
pub(super) struct TaskWorktree {
    pub(super) owner_project_path: String,
    pub(super) repositories: Vec<WorktreeRepoEntry>,
}

fn safe_symlink_meta(path: &Path) -> Result<Option<Metadata>, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_symlink_or_reparse(&meta) => Err(super::super::HOST),
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(super::super::HOST),
    }
}

fn read_state_json(
    profile: &Path,
    file_name: &str,
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some(profile_meta) = safe_symlink_meta(profile)? else {
        return Ok(None);
    };
    if !profile_meta.is_dir() {
        return Err(super::super::HOST);
    }
    let state_dir = profile.join("state");
    let Some(state_meta) = safe_symlink_meta(&state_dir)? else {
        return Ok(None);
    };
    if !state_meta.is_dir() {
        return Err(super::super::HOST);
    }
    if safe_symlink_meta(&state_dir.join("project-move"))?.is_some()
        || safe_symlink_meta(&state_dir.join("project-move-request.json"))?.is_some()
    {
        return Err(super::super::HOST);
    }
    let Some(raw) = read_bounded_utf8_nofollow(&state_dir.join(file_name), max_bytes)? else {
        return Ok(None);
    };
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|_| super::super::HOST)
}

pub(super) fn load_projects(
    profile: &Path,
    is_windows: bool,
) -> Result<Vec<ProjectRecord>, &'static str> {
    let Some(raw) = read_state_json(profile, "projects.json", MAX_PROJECTS_JSON_BYTES)? else {
        return Ok(Vec::new());
    };
    parse_projects_file(&raw, is_windows)
}

fn parse_projects_file(raw: &Value, is_windows: bool) -> Result<Vec<ProjectRecord>, &'static str> {
    let obj = raw.as_object().ok_or(super::super::HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(PROJECTS_VERSION) {
        return Err(super::super::HOST);
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(super::super::HOST)?;
    if list.len() > MAX_PROJECTS {
        return Err(super::super::HOST);
    }

    let valid_time = |v: Option<&Value>| {
        v.and_then(Value::as_f64)
            .is_some_and(|n| n.is_finite() && n >= 0.0)
    };
    let mut seen_keys = HashSet::with_capacity(list.len());
    let mut records = Vec::with_capacity(list.len());

    for item in list {
        let rec = item.as_object().ok_or(super::super::HOST)?;
        let path_str = rec
            .get("path")
            .and_then(Value::as_str)
            .ok_or(super::super::HOST)?;
        rec.get("name")
            .and_then(Value::as_str)
            .ok_or(super::super::HOST)?;
        if !valid_time(rec.get("addedAt"))
            || !valid_time(rec.get("lastOpenedAt"))
            || path_str.is_empty()
            || utf16_len(path_str) > MAX_PATH_U16
            || path_str.chars().any(char::is_control)
            || !is_absolute_for_platform(path_str, is_windows)
        {
            return Err(super::super::HOST);
        }

        let key = path_key(path_str, is_windows);
        if !seen_keys.insert(key.clone()) {
            return Err(super::super::HOST);
        }

        let archived = match rec.get("archivedAt") {
            None | Some(Value::Null) => false,
            Some(v) => {
                if !valid_time(Some(v)) {
                    return Err(super::super::HOST);
                }
                true
            }
        };

        let mut seen_folders = HashSet::new();
        seen_folders.insert(key);
        let mut folders = Vec::new();
        if let Some(raw_folders) = rec.get("folders").filter(|v| !v.is_null()) {
            let arr = raw_folders.as_array().ok_or(super::super::HOST)?;
            for entry in arr {
                let Some(folder) = entry.as_str() else {
                    continue;
                };
                if folder.is_empty()
                    || utf16_len(folder) > MAX_PATH_U16
                    || folder.chars().any(char::is_control)
                    || !is_absolute_for_platform(folder, is_windows)
                {
                    continue;
                }
                let fkey = path_key(folder, is_windows);
                if seen_folders.insert(fkey) {
                    folders.push(folder.to_owned());
                }
            }
        }

        let mut seen_ignore = HashSet::new();
        let mut ignore_repositories = Vec::new();
        if let Some(raw_ignore) = rec.get("ignoreRepositories").filter(|v| !v.is_null()) {
            let arr = raw_ignore.as_array().ok_or(super::super::HOST)?;
            for entry in arr {
                let Some(raw_str) = entry.as_str() else {
                    continue;
                };
                let Some(normalized) = normalize_repository_path(raw_str) else {
                    continue;
                };
                let rkey = relative_key(&normalized, is_windows);
                if seen_ignore.insert(rkey) {
                    ignore_repositories.push(normalized);
                }
            }
        }

        let mut seen_remembered = HashSet::new();
        let mut remembered_repositories = Vec::new();
        if let Some(raw_rem) = rec.get("rememberedRepositories").filter(|v| !v.is_null()) {
            let arr = raw_rem.as_array().ok_or(super::super::HOST)?;
            for entry in arr {
                if remembered_repositories.len() >= MAX_REMEMBERED_REPOSITORIES {
                    break;
                }
                let Some(raw_str) = entry.as_str() else {
                    continue;
                };
                if let Some(normalized) = normalize_repository_path(raw_str) {
                    let rkey = format!("rel:{}", relative_key(&normalized, is_windows));
                    if seen_remembered.insert(rkey) {
                        remembered_repositories.push(normalized);
                    }
                    continue;
                }
                if is_absolute_for_platform(raw_str, is_windows)
                    && !raw_str.chars().any(char::is_control)
                    && folders
                        .iter()
                        .any(|folder| is_inside(raw_str, folder, is_windows))
                {
                    let akey = format!("abs:{}", path_key(raw_str, is_windows));
                    if seen_remembered.insert(akey) {
                        remembered_repositories.push(raw_str.to_owned());
                    }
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

pub(super) fn find_project<'a>(
    projects: &'a [ProjectRecord],
    target: &str,
    is_windows: bool,
) -> Option<&'a ProjectRecord> {
    let target_key = path_key(target, is_windows);
    if let Some(found) = projects
        .iter()
        .find(|p| path_key(&p.path, is_windows) == target_key)
    {
        return Some(found);
    }
    let canon_target = canonicalize_clean(target, is_windows)?;
    let canon_key = path_key(&canon_target, is_windows);
    projects.iter().find(|p| {
        canonicalize_clean(&p.path, is_windows)
            .is_some_and(|cp| path_key(&cp, is_windows) == canon_key)
    })
}

pub(super) fn find_task_worktree(
    profile: &Path,
    root: &str,
    is_windows: bool,
) -> Result<Option<TaskWorktree>, &'static str> {
    let Some(raw) = read_state_json(profile, "sessions.json", MAX_SESSIONS_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = raw.as_object().ok_or(super::super::HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(SESSIONS_VERSION) {
        return Err(super::super::HOST);
    }
    let sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(super::super::HOST)?;
    if sessions.len() > MAX_SESSIONS {
        return Err(super::super::HOST);
    }

    let mut root_keys = vec![path_key(root, is_windows)];
    if let Some(canon) = canonicalize_clean(root, is_windows) {
        let ck = path_key(&canon, is_windows);
        if !root_keys.contains(&ck) {
            root_keys.push(ck);
        }
    }
    let matches_key = |candidate: &str| {
        let k = path_key(candidate, is_windows);
        root_keys.iter().any(|rk| rk == &k)
    };

    for item in sessions {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(wt) = rec.get("worktree").and_then(Value::as_object) else {
            continue;
        };
        if wt.get("removed").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(wt_path) = wt
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && is_absolute_for_platform(s, is_windows))
        else {
            continue;
        };
        let Some(raw_repos) = wt.get("repositories").and_then(Value::as_array) else {
            continue;
        };
        if raw_repos.is_empty() {
            continue;
        }
        let mut repos = Vec::with_capacity(raw_repos.len());
        let mut valid = true;
        for entry in raw_repos {
            let Some(e) = entry.as_object() else {
                valid = false;
                break;
            };
            let Some(repo) = e
                .get("repo")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && is_absolute_for_platform(s, is_windows))
            else {
                valid = false;
                break;
            };
            let Some(path) = e
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && is_absolute_for_platform(s, is_windows))
            else {
                valid = false;
                break;
            };
            repos.push(WorktreeRepoEntry {
                repo: repo.to_owned(),
                path: path.to_owned(),
            });
        }
        if !valid {
            continue;
        }

        let cwd_match = wt
            .get("cwd")
            .and_then(Value::as_str)
            .is_some_and(&matches_key);
        let repo_match = repos.iter().any(|r| matches_key(&r.path));
        let inside_wt = is_inside(root, wt_path, is_windows)
            || canonicalize_clean(root, is_windows)
                .zip(canonicalize_clean(wt_path, is_windows))
                .is_some_and(|(cr, cw)| is_inside(&cr, &cw, is_windows));

        if matches_key(wt_path) || cwd_match || repo_match || inside_wt {
            let owner = rec
                .get("projectOwner")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    rec.get("projectPath")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("")
                .to_owned();
            return Ok(Some(TaskWorktree {
                owner_project_path: owner,
                repositories: repos,
            }));
        }
    }

    Ok(None)
}
