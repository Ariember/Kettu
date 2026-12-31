//! Multi-repository task-folder layout, root preparation, safe container removal,
//! and plain-entry sharing for the native desktop `worktrees` service.
//!
//! Mirrors `native/host-kernel/src/worktrees/layout.rs`, `verify.rs`, and `task_folder.rs`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::git_inspect::{
    DEFAULT_AGENT_DIR_MAX_BYTES, DEFAULT_AGENT_DIR_MAX_FILES, LIGHTWEIGHT_AGENT_CONFIG_DIRS,
};
use super::paths::{
    canonicalize_clean, dirname_for_platform, fold_ref, folder_name, is_inside, is_node_absolute,
    is_symlink_or_junction, is_symlink_or_reparse, join_path, path_key, relative_path,
    resolve_path, resolve_relative, same_path, split_root_and_segments, unlink_link_entry,
};
use super::state::{AgentDirCopy, DefaultRepositoriesSetting};

pub(super) const WORKTREE_DEFAULT_REPO_LIMIT: usize = 8;
pub(super) const DEFAULT_REMOVE_RETRY_DELAYS_MS: &[u64] = &[150, 400, 900];
const MAX_SHARE_DEPTH: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RepoPathMapping {
    pub(super) repo: String,
    pub(super) path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TaskFolderLayout {
    pub(super) project_root: String,
    pub(super) cwd: String,
    pub(super) repositories: Vec<RepoPathMapping>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrepareTargetStatus {
    Missing,
    EmptyDir,
    UnlinkedSymlink,
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SelectRepositoriesResult {
    Ok(Vec<String>),
    Empty,
    TooMany,
    Invalid(String),
}

fn fold_segment(segment: &str, is_windows: bool) -> String {
    if is_windows {
        segment.to_lowercase()
    } else {
        segment.to_owned()
    }
}

fn split_resolved(value: &str, is_windows: bool) -> (String, Vec<String>) {
    let resolved = resolve_path(value, is_windows);
    let (root, segs) = split_root_and_segments(&resolved, is_windows);
    (
        root.to_owned(),
        segs.into_iter().map(str::to_owned).collect(),
    )
}

fn join_root_segments(root: &str, segments: &[String], is_windows: bool) -> String {
    let mut out = root.to_owned();
    for seg in segments {
        out = join_path(&out, seg, is_windows);
    }
    out
}

pub(super) fn lowest_common_ancestor(paths: &[String], is_windows: bool) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let split: Vec<(String, Vec<String>)> = paths
        .iter()
        .map(|p| split_resolved(p, is_windows))
        .collect();
    let (first_root, first_segs) = &split[0];
    if first_root.is_empty() {
        return None;
    }
    let first_root_key = fold_segment(first_root, is_windows);
    for (root, _) in &split[1..] {
        if fold_segment(root, is_windows) != first_root_key {
            return None;
        }
    }
    let min_len = split.iter().map(|(_, segs)| segs.len()).min().unwrap_or(0);
    let mut common = Vec::new();
    for idx in 0..min_len {
        let candidate = &first_segs[idx];
        let key = fold_segment(candidate, is_windows);
        if split
            .iter()
            .all(|(_, segs)| fold_segment(&segs[idx], is_windows) == key)
        {
            common.push(candidate.clone());
        } else {
            break;
        }
    }
    if common.is_empty() {
        Some(first_root.clone())
    } else {
        Some(join_root_segments(first_root, &common, is_windows))
    }
}

fn unique_flat_name(desired: &str, used: &mut HashSet<String>) -> String {
    let mut base = String::with_capacity(desired.len());
    let mut prev_sep = false;
    for ch in desired.chars() {
        if ch == '/' || ch == '\\' {
            if !prev_sep {
                base.push('-');
                prev_sep = true;
            }
        } else {
            base.push(ch);
            prev_sep = false;
        }
    }
    let trimmed = base.trim();
    let base = if trimmed.is_empty() { "repo" } else { trimmed };
    for n in 1usize.. {
        let candidate = if n == 1 {
            base.to_owned()
        } else {
            format!("{base}-{n}")
        };
        let key = fold_ref(&candidate);
        if used.insert(key) {
            return candidate;
        }
    }
    unreachable!()
}

pub(super) fn compute_task_folder_layout(
    container_root: &str,
    project_root: &str,
    session_cwd: &str,
    repositories: &[String],
    is_windows: bool,
) -> Result<TaskFolderLayout, &'static str> {
    let container_root = resolve_path(container_root, is_windows);
    let project_root = resolve_path(project_root, is_windows);
    let session_cwd = resolve_path(session_cwd, is_windows);
    let repos: Vec<String> = repositories
        .iter()
        .map(|repo| resolve_path(repo, is_windows))
        .collect();

    let mut all_paths = Vec::with_capacity(2 + repos.len());
    all_paths.push(project_root.clone());
    all_paths.push(session_cwd.clone());
    all_paths.extend(repos.iter().cloned());

    if let Some(common_root) = lowest_common_ancestor(&all_paths, is_windows) {
        let map_relative = |source: &str| -> Result<String, &'static str> {
            let rel = relative_path(&common_root, source, is_windows);
            if rel.is_empty() {
                return Ok(container_root.clone());
            }
            let target = resolve_relative(&container_root, &rel, is_windows);
            if !is_inside(&target, &container_root, is_windows) {
                return Err("request_failed");
            }
            Ok(target)
        };
        let mapped_project_root = map_relative(&project_root)?;
        let mapped_cwd = map_relative(&session_cwd)?;
        let mut mapped_repos = Vec::with_capacity(repos.len());
        for repo in repos {
            let path = map_relative(&repo)?;
            mapped_repos.push(RepoPathMapping { repo, path });
        }
        return Ok(TaskFolderLayout {
            project_root: mapped_project_root,
            cwd: mapped_cwd,
            repositories: mapped_repos,
        });
    }

    let mut used = HashSet::new();
    let mut assigned: HashMap<String, String> = HashMap::new();
    let project_base = unique_flat_name(&folder_name(&project_root, is_windows), &mut used);
    let mapped_project_root = join_path(&container_root, &project_base, is_windows);
    assigned.insert(
        path_key(&project_root, is_windows),
        mapped_project_root.clone(),
    );

    let mut map_flat = |source: &str| -> String {
        let key = path_key(source, is_windows);
        if let Some(existing) = assigned.get(&key) {
            return existing.clone();
        }
        if is_inside(source, &project_root, is_windows) {
            let rel = relative_path(&project_root, source, is_windows);
            let target = resolve_relative(&mapped_project_root, &rel, is_windows);
            assigned.insert(key, target.clone());
            return target;
        }
        let name = unique_flat_name(&folder_name(source, is_windows), &mut used);
        let target = join_path(&container_root, &name, is_windows);
        assigned.insert(key, target.clone());
        target
    };

    let mapped_cwd = map_flat(&session_cwd);
    let mut mapped_repos = Vec::with_capacity(repos.len());
    for repo in repos {
        let path = map_flat(&repo);
        mapped_repos.push(RepoPathMapping { repo, path });
    }
    Ok(TaskFolderLayout {
        project_root: mapped_project_root,
        cwd: mapped_cwd,
        repositories: mapped_repos,
    })
}

fn infer_common_root(
    source: &str,
    target: &str,
    container_root: &str,
    is_windows: bool,
) -> Option<String> {
    if same_path(target, container_root, is_windows) {
        return Some(source.to_owned());
    }
    if !is_inside(target, container_root, is_windows) {
        return None;
    }
    let rel = relative_path(container_root, target, is_windows);
    let rel_parts: Vec<&str> = rel
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty())
        .collect();
    let (src_root, src_segs) = split_resolved(source, is_windows);
    if rel_parts.is_empty() || rel_parts.len() > src_segs.len() {
        return None;
    }
    let offset = src_segs.len() - rel_parts.len();
    for (i, part) in rel_parts.iter().enumerate() {
        if fold_segment(&src_segs[offset + i], is_windows) != fold_segment(part, is_windows) {
            return None;
        }
    }
    let prefix = &src_segs[..offset];
    if prefix.is_empty() {
        Some(src_root)
    } else {
        Some(join_root_segments(&src_root, prefix, is_windows))
    }
}

pub(super) fn resolve_added_repository_path(
    container_root: &str,
    session_cwd: &str,
    existing_cwd: &str,
    existing_repos: &[RepoPathMapping],
    new_repo: &str,
    is_windows: bool,
) -> String {
    let container_root = resolve_path(container_root, is_windows);
    let new_repo = resolve_path(new_repo, is_windows);

    let mut anchors = Vec::with_capacity(1 + existing_repos.len());
    anchors.push((
        resolve_path(session_cwd, is_windows),
        resolve_path(existing_cwd, is_windows),
    ));
    for entry in existing_repos {
        anchors.push((
            resolve_path(&entry.repo, is_windows),
            resolve_path(&entry.path, is_windows),
        ));
    }

    let occupied_keys: HashSet<String> = existing_repos
        .iter()
        .map(|entry| path_key(&entry.path, is_windows))
        .collect();

    for (source, target) in &anchors {
        let Some(inferred) = infer_common_root(source, target, &container_root, is_windows) else {
            continue;
        };
        if same_path(&new_repo, &inferred, is_windows)
            || !is_inside(&new_repo, &inferred, is_windows)
        {
            continue;
        }
        let rel = relative_path(&inferred, &new_repo, is_windows);
        if rel.is_empty() || rel.starts_with("..") || is_node_absolute(&rel, is_windows) {
            continue;
        }
        let candidate = resolve_relative(&container_root, &rel, is_windows);
        if !is_inside(&candidate, &container_root, is_windows) {
            continue;
        }
        if !occupied_keys.contains(&path_key(&candidate, is_windows)) {
            return candidate;
        }
    }

    let mut used_names = HashSet::new();
    let mut targets = Vec::with_capacity(1 + existing_repos.len());
    targets.push(existing_cwd);
    for entry in existing_repos {
        targets.push(entry.path.as_str());
    }
    for target in targets {
        if !is_inside(target, &container_root, is_windows) {
            continue;
        }
        let rel = relative_path(&container_root, target, is_windows);
        if let Some(first_seg) = rel.split(['/', '\\']).find(|seg| !seg.is_empty()) {
            used_names.insert(fold_ref(first_seg));
        }
    }
    let name = unique_flat_name(&folder_name(&new_repo, is_windows), &mut used_names);
    join_path(&container_root, &name, is_windows)
}

fn strip_trailing_relative(
    target: &str,
    rel_path: &str,
    container_root: &str,
    is_windows: bool,
) -> Option<String> {
    let rel_parts: Vec<&str> = rel_path
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty())
        .collect();
    if rel_parts.is_empty() {
        return (same_path(target, container_root, is_windows)
            || is_inside(target, container_root, is_windows))
        .then(|| target.to_owned());
    }
    let (target_root, target_segs) = split_resolved(target, is_windows);
    if rel_parts.len() > target_segs.len() {
        return None;
    }
    let offset = target_segs.len() - rel_parts.len();
    for (i, part) in rel_parts.iter().enumerate() {
        if fold_segment(&target_segs[offset + i], is_windows) != fold_segment(part, is_windows) {
            return None;
        }
    }
    let prefix = &target_segs[..offset];
    let candidate = if prefix.is_empty() {
        target_root
    } else {
        join_root_segments(&target_root, prefix, is_windows)
    };
    (same_path(&candidate, container_root, is_windows)
        || is_inside(&candidate, container_root, is_windows))
    .then_some(candidate)
}

pub(super) fn infer_task_folder_project_root(
    container_root: &str,
    project_root: &str,
    session_cwd: &str,
    existing_cwd: &str,
    repositories: &[RepoPathMapping],
    is_windows: bool,
) -> String {
    let container_root = resolve_path(container_root, is_windows);
    let project_root = resolve_path(project_root, is_windows);
    let session_cwd = resolve_path(session_cwd, is_windows);
    let existing_cwd = resolve_path(existing_cwd, is_windows);

    if same_path(&project_root, &session_cwd, is_windows) {
        if same_path(&existing_cwd, &container_root, is_windows)
            || is_inside(&existing_cwd, &container_root, is_windows)
        {
            return existing_cwd;
        }
    } else if is_inside(&session_cwd, &project_root, is_windows) {
        let rel = relative_path(&project_root, &session_cwd, is_windows);
        if let Some(inferred) =
            strip_trailing_relative(&existing_cwd, &rel, &container_root, is_windows)
        {
            return inferred;
        }
    }

    for entry in repositories {
        let repo = resolve_path(&entry.repo, is_windows);
        let target = resolve_path(&entry.path, is_windows);
        if same_path(&repo, &project_root, is_windows) {
            if same_path(&target, &container_root, is_windows)
                || is_inside(&target, &container_root, is_windows)
            {
                return target;
            }
            continue;
        }
        if is_inside(&repo, &project_root, is_windows) {
            let rel = relative_path(&project_root, &repo, is_windows);
            if let Some(inferred) =
                strip_trailing_relative(&target, &rel, &container_root, is_windows)
            {
                return inferred;
            }
        }
    }

    let repo_list: Vec<String> = repositories.iter().map(|e| e.repo.clone()).collect();
    compute_task_folder_layout(
        &container_root,
        &project_root,
        &session_cwd,
        &repo_list,
        is_windows,
    )
    .map(|layout| layout.project_root)
    .unwrap_or(container_root)
}

/// Splits items into nesting layers so ancestor directories always run before their descendants.
pub(super) fn group_by_nesting_layers<T: Clone>(
    items: &[T],
    path_of: impl Fn(&T) -> &str,
    is_windows: bool,
) -> Vec<Vec<T>> {
    let mut remaining: Vec<T> = items.to_vec();
    let mut layers: Vec<Vec<T>> = Vec::new();
    while !remaining.is_empty() {
        let mut layer = Vec::new();
        let mut next = Vec::new();
        for (i, item) in remaining.iter().enumerate() {
            let target = path_of(item);
            let has_parent_in_remaining = remaining
                .iter()
                .enumerate()
                .any(|(j, other)| j != i && is_inside(target, path_of(other), is_windows));
            if has_parent_in_remaining {
                next.push(item.clone());
            } else {
                layer.push(item.clone());
            }
        }
        if layer.is_empty() {
            layers.push(next);
            break;
        }
        layers.push(layer);
        remaining = next;
    }
    layers
}

/// Orders entries by path depth so deeper nested repositories are removed before their parents.
pub(super) fn sort_deepest_first<T: Clone>(
    items: &[T],
    path_of: impl Fn(&T) -> &str,
    is_windows: bool,
) -> Vec<T> {
    let mut out: Vec<T> = items.to_vec();
    out.sort_by(|a, b| {
        let depth_a = split_resolved(path_of(a), is_windows).1.len();
        let depth_b = split_resolved(path_of(b), is_windows).1.len();
        depth_b.cmp(&depth_a)
    });
    out
}

pub(super) fn has_nested_child(entry_path: &str, all_paths: &[&str], is_windows: bool) -> bool {
    all_paths
        .iter()
        .any(|other| *other != entry_path && is_inside(other, entry_path, is_windows))
}

pub(super) fn select_worktree_repositories(
    available: &[String],
    requested: Option<&[String]>,
    setting: Option<&DefaultRepositoriesSetting>,
    is_windows: bool,
    limit: usize,
) -> SelectRepositoriesResult {
    let mut available_by_key: HashMap<String, String> = HashMap::new();
    let mut available_order: Vec<String> = Vec::new();
    for repo in available {
        let key = path_key(repo, is_windows);
        if let std::collections::hash_map::Entry::Vacant(entry) = available_by_key.entry(key) {
            entry.insert(repo.clone());
            available_order.push(repo.clone());
        }
    }

    if let Some(req) = requested {
        if req.is_empty() {
            return SelectRepositoriesResult::Empty;
        }
        let mut seen = HashSet::new();
        let mut selected = Vec::new();
        for raw in req {
            let key = path_key(raw, is_windows);
            let Some(matched) = available_by_key.get(&key) else {
                return SelectRepositoriesResult::Invalid(raw.clone());
            };
            if seen.insert(key) {
                selected.push(matched.clone());
            }
        }
        return SelectRepositoriesResult::Ok(selected);
    }

    if available.is_empty() {
        return SelectRepositoriesResult::Empty;
    }

    if let Some(setting) = setting {
        match setting {
            DefaultRepositoriesSetting::All => {
                return SelectRepositoriesResult::Ok(available_order);
            }
            DefaultRepositoriesSetting::List(list) => {
                let mut seen = HashSet::new();
                let mut selected = Vec::new();
                for raw in list {
                    let key = path_key(raw, is_windows);
                    let Some(matched) = available_by_key.get(&key) else {
                        continue;
                    };
                    if seen.insert(key) {
                        selected.push(matched.clone());
                    }
                }
                return if selected.is_empty() {
                    SelectRepositoriesResult::Empty
                } else {
                    SelectRepositoriesResult::Ok(selected)
                };
            }
        }
    }

    if available_by_key.len() <= limit {
        SelectRepositoriesResult::Ok(available_order)
    } else {
        SelectRepositoriesResult::TooMany
    }
}

fn check_dir_writable(dir: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(Path::new(dir).as_os_str().as_bytes())
            .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        let rc = unsafe { libc::access(c_path.as_ptr(), libc::W_OK) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let meta = fs::metadata(dir)?;
        if meta.permissions().readonly() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "directory is read-only",
            ));
        }
        Ok(())
    }
}

fn is_fallback_root_error(err: &io::Error) -> bool {
    if err.kind() == ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(unix)]
    if matches!(
        err.raw_os_error(),
        Some(libc::EACCES | libc::EPERM | libc::EROFS)
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(5 | 19)) {
        return true;
    }
    false
}

/// Ensures the parent root folder for new worktrees exists and is canonicalized.
pub(super) fn ensure_worktree_root(
    configured_root: Option<&str>,
    owner_root: &str,
    is_windows: bool,
) -> Result<String, &'static str> {
    if let Some(root) = configured_root {
        fs::create_dir_all(root).map_err(|_| "request_failed")?;
        return canonicalize_clean(root, is_windows).ok_or("request_failed");
    }

    let canon_owner = canonicalize_clean(owner_root, is_windows)
        .unwrap_or_else(|| resolve_path(owner_root, is_windows));
    let name = folder_name(&canon_owner, is_windows);
    let parent = dirname_for_platform(&canon_owner, is_windows);
    if !name.is_empty() && !parent.is_empty() {
        let beside = join_path(&parent, &format!("{name}-worktrees"), is_windows);
        match fs::create_dir_all(&beside).and_then(|()| check_dir_writable(&beside)) {
            Ok(()) => {
                if let Some(canon) = canonicalize_clean(&beside, is_windows) {
                    return Ok(canon);
                }
            }
            Err(err) if is_fallback_root_error(&err) => {}
            Err(_) => return Err("request_failed"),
        }
    }

    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .and_then(|v| v.into_string().ok())
        .ok_or("request_failed")?;
    let fallback = join_path(
        &join_path(&home, ".kettu", is_windows),
        "worktrees",
        is_windows,
    );
    fs::create_dir_all(&fallback).map_err(|_| "request_failed")?;
    canonicalize_clean(&fallback, is_windows).ok_or("request_failed")
}

/// Prepares `target_path` before `git worktree add` (unlinking symlinks, checking empty dir,
/// creating parent dirs, and reporting conflicts on non-empty dirs or regular files).
pub(super) fn prepare_add_target(
    target_path: &str,
    is_windows: bool,
) -> Result<PrepareTargetStatus, &'static str> {
    let target = Path::new(target_path);
    let status = match fs::symlink_metadata(target) {
        Ok(meta) => {
            if is_symlink_or_junction(target, &meta) {
                unlink_link_entry(target, &meta).map_err(|_| "request_failed")?;
                PrepareTargetStatus::UnlinkedSymlink
            } else if meta.is_dir() {
                let mut entries = fs::read_dir(target).map_err(|_| "request_failed")?;
                if entries.next().is_some() {
                    return Ok(PrepareTargetStatus::Conflict);
                }
                PrepareTargetStatus::EmptyDir
            } else {
                return Ok(PrepareTargetStatus::Conflict);
            }
        }
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            PrepareTargetStatus::Missing
        }
        Err(_) => return Err("request_failed"),
    };

    let parent = dirname_for_platform(target_path, is_windows);
    if !parent.is_empty() {
        fs::create_dir_all(&parent).map_err(|_| "request_failed")?;
    }
    Ok(status)
}

fn is_retryable_rm_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        ErrorKind::PermissionDenied | ErrorKind::DirectoryNotEmpty | ErrorKind::ResourceBusy
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(5 | 32 | 33 | 145 | 170)) {
        return true;
    }
    #[cfg(unix)]
    if matches!(
        err.raw_os_error(),
        Some(libc::EBUSY | libc::EPERM | libc::ENOTEMPTY | libc::EACCES)
    ) {
        return true;
    }
    false
}

/// Removes `target` safely without following symlinks or Windows directory junctions.
pub(super) fn remove_container_safely(container_root: &str) -> io::Result<()> {
    let target: PathBuf = Path::new(container_root).components().collect();
    if !target.is_absolute()
        || target.parent().is_none()
        || target
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(io::Error::from(ErrorKind::InvalidInput));
    }
    let meta = match fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if is_symlink_or_junction(&target, &meta) {
        unlink_link_entry(&target, &meta)
    } else if meta.is_dir() {
        fs::remove_dir_all(&target)
    } else {
        fs::remove_file(&target)
    }
}

/// Removes a worktree container safely with backoff retries for transient Windows handle locks.
pub(super) fn remove_container_safely_with_retry(
    container_root: &str,
    delays_ms: &[u64],
) -> Result<(), String> {
    for attempt in 0usize.. {
        match remove_container_safely(container_root) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                if !is_retryable_rm_error(&err) || attempt >= delays_ms.len() {
                    return Err(format!("Could not remove worktree container: {err}"));
                }
                if delays_ms[attempt] > 0 {
                    thread::sleep(Duration::from_millis(delays_ms[attempt]));
                }
            }
        }
    }
    unreachable!()
}

// ---------------------------------------------------------------------------
// Task-folder plain-entry sharing (lightweight agent config copies + non-repo files)
// ---------------------------------------------------------------------------

fn is_lightweight_agent_dir(name: &str, is_windows: bool) -> bool {
    if !is_windows {
        return name == ".agents";
    }
    LIGHTWEIGHT_AGENT_CONFIG_DIRS
        .iter()
        .any(|dir| name.eq_ignore_ascii_case(dir))
}

struct PlannedAgentFile {
    rel_parts: Vec<String>,
    source: PathBuf,
    size: u64,
}

fn plan_agent_dir_copy(
    source_root: &Path,
    source_canonical: &str,
    is_windows: bool,
) -> Option<Vec<PlannedAgentFile>> {
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    let mut stack: Vec<(PathBuf, Vec<String>)> = vec![(source_root.to_path_buf(), Vec::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let entries = fs::read_dir(&dir).ok()?;
        for entry in entries {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if name.eq_ignore_ascii_case(".git") {
                return None;
            }
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).ok()?;
            let mut rel = prefix.clone();
            rel.push(name);
            if is_symlink_or_reparse(&meta) {
                let canon = fs::canonicalize(&path).ok()?;
                let canon_str = canon.to_str()?;
                let clean = if is_windows {
                    super::paths::strip_windows_prefix(canon_str)
                } else {
                    canon_str
                };
                if !is_inside(clean, source_canonical, is_windows) {
                    return None;
                }
                let target_meta = fs::metadata(&canon).ok()?;
                if !target_meta.is_file() {
                    return None;
                }
                total_bytes = total_bytes.checked_add(target_meta.len())?;
                if total_bytes > DEFAULT_AGENT_DIR_MAX_BYTES
                    || files.len() >= DEFAULT_AGENT_DIR_MAX_FILES
                {
                    return None;
                }
                files.push(PlannedAgentFile {
                    rel_parts: rel,
                    source: canon,
                    size: target_meta.len(),
                });
            } else if meta.is_dir() {
                stack.push((path, rel));
            } else if meta.is_file() {
                total_bytes = total_bytes.checked_add(meta.len())?;
                if total_bytes > DEFAULT_AGENT_DIR_MAX_BYTES
                    || files.len() >= DEFAULT_AGENT_DIR_MAX_FILES
                {
                    return None;
                }
                files.push(PlannedAgentFile {
                    rel_parts: rel,
                    source: path,
                    size: meta.len(),
                });
            }
        }
    }
    Some(files)
}

fn copy_agent_dir_with_digest(
    source_path: &str,
    target_path: &str,
    is_windows: bool,
) -> Option<AgentDirCopy> {
    let source_canon = canonicalize_clean(source_path, is_windows)?;
    let planned = plan_agent_dir_copy(Path::new(&source_canon), &source_canon, is_windows)?;
    // Publish only complete copies. A failed read must never remove a
    // concurrently created directory in the worktree.
    let target = Path::new(target_path);
    let staging = tempfile::tempdir_in(target.parent()?).ok()?;
    let mut lines = Vec::with_capacity(planned.len());
    for file in planned {
        let mut dest = staging.path().to_path_buf();
        for part in &file.rel_parts {
            dest.push(part);
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).ok()?;
        }
        let mut src = File::open(&file.source).ok()?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .ok()?;
        let mut hash = Sha256::new();
        let mut buf = [0u8; 32 * 1024];
        let mut remaining = file.size;
        loop {
            let n = src.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            if n as u64 > remaining {
                return None;
            }
            remaining -= n as u64;
            hash.update(&buf[..n]);
            io::Write::write_all(&mut out, &buf[..n]).ok()?;
        }
        if remaining != 0 {
            return None;
        }
        let rel_name = file.rel_parts.join("/");
        lines.push(format!(
            "{:x} {}",
            hash.finalize(),
            serde_json::to_string(&rel_name).ok()?
        ));
    }
    lines.sort();
    let digest = format!("{:x}", Sha256::digest(lines.join("\n").as_bytes()));
    if fs::symlink_metadata(target).is_ok() {
        return None;
    }
    fs::rename(staging.path(), target).ok()?;
    let _published = staging.keep();
    let target_canon =
        canonicalize_clean(target_path, is_windows).unwrap_or_else(|| target_path.to_owned());
    Some(AgentDirCopy {
        path: target_canon,
        source: source_canon,
        digest,
    })
}

/// Shares plain non-repository entries from `source_dir` into `target_dir` for multi-repo
/// task folders. Copies lightweight agent config directories with SHA-256 `AgentDirCopy`
/// digests so extra-file counting recognizes unmodified copies.
pub(super) fn share_plain_entries(
    source_dir: &str,
    target_dir: &str,
    repository_roots: &[String],
    is_windows: bool,
) -> io::Result<Vec<AgentDirCopy>> {
    let source_canon = canonicalize_clean(source_dir, is_windows)
        .unwrap_or_else(|| resolve_path(source_dir, is_windows));
    let target_canon = canonicalize_clean(target_dir, is_windows)
        .unwrap_or_else(|| resolve_path(target_dir, is_windows));
    let repo_roots: Vec<String> = repository_roots
        .iter()
        .map(|r| canonicalize_clean(r, is_windows).unwrap_or_else(|| resolve_path(r, is_windows)))
        .collect();
    let mut copies = Vec::new();
    share_dir_level(
        &source_canon,
        &target_canon,
        &repo_roots,
        0,
        is_windows,
        &mut copies,
    )?;
    Ok(copies)
}

fn share_dir_level(
    source_dir: &str,
    target_dir: &str,
    repo_roots: &[String],
    depth: usize,
    is_windows: bool,
    copies: &mut Vec<AgentDirCopy>,
) -> io::Result<()> {
    let entries = fs::read_dir(source_dir)?;
    fs::create_dir_all(target_dir)?;
    let target_meta = fs::symlink_metadata(target_dir)?;
    if is_symlink_or_reparse(&target_meta) || !target_meta.is_dir() {
        return Err(io::Error::from(ErrorKind::PermissionDenied));
    }
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let src = join_path(source_dir, &name, is_windows);
        let dst = join_path(target_dir, &name, is_windows);
        if repo_roots
            .iter()
            .any(|repo| same_path(&src, repo, is_windows))
            || same_path(&src, target_dir, is_windows)
            || is_inside(target_dir, &src, is_windows)
        {
            continue;
        }
        let meta = fs::symlink_metadata(&src)?;
        if is_symlink_or_reparse(&meta) {
            continue;
        }
        if repo_roots
            .iter()
            .any(|repo| is_inside(repo, &src, is_windows))
        {
            if depth < MAX_SHARE_DEPTH {
                share_dir_level(&src, &dst, repo_roots, depth + 1, is_windows, copies)?;
            }
            continue;
        }
        match fs::symlink_metadata(&dst) {
            Ok(_) => continue,
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        if meta.is_dir()
            && is_lightweight_agent_dir(&name, is_windows)
            && let Some(copy) = copy_agent_dir_with_digest(&src, &dst, is_windows)
        {
            copies.push(copy);
            continue;
        }
        if meta.is_dir() {
            crate::worktree_fs::create_directory_junction(&src, &dst)?;
        } else if meta.is_file() {
            if is_windows {
                crate::worktree_fs::copy_file_excl(Path::new(&src), Path::new(&dst))?;
            } else {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&src, &dst)?;
            }
        }
    }
    Ok(())
}
