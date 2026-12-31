//! Native filesystem repository discovery (shallow and bounded deep BFS),
//! remembered repository validation, and light Git repository summaries.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::time::Instant;

use serde_json::Value;

use super::paths::{
    canonicalize_clean, cmp_utf16, dirname_for_platform, is_absolute_for_platform, is_existing_dir,
    is_inside, is_symlink_or_reparse, join_path, join_relative_segments, normalize_repository_path,
    path_key, read_bounded_git_file, relative_key, relative_path_between, resolve_git_path,
    resolve_path,
};
use super::state::MAX_REMEMBERED_REPOSITORIES;

const MAX_DISCOVERED_REPOSITORIES: usize = 64;
pub(super) const DEEP_DISCOVERY_MAX_DEPTH: usize = 6;
pub(super) const DEEP_DISCOVERY_MAX_DIRS: usize = 500;
const MAX_PROBED_FOLDERS: usize = 2_000;
const PROBE_BATCH_SIZE: usize = 8;
const IGNORE_BATCH: usize = 100;
const DEEP_PROGRESS_INTERVAL_MS: u64 = 60;
const DEEP_PROGRESS_DIR_STEP: usize = 16;
const LARGE_INDEX_BYTES: u64 = 10 * 1024 * 1024;
const MAX_GIT_POINTER_BYTES: usize = 4_096;
const MAX_ANCESTOR_STEPS: usize = 64;
const SKIPPED_SHALLOW_FOLDER: &str = "node_modules";

const DEEP_IGNORED_DIRS: &[&str] = &[
    "node_modules",
    "dist",
    "build",
    "out",
    "target",
    "vendor",
    "coverage",
    "__pycache__",
    "venv",
    "virtualenv",
    "pods",
    "deriveddata",
    "bower_components",
    "carthage",
    "obj",
    "storybook-static",
    "htmlcov",
    "pytest_cache",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GitEntryKind {
    Directory,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderKind {
    Repository,
    Skipped,
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RepoSource {
    Root,
    Discovered,
    Added,
}

impl RepoSource {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Discovered => "discovered",
            Self::Added => "added",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct RepoTarget {
    pub(super) root: String,
    pub(super) name: String,
    pub(super) source: RepoSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GitHubRepo {
    pub(super) owner: String,
    pub(super) repo: String,
}

#[derive(Debug, Clone)]
pub(super) struct RepoSummary {
    pub(super) root: String,
    pub(super) name: String,
    pub(super) source: RepoSource,
    pub(super) branch: Option<String>,
    pub(super) upstream: Option<String>,
    pub(super) ahead: u64,
    pub(super) behind: u64,
    pub(super) changed: u64,
    pub(super) unborn: bool,
    pub(super) failed: bool,
    pub(super) github: Option<GitHubRepo>,
}

impl RepoSummary {
    fn failed(target: &RepoTarget) -> Self {
        Self {
            root: target.root.clone(),
            name: target.name.clone(),
            source: target.source,
            branch: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            changed: 0,
            unborn: false,
            failed: true,
            github: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ShallowDiscovery {
    pub(super) in_repository: bool,
    pub(super) repositories: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DeepProgressSnapshot {
    pub(super) scanned_dirs: usize,
    pub(super) max_dirs: usize,
    pub(super) found_count: usize,
    pub(super) current_depth: usize,
    pub(super) max_depth: usize,
    pub(super) done: bool,
}

#[derive(Debug, Clone)]
pub(super) struct DeepDiscovery {
    pub(super) repositories: Vec<String>,
    pub(super) scanned_dirs: usize,
    pub(super) truncated: bool,
    pub(super) cancelled: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ResolvedRemembered {
    pub(super) in_project: Vec<String>,
    pub(super) in_folders: Vec<String>,
}

struct EnclosingRepository {
    in_repository: bool,
    module_roots: Vec<String>,
}

pub(super) fn git_entry(folder: &str, is_windows: bool) -> Option<GitEntryKind> {
    let dot_git = join_path(folder, ".git", is_windows);
    let meta = fs::symlink_metadata(&dot_git).ok()?;
    if is_symlink_or_reparse(&meta) {
        return None;
    }
    if meta.is_dir() {
        Some(GitEntryKind::Directory)
    } else if meta.is_file() {
        Some(GitEntryKind::File)
    } else {
        None
    }
}

pub(super) fn is_in_repository(folder: &str, is_windows: bool) -> bool {
    let mut current = folder.to_owned();
    for _ in 0..MAX_ANCESTOR_STEPS {
        if git_entry(&current, is_windows).is_some() {
            return true;
        }
        let parent = dirname_for_platform(&current, is_windows);
        if parent == current {
            return false;
        }
        current = parent;
    }
    false
}

fn read_first_line(path: &Path) -> Option<String> {
    let content = read_bounded_git_file(path, MAX_GIT_POINTER_BYTES)?;
    let line = content.split('\n').next().unwrap_or("").trim();
    (!line.is_empty()).then(|| line.to_owned())
}

fn read_dot_git_pointer(folder: &str, is_windows: bool) -> Option<String> {
    let dot_git = join_path(folder, ".git", is_windows);
    let content = read_bounded_git_file(Path::new(&dot_git), MAX_GIT_POINTER_BYTES)?;
    let line = content.split('\n').next().unwrap_or("").trim();
    let prefix = line.get(..7)?;
    if !prefix.eq_ignore_ascii_case("gitdir:") {
        return None;
    }
    let target = line[7..].trim();
    (!target.is_empty()).then(|| target.to_owned())
}

fn resolve_git_dir_for_folder(folder: &str, is_windows: bool) -> Option<String> {
    match git_entry(folder, is_windows)? {
        GitEntryKind::Directory => Some(join_path(folder, ".git", is_windows)),
        GitEntryKind::File => {
            let pointer = read_dot_git_pointer(folder, is_windows)?;
            Some(resolve_git_path(folder, &pointer, is_windows))
        }
    }
}

fn is_valid_git_dir_quick(folder: &str, is_windows: bool) -> bool {
    let mut current = folder.to_owned();
    for _ in 0..MAX_ANCESTOR_STEPS {
        if let Some(git_dir) = resolve_git_dir_for_folder(&current, is_windows) {
            let head = Path::new(&git_dir).join("HEAD");
            return fs::symlink_metadata(head)
                .is_ok_and(|m| !is_symlink_or_reparse(&m) && m.is_file());
        }
        let parent = dirname_for_platform(&current, is_windows);
        if parent == current {
            return false;
        }
        current = parent;
    }
    false
}

fn read_index_bytes(folder: &str, is_windows: bool) -> u64 {
    let Some(git_dir) = resolve_git_dir_for_folder(folder, is_windows) else {
        return 0;
    };
    let index_path = join_path(&git_dir, "index", is_windows);
    fs::metadata(index_path)
        .ok()
        .filter(|m| m.is_file())
        .map_or(0, |m| m.len())
}

fn is_linked_worktree_git_dir(git_dir: &str, is_windows: bool) -> bool {
    fs::metadata(join_path(git_dir, "commondir", is_windows)).is_ok()
        || fs::metadata(join_path(git_dir, "gitdir", is_windows)).is_ok()
}

fn resolve_enclosing_repository(folder: &str, is_windows: bool) -> EnclosingRepository {
    let mut current = folder.to_owned();
    let mut enclosing_git_dir = None;
    let mut in_repository = false;

    for _ in 0..MAX_ANCESTOR_STEPS {
        if let Some(kind) = git_entry(&current, is_windows) {
            in_repository = true;
            enclosing_git_dir = match kind {
                GitEntryKind::Directory => Some(join_path(&current, ".git", is_windows)),
                GitEntryKind::File => read_dot_git_pointer(&current, is_windows)
                    .map(|ptr| resolve_git_path(&current, &ptr, is_windows)),
            };
            break;
        }
        let parent = dirname_for_platform(&current, is_windows);
        if parent == current {
            break;
        }
        current = parent;
    }

    let Some(enclosing_git_dir) = enclosing_git_dir else {
        return EnclosingRepository {
            in_repository,
            module_roots: Vec::new(),
        };
    };

    let mut candidates = vec![join_path(&enclosing_git_dir, "modules", is_windows)];
    let commondir_path = join_path(&enclosing_git_dir, "commondir", is_windows);
    if let Some(common_raw) = read_first_line(Path::new(&commondir_path)) {
        let common_dir = resolve_git_path(&enclosing_git_dir, &common_raw, is_windows);
        candidates.push(join_path(&common_dir, "modules", is_windows));
    }

    let mut module_roots = Vec::new();
    let mut seen = HashSet::new();
    for candidate in candidates {
        if !is_existing_dir(&candidate) {
            continue;
        }
        let canonical = canonicalize_clean(&candidate, is_windows)
            .unwrap_or_else(|| resolve_path(&candidate, "", is_windows));
        let key = path_key(&canonical, is_windows);
        if seen.insert(key) {
            module_roots.push(canonical);
        }
    }

    EnclosingRepository {
        in_repository,
        module_roots,
    }
}

fn is_project_submodule(folder: &str, module_roots: &[String], is_windows: bool) -> bool {
    if module_roots.is_empty() {
        return false;
    }
    let Some(pointer) = read_dot_git_pointer(folder, is_windows) else {
        return false;
    };
    let target = resolve_git_path(folder, &pointer, is_windows);
    let Some(canonical_target) = canonicalize_clean(&target, is_windows) else {
        return false;
    };
    if !is_existing_dir(&canonical_target) {
        return false;
    }
    if !module_roots
        .iter()
        .any(|root| is_inside(&canonical_target, root, is_windows))
    {
        return false;
    }
    if fs::metadata(join_path(&canonical_target, "HEAD", is_windows)).is_err() {
        return false;
    }
    !is_linked_worktree_git_dir(&canonical_target, is_windows)
}

fn classify_folder(folder: &str, module_roots: &[String], is_windows: bool) -> FolderKind {
    match git_entry(folder, is_windows) {
        None => FolderKind::Plain,
        Some(GitEntryKind::Directory) => FolderKind::Repository,
        Some(GitEntryKind::File) => {
            if is_project_submodule(folder, module_roots, is_windows) {
                FolderKind::Repository
            } else {
                FolderKind::Skipped
            }
        }
    }
}

fn is_deep_ignored_dir(name: &str) -> bool {
    name.is_ascii()
        && DEEP_IGNORED_DIRS
            .iter()
            .any(|ignored| name.eq_ignore_ascii_case(ignored))
}

fn is_real_child_dir(entry: &fs::DirEntry) -> bool {
    let Ok(ft) = entry.file_type() else {
        return false;
    };
    if !ft.is_dir() || ft.is_symlink() {
        return false;
    }
    #[cfg(windows)]
    {
        if let Ok(meta) = fs::symlink_metadata(entry.path())
            && is_symlink_or_reparse(&meta)
        {
            return false;
        }
    }
    true
}

fn child_folders(folder: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        if !is_real_child_dir(&entry) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || name == SKIPPED_SHALLOW_FOLDER {
            continue;
        }
        names.push(name);
    }
    names.sort_by(|a, b| cmp_utf16(a, b));
    names
}

fn deep_child_folders(folder: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        if !is_real_child_dir(&entry) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || is_deep_ignored_dir(&name) {
            continue;
        }
        names.push(name);
    }
    names.sort_by(|a, b| cmp_utf16(a, b));
    names
}

fn has_any_deep_child_folder(folder: &str) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    for entry in entries.flatten() {
        if !is_real_child_dir(&entry) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.starts_with('.') && !is_deep_ignored_dir(&name) {
            return true;
        }
    }
    false
}

fn ignored_by_git<R>(
    run_git: &R,
    project_path: &str,
    candidates: &[String],
    is_windows: bool,
) -> HashSet<String>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let mut ignored = HashSet::new();
    if candidates.is_empty() {
        return ignored;
    }
    let root = Path::new(project_path);
    for chunk in candidates.chunks(IGNORE_BATCH) {
        let mut args = Vec::with_capacity(4 + chunk.len());
        args.extend(["check-ignore", "--"]);
        args.extend(chunk.iter().map(String::as_str));
        // Exit code 1 (none ignored) or command error leaves the batch included.
        let Ok(stdout) = run_git(root, &args) else {
            continue;
        };
        for raw in stdout.split('\0') {
            let cleaned = raw.trim_end_matches('/');
            if !cleaned.is_empty() {
                ignored.insert(relative_key(cleaned, is_windows));
            }
        }
    }
    ignored
}

pub(super) fn discover_shallow<R>(
    project_path: &str,
    ignore: &[String],
    is_windows: bool,
    run_git: &R,
) -> ShallowDiscovery
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let enclosing = resolve_enclosing_repository(project_path, is_windows);
    let top = child_folders(project_path);

    let mut budget = MAX_PROBED_FOLDERS;
    let first_len = top.len().min(budget);
    budget -= first_len;

    let mut found = Vec::new();
    let mut plain = Vec::new();
    for name in &top[..first_len] {
        let folder = join_path(project_path, name, is_windows);
        match classify_folder(&folder, &enclosing.module_roots, is_windows) {
            FolderKind::Repository => found.push(name.clone()),
            FolderKind::Plain => plain.push(name.clone()),
            FolderKind::Skipped => {}
        }
    }

    if budget > 0 {
        for name in &plain {
            if budget == 0 {
                break;
            }
            let parent_dir = join_path(project_path, name, is_windows);
            for child in child_folders(&parent_dir) {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                let child_dir = join_path(&parent_dir, &child, is_windows);
                if classify_folder(&child_dir, &enclosing.module_roots, is_windows)
                    == FolderKind::Repository
                {
                    found.push(format!("{name}/{child}"));
                }
            }
        }
    }

    let ignored_set: HashSet<String> = ignore
        .iter()
        .filter_map(|v| normalize_repository_path(v))
        .map(|v| relative_key(&v, is_windows))
        .collect();
    let mut kept: Vec<String> = found
        .into_iter()
        .filter(|rel| !ignored_set.contains(&relative_key(rel, is_windows)))
        .collect();

    if enclosing.in_repository && !kept.is_empty() {
        let by_git = ignored_by_git(run_git, project_path, &kept, is_windows);
        if !by_git.is_empty() {
            kept.retain(|rel| !by_git.contains(&relative_key(rel, is_windows)));
        }
    }
    kept.sort_by(|a, b| cmp_utf16(a, b));
    kept.truncate(MAX_DISCOVERED_REPOSITORIES);

    ShallowDiscovery {
        in_repository: enclosing.in_repository,
        repositories: kept,
    }
}

struct ProgressEmitter<'a, P> {
    max_dirs: usize,
    max_depth: usize,
    last_reported_at: Instant,
    last_reported_dirs: isize,
    last_reported_found: isize,
    last_snapshot: DeepProgressSnapshot,
    on_progress: &'a mut P,
}

impl<'a, P: FnMut(DeepProgressSnapshot)> ProgressEmitter<'a, P> {
    fn new(max_dirs: usize, max_depth: usize, on_progress: &'a mut P) -> Self {
        Self {
            max_dirs,
            max_depth,
            last_reported_at: Instant::now(),
            last_reported_dirs: -1,
            last_reported_found: -1,
            last_snapshot: DeepProgressSnapshot {
                scanned_dirs: 0,
                max_dirs,
                found_count: 0,
                current_depth: 0,
                max_depth,
                done: false,
            },
            on_progress,
        }
    }

    fn emit(&mut self, found_count: usize, scanned: usize, depth: usize, force: bool, done: bool) {
        if !done && !force {
            let elapsed_ms = self.last_reported_at.elapsed().as_millis() as u64;
            let dirs_delta = (scanned as isize) - self.last_reported_dirs;
            if found_count as isize == self.last_reported_found
                && dirs_delta < DEEP_PROGRESS_DIR_STEP as isize
                && elapsed_ms < DEEP_PROGRESS_INTERVAL_MS
            {
                return;
            }
        }
        self.last_reported_at = Instant::now();
        self.last_reported_dirs = scanned as isize;
        self.last_reported_found = found_count as isize;
        let snap = DeepProgressSnapshot {
            scanned_dirs: scanned,
            max_dirs: self.max_dirs,
            found_count,
            current_depth: depth,
            max_depth: self.max_depth,
            done,
        };
        self.last_snapshot = snap;
        (self.on_progress)(snap);
    }

    fn finish_cancelled(&mut self, scanned: usize) -> DeepDiscovery {
        (self.on_progress)(DeepProgressSnapshot {
            done: true,
            ..self.last_snapshot
        });
        DeepDiscovery {
            repositories: Vec::new(),
            scanned_dirs: scanned,
            truncated: false,
            cancelled: true,
        }
    }
}

pub(super) fn deep_discover<R, C, P>(
    project_path: &str,
    ignore: &[String],
    is_windows: bool,
    run_git: &R,
    cancelled: &C,
    on_progress: &mut P,
) -> DeepDiscovery
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    C: Fn() -> bool,
    P: FnMut(DeepProgressSnapshot),
{
    let max_depth = DEEP_DISCOVERY_MAX_DEPTH;
    let max_dirs = DEEP_DISCOVERY_MAX_DIRS;
    let limit = MAX_REMEMBERED_REPOSITORIES;

    let mut scanned_dirs = 0usize;
    let mut current_depth = 0usize;
    let mut emitter = ProgressEmitter::new(max_dirs, max_depth, on_progress);

    if cancelled() {
        return emitter.finish_cancelled(0);
    }

    let ignored_set: HashSet<String> = ignore
        .iter()
        .filter_map(|v| normalize_repository_path(v))
        .map(|v| relative_key(&v, is_windows))
        .collect();

    let enclosing = resolve_enclosing_repository(project_path, is_windows);
    let top = deep_child_folders(project_path);
    if cancelled() {
        return emitter.finish_cancelled(0);
    }

    let mut queue: VecDeque<(String, usize)> = top.into_iter().map(|name| (name, 1usize)).collect();
    let mut truncated = false;
    let mut found = Vec::new();

    emitter.emit(0, 0, 0, true, false);

    while !queue.is_empty() {
        if cancelled() {
            return emitter.finish_cancelled(scanned_dirs);
        }
        let remaining = max_dirs.saturating_sub(scanned_dirs);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let take = PROBE_BATCH_SIZE.min(remaining).min(queue.len());
        let mut batch = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(node) = queue.pop_front() {
                batch.push(node);
            }
        }

        let will_reach_limit = scanned_dirs + batch.len() >= max_dirs;
        let check_has_children = will_reach_limit && queue.is_empty();
        let mut to_expand: Vec<(String, usize, Vec<String>)> = Vec::new();
        let mut expanded_any = false;
        let mut has_more_children = false;

        for (relative, depth) in batch {
            if cancelled() {
                return emitter.finish_cancelled(scanned_dirs);
            }
            scanned_dirs += 1;
            if depth > current_depth {
                current_depth = depth;
            }
            let Some(abs) = join_relative_segments(project_path, &relative, is_windows) else {
                continue;
            };
            let kind = classify_folder(&abs, &enclosing.module_roots, is_windows);
            match kind {
                FolderKind::Repository => {
                    if !ignored_set.contains(&relative_key(&relative, is_windows)) {
                        found.push(relative);
                    }
                }
                FolderKind::Plain if depth < max_depth => {
                    expanded_any = true;
                    if !will_reach_limit {
                        let children = deep_child_folders(&abs);
                        if !children.is_empty() {
                            to_expand.push((relative, depth, children));
                        }
                    } else if check_has_children
                        && !has_more_children
                        && has_any_deep_child_folder(&abs)
                    {
                        has_more_children = true;
                    }
                }
                FolderKind::Plain | FolderKind::Skipped => {}
            }
        }

        emitter.emit(found.len(), scanned_dirs, current_depth, false, false);
        if cancelled() {
            return emitter.finish_cancelled(scanned_dirs);
        }

        if !to_expand.is_empty() {
            for (parent_rel, depth, children) in to_expand {
                for child in children {
                    queue.push_back((format!("{parent_rel}/{child}"), depth + 1));
                }
            }
        } else if expanded_any
            && scanned_dirs >= max_dirs
            && (!queue.is_empty() || has_more_children)
        {
            truncated = true;
        }
    }

    if cancelled() {
        return emitter.finish_cancelled(scanned_dirs);
    }

    let mut kept = found;
    if enclosing.in_repository && !kept.is_empty() {
        let mut by_git = HashSet::new();
        for chunk in kept.chunks(IGNORE_BATCH) {
            if cancelled() {
                return emitter.finish_cancelled(scanned_dirs);
            }
            let partial = ignored_by_git(run_git, project_path, chunk, is_windows);
            by_git.extend(partial);
        }
        if !by_git.is_empty() {
            kept.retain(|rel| !by_git.contains(&relative_key(rel, is_windows)));
        }
    }

    if cancelled() {
        return emitter.finish_cancelled(scanned_dirs);
    }

    kept.sort_by(|a, b| cmp_utf16(a, b));
    if kept.len() > limit {
        truncated = true;
        kept.truncate(limit);
    }

    emitter.emit(kept.len(), scanned_dirs, current_depth, true, false);
    emitter.emit(kept.len(), scanned_dirs, current_depth, true, true);

    DeepDiscovery {
        repositories: kept,
        scanned_dirs,
        truncated,
        cancelled: false,
    }
}

pub(super) fn resolve_remembered(
    project_path: &str,
    remembered: &[String],
    ignore: &[String],
    folders: &[String],
    is_windows: bool,
) -> ResolvedRemembered {
    if remembered.is_empty() {
        return ResolvedRemembered::default();
    }
    let ignored_set: HashSet<String> = ignore
        .iter()
        .filter_map(|v| normalize_repository_path(v))
        .map(|v| relative_key(&v, is_windows))
        .collect();

    let canonical_project = canonicalize_clean(project_path, is_windows)
        .unwrap_or_else(|| resolve_path(project_path, "", is_windows));
    let canonical_folders: Vec<(&str, String)> = folders
        .iter()
        .filter(|folder| is_existing_dir(folder))
        .map(|folder| {
            let canon = canonicalize_clean(folder, is_windows)
                .unwrap_or_else(|| resolve_path(folder, "", is_windows));
            (folder.as_str(), canon)
        })
        .collect();

    let mut in_project = Vec::new();
    let mut in_folders = Vec::new();
    let mut seen_project = HashSet::new();
    let mut seen_folders = HashSet::new();

    for raw in remembered.iter().take(MAX_REMEMBERED_REPOSITORIES) {
        if let Some(normalized_rel) = normalize_repository_path(raw) {
            let rkey = relative_key(&normalized_rel, is_windows);
            if ignored_set.contains(&rkey) || seen_project.contains(&rkey) {
                continue;
            }
            let Some(candidate) = join_relative_segments(project_path, &normalized_rel, is_windows)
            else {
                continue;
            };
            let Some(canonical) = canonicalize_clean(&candidate, is_windows) else {
                continue;
            };
            if !is_existing_dir(&canonical)
                || !is_inside(&canonical, &canonical_project, is_windows)
                || git_entry(&canonical, is_windows).is_none()
            {
                continue;
            }
            if seen_project.insert(rkey) {
                in_project.push(normalized_rel);
            }
            continue;
        }

        if !is_absolute_for_platform(raw, is_windows) || canonical_folders.is_empty() {
            continue;
        }
        let Some(canonical) = canonicalize_clean(raw, is_windows) else {
            continue;
        };
        if !is_existing_dir(&canonical) {
            continue;
        }
        let Some((owner_raw, owner_canon)) = canonical_folders
            .iter()
            .find(|(_, fcanon)| is_inside(&canonical, fcanon, is_windows))
        else {
            continue;
        };
        let Some(rel_in_owner) = relative_path_between(owner_canon, &canonical, is_windows) else {
            continue;
        };
        let Some(resolved_path) = join_relative_segments(owner_raw, &rel_in_owner, is_windows)
        else {
            continue;
        };
        if git_entry(&canonical, is_windows).is_none() {
            continue;
        }
        let key = path_key(&resolved_path, is_windows);
        if seen_folders.insert(key) {
            in_folders.push(resolved_path);
        }
    }

    in_project.sort_by(|a, b| cmp_utf16(a, b));
    in_folders.sort_by(|a, b| cmp_utf16(a, b));
    ResolvedRemembered {
        in_project,
        in_folders,
    }
}

pub(super) fn read_summary<R, I, S>(
    target: &RepoTarget,
    is_windows: bool,
    allow_host_fallback: bool,
    run_git: &R,
    is_oid: &I,
    safe_text: &S,
) -> Result<RepoSummary, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    I: Fn(&str) -> bool,
    S: Fn(&str) -> bool,
{
    let root_path = Path::new(&target.root);
    let skip_untracked = read_index_bytes(&target.root, is_windows) >= LARGE_INDEX_BYTES;
    let untracked_arg = if skip_untracked {
        "--untracked-files=no"
    } else {
        "--untracked-files=normal"
    };

    let porcelain = match run_git(
        root_path,
        &["status", "--porcelain=v2", "--branch", "-z", untracked_arg],
    ) {
        Ok(out) => out,
        Err(_) => {
            if !allow_host_fallback || !is_valid_git_dir_quick(&target.root, is_windows) {
                return Ok(RepoSummary::failed(target));
            }
            return Err(super::super::HOST);
        }
    };

    let snap = crate::git::parse_status_snapshot(&porcelain, None);
    let unborn = snap.status.oid.is_none();
    let branch = snap.status.branch;
    let changed = u64::from(snap.changed_count);

    let config_raw = match run_git(root_path, &["config", "-z", "--list"]) {
        Ok(out) => Some(out),
        Err(_) => {
            if allow_host_fallback {
                return Err(super::super::HOST);
            }
            None
        }
    };
    let config = config_raw
        .as_deref()
        .map(parse_filtered_config)
        .unwrap_or_default();

    let remote = pick_remote(&config, branch.as_deref());
    let github = remote
        .and_then(|(_, url)| parse_github_remote(url))
        .and_then(|gh| sanitize_github_repo(&gh.owner, &gh.repo, safe_text));

    let mut upstream = match (snap.status.upstream, snap.status.ahead) {
        (Some(name), Some(ahead)) if ahead >= 0 && snap.status.behind >= 0 => {
            Some((name, ahead as u64, snap.status.behind as u64))
        }
        _ => None,
    };

    if upstream.is_none()
        && let Some(head_oid) = snap.status.oid.as_deref()
        && let Some(br) = branch.as_deref()
        && is_oid(head_oid)
        && let Some((push_remote, push_branch)) = resolve_push_remote_for_infer(&config, br)
        && let Some(inferred) = read_remote_branch_upstream(
            root_path,
            run_git,
            is_oid,
            &push_remote,
            &push_branch,
            head_oid,
        )
    {
        upstream = Some(inferred);
    }

    let (upstream_name, ahead, behind) = match upstream {
        Some((name, a, b)) => (Some(name), a, b),
        None => (None, 0, 0),
    };

    Ok(RepoSummary {
        root: target.root.clone(),
        name: target.name.clone(),
        source: target.source,
        branch,
        upstream: upstream_name,
        ahead,
        behind,
        changed,
        unborn,
        failed: false,
        github,
    })
}

pub(super) fn summary_from_root_status(
    target: &RepoTarget,
    status: &Value,
    safe_text: &dyn Fn(&str) -> bool,
) -> Option<RepoSummary> {
    if status.get("kind").and_then(Value::as_str) != Some("repo") {
        return None;
    }
    let files_len = status.get("files").and_then(Value::as_array)?.len() as u64;
    let omitted = status.get("omitted").and_then(Value::as_u64).unwrap_or(0);
    let branch = status
        .get("branch")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let upstream_obj = status.get("upstream").and_then(Value::as_object);
    let upstream = upstream_obj
        .and_then(|u| u.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let ahead = upstream_obj
        .and_then(|u| u.get("ahead"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let behind = upstream_obj
        .and_then(|u| u.get("behind"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let unborn = status.get("oid").is_none_or(Value::is_null);
    let github = status
        .get("remote")
        .and_then(|r| r.get("github"))
        .and_then(Value::as_object)
        .and_then(|gh| {
            let owner = gh.get("owner")?.as_str()?;
            let repo = gh.get("repo")?.as_str()?;
            sanitize_github_repo(owner, repo, safe_text)
        });

    Some(RepoSummary {
        root: target.root.clone(),
        name: target.name.clone(),
        source: target.source,
        branch,
        upstream,
        ahead,
        behind,
        changed: files_len.saturating_add(omitted),
        unborn,
        failed: false,
        github,
    })
}

pub(super) fn sanitize_github_repo(
    owner: &str,
    repo: &str,
    safe_text: &dyn Fn(&str) -> bool,
) -> Option<GitHubRepo> {
    if !is_github_login(owner) || !is_repository_name(repo) {
        return None;
    }
    if !safe_text(owner) || !safe_text(repo) {
        return None;
    }
    Some(GitHubRepo {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}

fn parse_filtered_config(output: &str) -> Vec<(&str, &str)> {
    let has_shape = |key: &str, prefix: &str, suffixes: &[&str]| {
        key.strip_prefix(prefix).is_some_and(|r| {
            suffixes
                .iter()
                .any(|s| r.strip_suffix(s).is_some_and(|m| !m.is_empty()))
        })
    };
    output
        .split('\0')
        .filter(|r| !r.is_empty())
        .map(|r| r.split_once('\n').unwrap_or((r, "")))
        .filter(|&(k, _)| {
            k == "remote.pushdefault"
                || k == "push.default"
                || has_shape(k, "remote.", &[".url", ".pushurl"])
                || has_shape(k, "branch.", &[".remote", ".merge", ".pushremote"])
        })
        .collect()
}

fn last_value<'a>(entries: &[(&'a str, &'a str)], target: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find_map(|&(k, v)| (k == target).then_some(v))
}

fn pick_remote<'a>(
    entries: &[(&'a str, &'a str)],
    branch: Option<&str>,
) -> Option<(&'a str, &'a str)> {
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for &(key, value) in entries {
        if let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|s| s.strip_suffix(".url"))
            && !name.is_empty()
            && seen.insert(name)
        {
            urls.push((name, value));
        }
    }
    let branch_remote = branch.and_then(|b| last_value(entries, &format!("branch.{b}.remote")));
    let only = (urls.len() == 1).then(|| urls[0].0);
    [branch_remote, Some("origin"), only]
        .into_iter()
        .flatten()
        .find_map(|cand| urls.iter().copied().find(|&(n, _)| n == cand))
}

fn resolve_push_remote_for_infer(
    entries: &[(&str, &str)],
    branch: &str,
) -> Option<(String, String)> {
    let mut names = HashSet::new();
    let mut first_name = None;
    for &(key, _) in entries {
        if let Some(name) = key.strip_prefix("remote.").and_then(|r| {
            r.strip_suffix(".url")
                .or_else(|| r.strip_suffix(".pushurl"))
        }) && !name.is_empty()
            && names.insert(name)
            && first_name.is_none()
        {
            first_name = Some(name);
        }
    }
    let upstream_remote = last_value(entries, &format!("branch.{branch}.remote"));
    let merge = last_value(entries, &format!("branch.{branch}.merge"));
    let remote = last_value(entries, &format!("branch.{branch}.pushremote"))
        .or_else(|| last_value(entries, "remote.pushdefault"))
        .or(upstream_remote)
        .or_else(|| {
            if names.contains("origin") {
                Some("origin")
            } else if names.len() == 1 {
                first_name
            } else {
                None
            }
        })?;
    if remote == "." || !names.contains(remote) {
        return None;
    }
    let upstream_branch = merge.and_then(|m| m.strip_prefix("refs/heads/"));
    if (upstream_remote != Some(remote) || upstream_branch.is_none()) && upstream_remote.is_none() {
        Some((remote.to_owned(), branch.to_owned()))
    } else {
        None
    }
}

fn read_remote_branch_upstream<R, I>(
    root: &Path,
    run_git: &R,
    is_oid: &I,
    remote: &str,
    branch: &str,
    head_oid: &str,
) -> Option<(String, u64, u64)>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    I: Fn(&str) -> bool,
{
    if remote.is_empty()
        || remote.starts_with('-')
        || branch.is_empty()
        || branch == "HEAD"
        || branch.starts_with('-')
    {
        return None;
    }
    let target_ref = format!("refs/remotes/{remote}/{branch}");
    let out = run_git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(symref)",
            &target_ref,
        ],
    )
    .ok()?;
    let oid = out.split('\n').find_map(|raw| {
        let mut p = raw.strip_suffix('\r').unwrap_or(raw).split('\0');
        let (r, ty, oid, sym) = (
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
        );
        (r == target_ref && ty == "commit" && sym.is_empty() && is_oid(oid)).then(|| oid.to_owned())
    })?;
    let name = format!("{remote}/{branch}");
    if oid == head_oid {
        return Some((name, 0, 0));
    }
    let range = format!("{oid}...HEAD");
    let count_out = run_git(root, &["rev-list", "--left-right", "--count", &range, "--"]).ok()?;
    let (behind, ahead) = parse_left_right_count(&count_out)?;
    Some((name, ahead, behind))
}

fn parse_left_right_count(output: &str) -> Option<(u64, u64)> {
    if output.starts_with(char::is_whitespace) {
        return None;
    }
    let mut parts = output.split_ascii_whitespace();
    let (Some(left), Some(right), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    if !left.bytes().all(|b| b.is_ascii_digit()) || !right.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((left.parse::<u64>().ok()?, right.parse::<u64>().ok()?))
}

fn parse_github_remote(url: &str) -> Option<GitHubRepo> {
    let (host, path) = split_remote_host_path(url)?;
    let lower = host.to_ascii_lowercase();
    if !matches!(
        lower.as_str(),
        "github.com" | "www.github.com" | "ssh.github.com"
    ) {
        return None;
    }
    let s = path.strip_prefix('/').unwrap_or(path);
    let s = s.strip_suffix('/').unwrap_or(s);
    let (owner, raw_repo) = s.split_once('/')?;
    if raw_repo.contains('/') {
        return None;
    }
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
    Some(GitHubRepo {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}

fn split_remote_host_path(url: &str) -> Option<(&str, &str)> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let first = scheme.as_bytes().first()?;
        if !first.is_ascii_alphabetic()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        {
            return None;
        }
        let (authority, path) = rest
            .find('/')
            .map_or((rest, ""), |i| (&rest[..i], &rest[i..]));
        let without_user = authority.split_once('@').map_or(authority, |(_, h)| h);
        let host = match without_user.rfind(':') {
            Some(i) if without_user[i + 1..].bytes().all(|b| b.is_ascii_digit()) => {
                &without_user[..i]
            }
            _ => without_user,
        };
        return (!host.is_empty()).then_some((host, path));
    }
    let b = trimmed.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\') {
        return None;
    }
    let (before, after) = trimmed.split_once(':')?;
    if after.is_empty() || after.starts_with("//") || before.contains('/') || before.contains('\\')
    {
        return None;
    }
    let host = match before.split_once('@') {
        Some((user, h)) if !user.is_empty() && !h.is_empty() && !h.contains('@') => h,
        None if !before.is_empty() => before,
        _ => return None,
    };
    Some((host, after))
}

fn is_github_login(s: &str) -> bool {
    let b = s.strip_suffix("[bot]").unwrap_or(s).as_bytes();
    (1..=100).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn is_repository_name(name: &str) -> bool {
    let b = name.as_bytes();
    name != "."
        && name != ".."
        && (1..=100).contains(&b.len())
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_' || b[0] == b'.')
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}
