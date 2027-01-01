//! Read-only native desktop metadata loader for local terminal `list`,
//! multi-root / multi-repository `folderKey` resolution, and persisted project
//! script lookup.
//!
//! Mirrors `TerminalService.listProjectMetadata` in
//! `native/desktop/preview/live-terminal.ts` and `resolveTerminalFolders` in
//! `native/desktop/preview/live-terminal-folders.ts` synchronously on a
//! dedicated non-UI host thread.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::files::redact_log_text;

const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";
const HOST_IS_WINDOWS: bool = cfg!(windows);

const PROJECTS_VERSION: u64 = 1;
const MAX_SAFE_INT: u64 = 9_007_199_254_740_991; // 2^53 - 1
const MAX_PROJECTS: usize = 4_096;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_PATH_UTF16: usize = 32_768;

const MAX_PROJECT_SCRIPTS: usize = 32;
const PROJECT_SCRIPT_ID_MAX: usize = 64;
const PROJECT_SCRIPT_NAME_MAX: usize = 80;
const PROJECT_SCRIPT_COMMAND_MAX: usize = 4_096;
const WIRE_SCRIPT_COMMAND_MAX: usize = 240;

const MAX_LIST_FOLDERS: usize = 24;
const MAX_WORKSPACE_ENTRIES: usize = 8_192;
const MAX_SHALLOW_PROBE_DIRS: usize = 2_000;
const MAX_DISCOVERED_REPOSITORIES: usize = 64;
const MAX_LABEL_CHARS: usize = 128;
const MAX_GIT_POINTER_BYTES: usize = 4_096;
const MAX_ANCESTOR_STEPS: usize = 64;

const HOME_SIGN_IN_WORKSPACE: &str = "__kettu_home_sign_in__";
const REMOTE_HOST_PREFIX: &str = "kettu-host:";

const IGNORED_SUBFOLDERS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "out",
    ".next",
    ".nuxt",
    "__pycache__",
];

const PROJECT_SCRIPT_ICONS: &[&str] = &[
    "play", "terminal", "hammer", "test", "rocket", "wrench", "bug", "spark",
];

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedScript {
    id: String,
    name: String,
    command: String,
    icon: Option<String>,
}

#[derive(Serialize)]
struct WireProjectScript {
    id: String,
    name: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireTerminalFolderOption {
    key: String,
    name: String,
    hint: String,
    source: &'static str,
    is_current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FolderCandidate {
    key: String,
    name: String,
    hint: String,
    source: &'static str,
    is_current: bool,
    target_project_path: String,
    relative_folder: Option<String>,
}

struct DiscoveredRepo {
    path: String,
    name: String,
}

struct ProjectEntry {
    path: String,
    drive_path: Option<String>,
    extra_folders: Vec<String>,
    ignore_repositories: Vec<String>,
    remembered_repositories: Vec<String>,
    scripts: Vec<ParsedScript>,
    archived: bool,
}

/// Loads `{"scripts":[...],"folders":[...],"folderOptions":[...]}` for a local
/// terminal `list` request.
pub(super) fn metadata(
    profile: &Path,
    base: &Path,
    workspace: &Path,
) -> Result<Value, &'static str> {
    metadata_for_platform(profile, base, workspace, HOST_IS_WINDOWS)
}

/// Resolves an opaque 16-hex `folderKey` to `(target_project_path, relative_folder)`
/// for a local terminal `create` request.
pub(super) fn resolve_folder_key(
    profile: &Path,
    base: &Path,
    workspace: &Path,
    folder_key: &str,
) -> Result<Option<(String, Option<String>)>, &'static str> {
    resolve_folder_key_for_platform(profile, base, workspace, folder_key, HOST_IS_WINDOWS)
}

/// Looks up a validated persisted project script by `script_id` on `base`,
/// returning `(name, command)`.
pub(super) fn find_project_script(
    profile: &Path,
    base: &Path,
    script_id: &str,
) -> Result<Option<(String, String)>, &'static str> {
    find_project_script_for_platform(profile, base, script_id, HOST_IS_WINDOWS)
}

fn metadata_for_platform(
    profile: &Path,
    base: &Path,
    workspace: &Path,
    is_windows: bool,
) -> Result<Value, &'static str> {
    let base_str = validate_trusted_local_path(base, is_windows)?;
    let workspace_str = validate_trusted_local_path(workspace, is_windows)?;

    let projects = load_projects(profile, is_windows)?;
    let base_project = find_project_for_scripts(&projects, base, base_str, is_windows);
    let matched_project = find_matching_project(
        &projects,
        base,
        base_str,
        workspace,
        workspace_str,
        is_windows,
    );

    let folder_options: Vec<WireTerminalFolderOption> = match matched_project {
        Some(project) => resolve_terminal_folders(project, workspace_str, is_windows)
            .into_iter()
            .map(|c| WireTerminalFolderOption {
                key: c.key,
                name: c.name,
                hint: c.hint,
                source: c.source,
                is_current: c.is_current,
            })
            .collect(),
        None => Vec::new(),
    };

    let scripts = match base_project {
        Some(project) => build_wire_scripts(&project.scripts),
        None => Vec::new(),
    };
    let folders = list_visible_subfolders(workspace);

    Ok(json!({
        "scripts": scripts,
        "folders": folders,
        "folderOptions": folder_options,
    }))
}

fn resolve_folder_key_for_platform(
    profile: &Path,
    base: &Path,
    workspace: &Path,
    folder_key: &str,
    is_windows: bool,
) -> Result<Option<(String, Option<String>)>, &'static str> {
    let base_str = validate_trusted_local_path(base, is_windows)?;
    let workspace_str = validate_trusted_local_path(workspace, is_windows)?;

    let projects = load_projects(profile, is_windows)?;
    let Some(project) = find_matching_project(
        &projects,
        base,
        base_str,
        workspace,
        workspace_str,
        is_windows,
    ) else {
        return Ok(None);
    };

    let candidates = resolve_terminal_folders(project, workspace_str, is_windows);
    Ok(candidates
        .into_iter()
        .find(|c| c.key == folder_key)
        .map(|c| (c.target_project_path, c.relative_folder)))
}

fn find_project_script_for_platform(
    profile: &Path,
    base: &Path,
    script_id: &str,
    is_windows: bool,
) -> Result<Option<(String, String)>, &'static str> {
    let base_str = validate_trusted_local_path(base, is_windows)?;
    let projects = load_projects(profile, is_windows)?;
    let Some(project) = find_project_for_scripts(&projects, base, base_str, is_windows) else {
        return Ok(None);
    };
    Ok(project
        .scripts
        .iter()
        .find(|s| s.id == script_id)
        .map(|s| (s.name.clone(), s.command.clone())))
}

// -----------------------------------------------------------------------------
// Project matching and multi-folder / multi-repository resolution
// -----------------------------------------------------------------------------

fn project_matches_exact(project: &ProjectEntry, target: &str, is_windows: bool) -> bool {
    same_folder_path(&project.path, target, is_windows)
        || project
            .drive_path
            .as_deref()
            .is_some_and(|d| same_folder_path(d, target, is_windows))
}

fn find_project_for_scripts<'a>(
    projects: &'a [ProjectEntry],
    base: &Path,
    base_str: &str,
    is_windows: bool,
) -> Option<&'a ProjectEntry> {
    if let Some(found) = projects
        .iter()
        .find(|p| !p.archived && project_matches_exact(p, base_str, is_windows))
    {
        return Some(found);
    }
    let canon = canonicalize_clean(base, is_windows)?;
    projects.iter().find(|p| {
        !p.archived
            && (same_folder_path(&p.path, &canon, is_windows)
                || p.drive_path
                    .as_deref()
                    .is_some_and(|d| same_folder_path(d, &canon, is_windows))
                || canonicalize_clean(Path::new(&p.path), is_windows)
                    .is_some_and(|pc| same_folder_path(&pc, &canon, is_windows)))
    })
}

fn find_matching_project<'a>(
    projects: &'a [ProjectEntry],
    base: &Path,
    base_str: &str,
    workspace: &Path,
    workspace_str: &str,
    is_windows: bool,
) -> Option<&'a ProjectEntry> {
    // 1. Exact project root match on workspace, then base.
    for target in [workspace_str, base_str] {
        if let Some(found) = projects
            .iter()
            .find(|p| !p.archived && project_matches_exact(p, target, is_windows))
        {
            return Some(found);
        }
    }

    // 2. Associated extra folder or remembered repository match on workspace, then base.
    for target in [workspace_str, base_str] {
        if let Some(found) = projects.iter().find(|p| {
            !p.archived
                && (p
                    .extra_folders
                    .iter()
                    .any(|f| same_folder_path(f, target, is_windows))
                    || p.remembered_repositories.iter().any(|r| {
                        let abs = resolve_remembered_path(&p.path, r, is_windows);
                        same_folder_path(&abs, target, is_windows)
                    }))
        }) {
            return Some(found);
        }
    }

    // 3. Canonical symlink alias match on workspace, then base.
    for path in [workspace, base] {
        if let Some(canon) = canonicalize_clean(path, is_windows)
            && let Some(found) = projects.iter().find(|p| {
                !p.archived
                    && (project_matches_exact(p, &canon, is_windows)
                        || p.extra_folders
                            .iter()
                            .any(|f| same_folder_path(f, &canon, is_windows))
                        || canonicalize_clean(Path::new(&p.path), is_windows)
                            .is_some_and(|pc| same_folder_path(&pc, &canon, is_windows)))
            })
        {
            return Some(found);
        }
    }

    // 4. Deepest containing root across primary root, drive alias, and extra folders.
    let mut best: Option<(&'a ProjectEntry, usize)> = None;
    for project in projects {
        if project.archived {
            continue;
        }
        let mut roots: Vec<&str> = Vec::with_capacity(2 + project.extra_folders.len());
        roots.push(&project.path);
        if let Some(drive) = project.drive_path.as_deref() {
            roots.push(drive);
        }
        for folder in &project.extra_folders {
            roots.push(folder);
        }
        for root in roots {
            if is_folder_within(workspace_str, root, is_windows) {
                let len = normalize_folder_path_key(root, is_windows).len();
                if best.is_none_or(|(_, best_len)| len > best_len) {
                    best = Some((project, len));
                }
            }
        }
    }
    best.map(|(p, _)| p)
}

fn resolve_terminal_folders(
    project: &ProjectEntry,
    workspace_str: &str,
    is_windows: bool,
) -> Vec<FolderCandidate> {
    let mut registered_folders: Vec<String> = Vec::with_capacity(1 + project.extra_folders.len());
    let mut seen_reg = HashSet::new();
    let push_reg = |folder: &str, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        if folder.trim().is_empty() {
            return;
        }
        let key = normalize_folder_path_key(folder, is_windows);
        if seen.insert(key) {
            out.push(folder.to_owned());
        }
    };
    push_reg(&project.path, &mut registered_folders, &mut seen_reg);
    for folder in &project.extra_folders {
        push_reg(folder, &mut registered_folders, &mut seen_reg);
    }

    let discovered_repos = discover_project_repositories(project, is_windows);

    let mut known_roots: Vec<&str> =
        Vec::with_capacity(registered_folders.len() + discovered_repos.len() + 1);
    for f in &registered_folders {
        known_roots.push(f);
    }
    for r in &discovered_repos {
        known_roots.push(&r.path);
    }
    if let Some(drive) = project.drive_path.as_deref() {
        known_roots.push(drive);
    }

    // Linked worktree sessions live outside the project's known roots: stay single-root.
    if !known_roots
        .iter()
        .any(|root| is_folder_within(workspace_str, root, is_windows))
    {
        return Vec::new();
    }

    struct RawCandidate {
        path: String,
        name: String,
        source: &'static str,
    }

    let mut raw_candidates: Vec<RawCandidate> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |folder_path: &str, name: &str, source: &'static str| {
        let key = normalize_folder_path_key(folder_path, is_windows);
        if !seen.insert(key) {
            return;
        }
        let fallback_name = folder_basename(folder_path);
        let chosen_name = if name.is_empty() { fallback_name } else { name };
        raw_candidates.push(RawCandidate {
            path: folder_path.to_owned(),
            name: sanitize_label(chosen_name, "folder"),
            source,
        });
    };

    if is_existing_dir(&project.path) {
        add(&project.path, folder_basename(&project.path), "root");
    }
    for repo in &discovered_repos {
        add(&repo.path, &repo.name, "discovered");
    }
    for folder in &registered_folders {
        if same_folder_path(folder, &project.path, is_windows) {
            continue;
        }
        if is_existing_dir(folder) {
            add(folder, folder_basename(folder), "added");
        }
    }

    if raw_candidates.len() <= 1 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(raw_candidates.len());
    for item in raw_candidates {
        let is_current = same_folder_path(&item.path, workspace_str, is_windows);
        let rel_from_project =
            if item.source == "root" || same_folder_path(&item.path, &project.path, is_windows) {
                None
            } else {
                relative_subpath(&project.path, &item.path, is_windows)
            };
        let raw_hint =
            if item.source == "root" || same_folder_path(&item.path, &project.path, is_windows) {
                compact_display_path(&item.path)
            } else {
                rel_from_project.unwrap_or_else(|| compact_display_path(&item.path))
            };
        let hint = sanitize_label(&raw_hint, "");

        let inside_current = if !is_current {
            relative_subpath(workspace_str, &item.path, is_windows)
        } else {
            None
        };
        let (target_project_path, relative_folder) = if let Some(rel) = inside_current {
            (workspace_str.to_owned(), Some(rel))
        } else if item.source == "discovered" {
            let parent_root = registered_folders.iter().find(|root| {
                is_existing_dir(root) && is_folder_within(&item.path, root, is_windows)
            });
            let rel_from_parent =
                parent_root.and_then(|root| relative_subpath(root, &item.path, is_windows));
            if let (Some(parent), Some(rel)) = (parent_root, rel_from_parent) {
                (parent.clone(), Some(rel))
            } else {
                (item.path.clone(), None)
            }
        } else {
            (item.path.clone(), None)
        };

        out.push(FolderCandidate {
            key: make_folder_key(item.source, &item.path, is_windows),
            name: item.name,
            hint,
            source: item.source,
            is_current,
            target_project_path,
            relative_folder,
        });
    }
    out
}

fn discover_project_repositories(project: &ProjectEntry, is_windows: bool) -> Vec<DiscoveredRepo> {
    let ignored: HashSet<String> = project
        .ignore_repositories
        .iter()
        .map(|rel| relative_key(rel, is_windows))
        .collect();

    let mut out = Vec::new();
    let mut seen_paths = HashSet::new();
    seen_paths.insert(normalize_folder_path_key(&project.path, is_windows));

    let project_root = Path::new(&project.path);
    if is_existing_dir(&project.path) {
        let module_roots = resolve_enclosing_module_roots(&project.path, is_windows);
        let shallow_rels = scan_shallow_subrepos(project_root, &module_roots, &ignored, is_windows);
        for rel in shallow_rels {
            let abs = join_relative_path(&project.path, &rel, is_windows);
            let key = normalize_folder_path_key(&abs, is_windows);
            if seen_paths.insert(key) {
                let name = folder_basename(&abs).to_owned();
                out.push(DiscoveredRepo { path: abs, name });
            }
        }
    }

    for remembered in &project.remembered_repositories {
        if let Some(norm) = normalize_repository_path(remembered)
            && ignored.contains(&relative_key(&norm, is_windows))
        {
            continue;
        }
        let abs = resolve_remembered_path(&project.path, remembered, is_windows);
        let key = normalize_folder_path_key(&abs, is_windows);
        if seen_paths.contains(&key) {
            continue;
        }
        let path = Path::new(&abs);
        if is_existing_dir(&abs) && has_any_git_marker(path) {
            seen_paths.insert(key);
            let name = folder_basename(&abs).to_owned();
            out.push(DiscoveredRepo { path: abs, name });
        }
    }

    out
}

fn scan_shallow_subrepos(
    project_root: &Path,
    module_roots: &[String],
    ignored: &HashSet<String>,
    is_windows: bool,
) -> Vec<String> {
    let Ok(level1) = fs::read_dir(project_root) else {
        return Vec::new();
    };
    let mut probed: usize = 0;
    let mut found: Vec<String> = Vec::new();
    let mut plain_dirs: Vec<(String, PathBuf)> = Vec::new();

    for entry_res in level1 {
        let Ok(entry) = entry_res else {
            continue;
        };
        let Some((name, child_path)) = shallow_candidate_dir(&entry) else {
            continue;
        };
        probed += 1;
        if probed > MAX_SHALLOW_PROBE_DIRS {
            break;
        }
        match classify_shallow_folder(&child_path, module_roots, is_windows) {
            ShallowKind::Repository => {
                if !ignored.contains(&relative_key(&name, is_windows)) {
                    found.push(name);
                }
            }
            ShallowKind::Plain => plain_dirs.push((name, child_path)),
            ShallowKind::Skipped => {}
        }
    }

    for (parent_name, parent_path) in plain_dirs {
        if probed >= MAX_SHALLOW_PROBE_DIRS {
            break;
        }
        let Ok(level2) = fs::read_dir(&parent_path) else {
            continue;
        };
        for entry_res in level2 {
            let Ok(entry) = entry_res else {
                continue;
            };
            let Some((child_name, child_path)) = shallow_candidate_dir(&entry) else {
                continue;
            };
            probed += 1;
            if probed > MAX_SHALLOW_PROBE_DIRS {
                break;
            }
            if classify_shallow_folder(&child_path, module_roots, is_windows)
                == ShallowKind::Repository
            {
                let rel = format!("{parent_name}/{child_name}");
                if !ignored.contains(&relative_key(&rel, is_windows)) {
                    found.push(rel);
                }
            }
        }
    }

    found.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    found.truncate(MAX_DISCOVERED_REPOSITORIES);
    found
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShallowKind {
    Repository,
    Plain,
    Skipped,
}

fn classify_shallow_folder(dir: &Path, module_roots: &[String], is_windows: bool) -> ShallowKind {
    let git_path = dir.join(".git");
    let Ok(meta) = fs::symlink_metadata(&git_path) else {
        return ShallowKind::Plain;
    };
    if is_symlink_or_reparse(&meta) {
        return ShallowKind::Skipped;
    }
    if meta.is_dir() {
        return ShallowKind::Repository;
    }
    if meta.is_file() {
        if !module_roots.is_empty()
            && let Some(target) = read_gitdir_target(dir, &git_path, is_windows)
            && module_roots
                .iter()
                .any(|root| is_folder_within(&target, root, is_windows))
        {
            return ShallowKind::Repository;
        }
        return ShallowKind::Skipped;
    }
    ShallowKind::Skipped
}

fn has_any_git_marker(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(".git"))
        .is_ok_and(|meta| !is_symlink_or_reparse(&meta) && (meta.is_dir() || meta.is_file()))
}

fn resolve_enclosing_module_roots(project_path: &str, is_windows: bool) -> Vec<String> {
    let mut current = PathBuf::from(project_path);
    for _ in 0..MAX_ANCESTOR_STEPS {
        let git_path = current.join(".git");
        if let Ok(meta) = fs::symlink_metadata(&git_path)
            && !is_symlink_or_reparse(&meta)
        {
            if meta.is_dir() {
                let mut roots = Vec::new();
                let modules = git_path.join("modules");
                if let Some(s) = modules.to_str() {
                    roots.push(s.to_owned());
                }
                if let Some(canon) = canonicalize_clean(&modules, is_windows)
                    && !roots
                        .iter()
                        .any(|r| same_folder_path(r, &canon, is_windows))
                {
                    roots.push(canon);
                }
                return roots;
            }
            if meta.is_file()
                && let Some(git_dir) = read_gitdir_target(&current, &git_path, is_windows)
            {
                let mut roots = Vec::new();
                let modules = Path::new(&git_dir).join("modules");
                if let Some(s) = modules.to_str() {
                    roots.push(s.to_owned());
                }
                if let Some(canon) = canonicalize_clean(&modules, is_windows)
                    && !roots
                        .iter()
                        .any(|r| same_folder_path(r, &canon, is_windows))
                {
                    roots.push(canon);
                }
                let commondir_path = Path::new(&git_dir).join("commondir");
                if let Some(rel_common) = read_bounded_small_text(&commondir_path) {
                    let trimmed = rel_common.trim();
                    if !trimmed.is_empty() {
                        let common = resolve_relative_or_abs(Path::new(&git_dir), trimmed);
                        let common_modules = common.join("modules");
                        if let Some(s) = common_modules.to_str()
                            && !roots.iter().any(|r| same_folder_path(r, s, is_windows))
                        {
                            roots.push(s.to_owned());
                        }
                        if let Some(canon) = canonicalize_clean(&common_modules, is_windows)
                            && !roots
                                .iter()
                                .any(|r| same_folder_path(r, &canon, is_windows))
                        {
                            roots.push(canon);
                        }
                    }
                }
                return roots;
            }
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }
    Vec::new()
}

fn read_bounded_small_text(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_GIT_POINTER_BYTES as u64
    {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take((MAX_GIT_POINTER_BYTES as u64) + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_GIT_POINTER_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn read_gitdir_target(base_dir: &Path, git_file: &Path, is_windows: bool) -> Option<String> {
    let text = read_bounded_small_text(git_file)?;
    let first_line = text.lines().next()?.trim();
    let rest = first_line.strip_prefix("gitdir:")?.trim();
    if rest.is_empty() {
        return None;
    }
    let resolved = resolve_relative_or_abs(base_dir, rest);
    canonicalize_clean(&resolved, is_windows).or_else(|| resolved.to_str().map(str::to_owned))
}

fn resolve_relative_or_abs(base_dir: &Path, target: &str) -> PathBuf {
    let candidate = Path::new(target);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base_dir.join(candidate)
    };
    let mut normalized = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn shallow_candidate_dir(entry: &fs::DirEntry) -> Option<(String, PathBuf)> {
    let ft = entry.file_type().ok()?;
    if !ft.is_dir() || ft.is_symlink() {
        return None;
    }
    let name = entry.file_name().into_string().ok()?;
    if name.starts_with('.') || name == "node_modules" {
        return None;
    }
    let path = entry.path();
    #[cfg(windows)]
    {
        let meta = fs::symlink_metadata(&path).ok()?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return None;
        }
    }
    Some((name, path))
}

// -----------------------------------------------------------------------------
// Path and profile filesystem validation
// -----------------------------------------------------------------------------

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn is_existing_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn canonicalize_clean(path: &Path, is_windows: bool) -> Option<String> {
    let canon = fs::canonicalize(path).ok()?;
    let raw = canon.to_str()?;
    if is_windows {
        Some(strip_windows_prefix(raw).into_owned())
    } else {
        Some(raw.to_owned())
    }
}

fn validate_trusted_local_path<'a>(
    path: &'a Path,
    is_windows: bool,
) -> Result<&'a str, &'static str> {
    let raw = path.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw.is_empty()
        || utf16_len(raw) > MAX_PATH_UTF16
        || raw.chars().any(char::is_control)
        || raw == HOME_SIGN_IN_WORKSPACE
        || raw.starts_with(REMOTE_HOST_PREFIX)
    {
        return Err(OPERATION_RESTRICTED);
    }
    let stripped = if is_windows {
        strip_windows_prefix(raw)
    } else {
        Cow::Borrowed(raw)
    };
    if !is_absolute_path(&stripped, is_windows) {
        return Err(OPERATION_RESTRICTED);
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(raw)
}

fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    let raw = profile.to_str().ok_or(REQUEST_FAILED)?;
    if raw.is_empty() || utf16_len(raw) > MAX_PATH_UTF16 || raw.chars().any(char::is_control) {
        return Err(REQUEST_FAILED);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err(REQUEST_FAILED);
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
            return Err(REQUEST_FAILED);
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(REQUEST_FAILED);
                }
                if !is_last {
                    if !meta.is_dir() {
                        return Err(REQUEST_FAILED);
                    }
                } else {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) || !lstat_meta.is_file() {
        return Err(REQUEST_FAILED);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| REQUEST_FAILED)?;
    let opened_meta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err(REQUEST_FAILED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err(REQUEST_FAILED);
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
        return Err(REQUEST_FAILED);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| REQUEST_FAILED)?;
    if buf.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let value: Value = serde_json::from_slice(&buf).map_err(|_| REQUEST_FAILED)?;
    Ok(Some(value))
}

fn load_projects(profile: &Path, is_windows: bool) -> Result<Vec<ProjectEntry>, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(Vec::new());
    }
    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Ok(Vec::new());
    };
    if !state_meta.is_dir() {
        return Err(REQUEST_FAILED);
    }
    let Some(raw) = read_safe_json(
        profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    parse_projects_file(&raw, is_windows)
}

// -----------------------------------------------------------------------------
// Parsing `state/projects.json` and project scripts
// -----------------------------------------------------------------------------

fn parse_projects_file(raw: &Value, is_windows: bool) -> Result<Vec<ProjectEntry>, &'static str> {
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(PROJECTS_VERSION) {
        return Err(REQUEST_FAILED);
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    if list.len() > MAX_PROJECTS {
        return Err(REQUEST_FAILED);
    }

    let mut index_by_key: HashMap<String, usize> = HashMap::with_capacity(list.len());
    let mut projects: Vec<ProjectEntry> = Vec::with_capacity(list.len());

    for item in list {
        let rec = item.as_object().ok_or(REQUEST_FAILED)?;
        let path_str = rec
            .get("path")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        let _name = rec
            .get("name")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        let _added_at = rec
            .get("addedAt")
            .and_then(json_time_f64)
            .ok_or(REQUEST_FAILED)?;
        let _last_opened_at = rec
            .get("lastOpenedAt")
            .and_then(json_time_f64)
            .ok_or(REQUEST_FAILED)?;

        if path_str.is_empty()
            || utf16_len(path_str) > MAX_PATH_UTF16
            || path_str.chars().any(char::is_control)
            || !is_absolute_path(path_str, is_windows)
        {
            return Err(REQUEST_FAILED);
        }

        let key = normalize_folder_path_key(path_str, is_windows);
        let drive_path = rec
            .get("drivePath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            .map(str::to_owned);
        let archived = rec.get("archivedAt").and_then(json_time_f64).is_some();

        let mut seen_folders = HashSet::new();
        seen_folders.insert(key.clone());
        let mut extra_folders = Vec::new();
        if let Some(arr) = rec.get("folders").and_then(Value::as_array) {
            for entry in arr {
                let Some(folder) = entry.as_str() else {
                    continue;
                };
                if folder.is_empty()
                    || utf16_len(folder) > MAX_PATH_UTF16
                    || folder.chars().any(char::is_control)
                    || !is_absolute_path(folder, is_windows)
                {
                    continue;
                }
                let fkey = normalize_folder_path_key(folder, is_windows);
                if seen_folders.insert(fkey) {
                    extra_folders.push(folder.to_owned());
                }
            }
        }

        let mut ignore_repositories = Vec::new();
        if let Some(arr) = rec.get("ignoreRepositories").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for entry in arr {
                let Some(s) = entry.as_str() else {
                    continue;
                };
                let Some(norm) = normalize_repository_path(s) else {
                    continue;
                };
                let rkey = relative_key(&norm, is_windows);
                if seen.insert(rkey) {
                    ignore_repositories.push(norm);
                }
            }
        }

        let mut remembered_repositories = Vec::new();
        if let Some(arr) = rec.get("rememberedRepositories").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for entry in arr {
                let Some(s) = entry.as_str() else {
                    continue;
                };
                if let Some(norm) = normalize_repository_path(s) {
                    let rkey = format!("rel:{}", relative_key(&norm, is_windows));
                    if seen.insert(rkey) {
                        remembered_repositories.push(norm);
                    }
                } else if is_absolute_path(s, is_windows)
                    && extra_folders
                        .iter()
                        .any(|f| is_folder_within(s, f, is_windows))
                {
                    let rkey = format!("abs:{}", normalize_folder_path_key(s, is_windows));
                    if seen.insert(rkey) {
                        remembered_repositories.push(s.to_owned());
                    }
                }
            }
        }

        let scripts = parse_project_scripts(rec.get("scripts"));

        if let Some(&existing_idx) = index_by_key.get(&key) {
            // Merge duplicate project records matching `mergeDuplicateProjects`.
            let existing = &mut projects[existing_idx];
            existing.archived = existing.archived && archived;
            if existing.drive_path.is_none() {
                existing.drive_path = drive_path;
            }
            for folder in extra_folders {
                let fk = normalize_folder_path_key(&folder, is_windows);
                if !same_folder_path(&existing.path, &folder, is_windows)
                    && !existing
                        .extra_folders
                        .iter()
                        .any(|f| normalize_folder_path_key(f, is_windows) == fk)
                {
                    existing.extra_folders.push(folder);
                }
            }
            for ig in ignore_repositories {
                let ik = relative_key(&ig, is_windows);
                if !existing
                    .ignore_repositories
                    .iter()
                    .any(|e| relative_key(e, is_windows) == ik)
                {
                    existing.ignore_repositories.push(ig);
                }
            }
            for rem in remembered_repositories {
                let rk = normalize_folder_path_key(&rem, is_windows);
                if !existing
                    .remembered_repositories
                    .iter()
                    .any(|e| normalize_folder_path_key(e, is_windows) == rk)
                {
                    existing.remembered_repositories.push(rem);
                }
            }
            for script in scripts {
                if existing.scripts.len() >= MAX_PROJECT_SCRIPTS {
                    break;
                }
                if !existing.scripts.iter().any(|s| s.id == script.id) {
                    existing.scripts.push(script);
                }
            }
        } else {
            let idx = projects.len();
            index_by_key.insert(key, idx);
            projects.push(ProjectEntry {
                path: path_str.to_owned(),
                drive_path,
                extra_folders,
                ignore_repositories,
                remembered_repositories,
                scripts,
                archived,
            });
        }
    }

    Ok(projects)
}

fn parse_project_scripts(value: Option<&Value>) -> Vec<ParsedScript> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut scripts = Vec::new();
    for item in list {
        if scripts.len() >= MAX_PROJECT_SCRIPTS {
            break;
        }
        let Some(script) = validate_project_script(item) else {
            continue;
        };
        if seen.insert(script.id.clone()) {
            scripts.push(script);
        }
    }
    scripts
}

fn validate_project_script(value: &Value) -> Option<ParsedScript> {
    let rec: &Map<String, Value> = value.as_object()?;

    let id = rec.get("id")?.as_str()?;
    if id.is_empty()
        || id.len() > PROJECT_SCRIPT_ID_MAX
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }

    let raw_name = rec.get("name")?.as_str()?;
    let trimmed_name = js_trim(raw_name);
    let name_len = utf16_len(trimmed_name);
    if name_len == 0
        || name_len > PROJECT_SCRIPT_NAME_MAX
        || trimmed_name
            .chars()
            .any(|c| is_name_control_char(c) || is_invisible_char(c))
    {
        return None;
    }

    let raw_command = rec.get("command")?.as_str()?;
    let normalized_owned = raw_command.replace("\r\n", "\n");
    let normalized_command = js_trim(&normalized_owned);
    let cmd_len = utf16_len(normalized_command);
    if cmd_len == 0
        || cmd_len > PROJECT_SCRIPT_COMMAND_MAX
        || normalized_command
            .chars()
            .any(|c| is_reply_control_char(c) || is_invisible_char(c))
    {
        return None;
    }

    let icon = match rec.get("icon") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if PROJECT_SCRIPT_ICONS.contains(&s.as_str()) => Some(s.clone()),
        Some(_) => return None,
    };

    Some(ParsedScript {
        id: id.to_owned(),
        name: trimmed_name.to_owned(),
        command: normalized_command.to_owned(),
        icon,
    })
}

fn build_wire_scripts(scripts: &[ParsedScript]) -> Vec<WireProjectScript> {
    let mut out = Vec::with_capacity(scripts.len());
    for script in scripts {
        let redacted = redact_log_text(&script.command);
        let command = slice_utf16_floor(&redacted, WIRE_SCRIPT_COMMAND_MAX).to_owned();
        out.push(WireProjectScript {
            id: script.id.clone(),
            name: script.name.clone(),
            command,
            icon: script.icon.clone(),
        });
    }
    out
}

// -----------------------------------------------------------------------------
// Visible workspace subfolder listing
// -----------------------------------------------------------------------------

fn list_visible_subfolders(workspace: &Path) -> Vec<String> {
    let Ok(meta) = fs::metadata(workspace) else {
        return Vec::new();
    };
    if !meta.is_dir() {
        return Vec::new();
    }

    let Ok(entries) = fs::read_dir(workspace) else {
        return Vec::new();
    };

    let mut seen: usize = 0;
    let mut folders = Vec::new();
    for entry_res in entries {
        seen += 1;
        if seen > MAX_WORKSPACE_ENTRIES {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.is_empty()
            || name.starts_with('.')
            || IGNORED_SUBFOLDERS.contains(&name.as_str())
            || name.chars().any(char::is_control)
        {
            continue;
        }
        #[cfg(windows)]
        {
            let Ok(child_meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if is_symlink_or_reparse(&child_meta) || !child_meta.is_dir() {
                continue;
            }
        }
        folders.push(name);
    }

    folders.sort_by(|a, b| cmp_locale_like(a, b));
    folders.truncate(MAX_LIST_FOLDERS);
    folders
}

// -----------------------------------------------------------------------------
// Path matching, string sanitization, and collation helpers
// -----------------------------------------------------------------------------

fn make_folder_key(source: &str, folder_path: &str, is_windows: bool) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source.as_bytes());
    hasher.update(b"\0");
    hasher.update(normalize_folder_path_key(folder_path, is_windows).as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn folder_basename(value: &str) -> &str {
    let trimmed = value.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return value;
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn compact_display_path(value: &str) -> String {
    // Unix: /Users/<name>[/...] or /home/<name>[/...]
    for prefix in ["/Users/", "/home/"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            let Some(slash) = rest.find('/') else {
                if !rest.is_empty() {
                    return "~".to_owned();
                }
                return value.to_owned();
            };
            if slash > 0 {
                return format!("~{}", &rest[slash..]);
            }
        }
    }
    // Windows: C:\Users\<name>[\...] or C:/Users/<name>[/...]
    let b = value.as_bytes();
    if b.len() >= 9 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        if b[2..9].eq_ignore_ascii_case(b"\\users\\") {
            let rest = &value[9..];
            return match rest.find('\\') {
                None if !rest.is_empty() => "~".to_owned(),
                Some(slash) if slash > 0 => {
                    format!("~{}", rest[slash..].replace('\\', "/"))
                }
                _ => value.to_owned(),
            };
        }
        if b[2..9].eq_ignore_ascii_case(b"/users/") {
            let rest = &value[9..];
            return match rest.find('/') {
                None if !rest.is_empty() => "~".to_owned(),
                Some(slash) if slash > 0 => format!("~{}", &rest[slash..]),
                _ => value.to_owned(),
            };
        }
    }
    value.to_owned()
}

fn relative_subpath(root: &str, target: &str, is_windows: bool) -> Option<String> {
    if !is_folder_within(target, root, is_windows) || same_folder_path(target, root, is_windows) {
        return None;
    }
    let raw_root = root.replace('\\', "/");
    let raw_root = raw_root.trim_end_matches('/');
    let raw_target = target.replace('\\', "/");
    let raw_target = raw_target.trim_end_matches('/');
    if raw_target.len() <= raw_root.len() || !raw_target.is_char_boundary(raw_root.len()) {
        return None;
    }
    let rel = raw_target[raw_root.len()..].trim_start_matches('/');
    (!rel.is_empty()).then(|| rel.to_owned())
}

fn sanitize_label(value: &str, fallback: &str) -> String {
    let redacted = redact_log_text(value);
    let mut collapsed = String::with_capacity(redacted.len());
    let mut prev_space = true;
    for ch in redacted.chars() {
        let is_bad = ch.is_control()
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            || ch.is_whitespace();
        if is_bad {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    trimmed.chars().take(MAX_LABEL_CHARS).collect()
}

fn join_relative_path(project_path: &str, rel: &str, is_windows: bool) -> String {
    let sep = if is_windows || project_path.contains('\\') {
        '\\'
    } else {
        '/'
    };
    let trimmed = project_path.trim_end_matches(['/', '\\']);
    let rel_norm = if sep == '\\' {
        rel.replace('/', "\\")
    } else {
        rel.to_owned()
    };
    if trimmed.is_empty() {
        format!("{sep}{rel_norm}")
    } else {
        format!("{trimmed}{sep}{rel_norm}")
    }
}

fn resolve_remembered_path(project_path: &str, repo: &str, is_windows: bool) -> String {
    if is_absolute_path(repo, is_windows) {
        return repo.to_owned();
    }
    join_relative_path(project_path, repo, is_windows)
}

fn strip_windows_prefix(value: &str) -> Cow<'_, str> {
    let bytes = value.as_bytes();
    if bytes.len() >= 8
        && bytes.starts_with(b"\\\\?\\")
        && bytes[4..8].eq_ignore_ascii_case(b"UNC\\")
    {
        return Cow::Owned(format!("\\\\{}", &value[8..]));
    }
    if let Some(rest) = value.strip_prefix("\\\\?\\") {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(value)
}

fn is_absolute_path(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    let bytes = value.as_bytes();
    let is_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let is_unc = bytes.len() >= 3
        && matches!(bytes[0], b'\\' | b'/')
        && matches!(bytes[1], b'\\' | b'/')
        && !matches!(bytes[2], b'\\' | b'/');
    is_drive || is_unc
}

fn is_windows_style_path(value: &str, is_windows: bool) -> bool {
    let bytes = value.as_bytes();
    is_windows
        || value.contains('\\')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'/')
}

fn normalize_folder_path_key(value: &str, is_windows: bool) -> String {
    let stripped = if is_windows {
        strip_windows_prefix(value)
    } else {
        Cow::Borrowed(value)
    };
    let windows = is_windows_style_path(&stripped, is_windows);
    let mut slashed = stripped.replace('\\', "/");
    let is_drive_root = slashed.len() == 3
        && slashed.as_bytes()[0].is_ascii_alphabetic()
        && slashed.as_bytes()[1] == b':'
        && slashed.as_bytes()[2] == b'/';
    if slashed.len() > 1 && !is_drive_root {
        while slashed.len() > 1 && slashed.ends_with('/') {
            slashed.pop();
        }
    }
    if windows {
        slashed.to_lowercase()
    } else {
        slashed
    }
}

fn same_folder_path(a: &str, b: &str, is_windows: bool) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    normalize_folder_path_key(a, is_windows) == normalize_folder_path_key(b, is_windows)
}

fn is_folder_within(target: &str, root: &str, is_windows: bool) -> bool {
    let target_key = normalize_folder_path_key(target, is_windows);
    let root_key = normalize_folder_path_key(root, is_windows);
    if target_key == root_key {
        return true;
    }
    if root_key.ends_with('/') {
        target_key.starts_with(&root_key)
    } else {
        target_key.len() > root_key.len()
            && target_key.starts_with(&root_key)
            && target_key.as_bytes()[root_key.len()] == b'/'
    }
}

fn normalize_repository_path(value: &str) -> Option<String> {
    if value.contains('\0') {
        return None;
    }
    let slashed = value.replace('\\', "/");
    let bytes = slashed.as_bytes();
    if slashed.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return None;
    }
    let mut segments = Vec::new();
    for seg in slashed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("/"))
    }
}

fn relative_key(value: &str, is_windows: bool) -> String {
    if is_windows {
        value.to_lowercase()
    } else {
        value.to_owned()
    }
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
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64 {
        Some(f as u64)
    } else {
        None
    }
}

fn json_time_f64(value: &Value) -> Option<f64> {
    let f = value.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f)
}

fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().map(char::len_utf16).sum()
    }
}

fn slice_utf16_floor(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        let w = ch.len_utf16();
        if units + w > max_units {
            return &s[..byte_idx];
        }
        units += w;
    }
    s
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn is_name_control_char(c: char) -> bool {
    matches!(c, '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}')
}

fn is_reply_control_char(c: char) -> bool {
    matches!(
        c,
        '\u{0000}'..='\u{0008}' | '\u{000b}'..='\u{001f}' | '\u{007f}'..='\u{009f}'
    )
}

fn is_invisible_char(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
    )
}

fn char_primary_key(c: char) -> u32 {
    if c.is_ascii() {
        match c as u8 {
            b' ' => 0x0001_0000,
            b'-' => 0x0001_0010,
            b'_' => 0x0001_0011,
            b'.' => 0x0001_0012,
            b'0'..=b'9' => 0x0002_0000 + u32::from(c as u8 - b'0'),
            b'a'..=b'z' => 0x0003_0000 + u32::from(c as u8 - b'a'),
            b'A'..=b'Z' => 0x0003_0000 + u32::from(c as u8 - b'A'),
            other => 0x0001_0100 + u32::from(other),
        }
    } else {
        let lower = c.to_lowercase().next().unwrap_or(c);
        0x0004_0000 + u32::from(lower)
    }
}

fn char_tertiary_key(c: char) -> u32 {
    if c.is_ascii_lowercase() {
        0
    } else if c.is_ascii_uppercase() {
        1
    } else {
        2 + u32::from(c)
    }
}

fn cmp_locale_like(a: &str, b: &str) -> Ordering {
    a.chars()
        .map(char_primary_key)
        .cmp(b.chars().map(char_primary_key))
        .then_with(|| {
            a.chars()
                .map(char_tertiary_key)
                .cmp(b.chars().map(char_tertiary_key))
        })
        .then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "kettu-term-meta-{label}-{}-{ts}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            let canonical = fs::canonicalize(&dir).unwrap_or(dir);
            let clean = canonical
                .to_str()
                .map(|s| PathBuf::from(strip_windows_prefix(s).into_owned()))
                .unwrap_or(canonical);
            Self { path: clean }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_projects_json(profile: &Path, body: &Value) {
        let state = profile.join("state");
        fs::create_dir_all(&state).expect("create state dir");
        fs::write(
            state.join("projects.json"),
            serde_json::to_vec(body).expect("serialize projects.json"),
        )
        .expect("write projects.json");
    }

    fn project_record(path: &Path, extra: Value) -> Value {
        let mut obj = json!({
            "path": path.to_str().expect("utf8 path"),
            "name": path.file_name().and_then(|n| n.to_str()).unwrap_or("repo"),
            "addedAt": 1_700_000_000_000u64,
            "lastOpenedAt": 1_700_000_000_000u64,
        });
        if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        obj
    }

    #[test]
    fn single_root_returns_sanitized_scripts_and_visible_folders() {
        let root = TempDir::new("single-root");
        let profile = root.path().join("profile");
        let workspace = root.path().join("app");
        fs::create_dir_all(&workspace).unwrap();
        for name in [
            "src",
            "Apps",
            "packages",
            ".git",
            ".hidden",
            "node_modules",
            "target",
            "dist",
            "out",
            "__pycache__",
        ] {
            fs::create_dir_all(workspace.join(name)).unwrap();
        }
        fs::write(workspace.join("README.md"), "hi").unwrap();

        let long_cmd = "a".repeat(300);
        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&workspace, json!({
                    "scripts": [
                        { "id": "dev", "name": "  Dev  ", "command": "pnpm dev\r\n", "icon": "play" },
                        { "id": "dev", "name": "Dup", "command": "echo dup" },
                        { "id": "bad id!", "name": "Bad", "command": "echo bad" },
                        { "id": "bad-icon", "name": "BadIcon", "command": "echo x", "icon": "unknown" },
                        { "id": "long", "name": "Long", "command": long_cmd, "icon": null }
                    ]
                }))]
            }),
        );

        let result = metadata(&profile, &workspace, &workspace).expect("metadata");
        assert_eq!(result["folderOptions"], json!([]));
        assert_eq!(result["folders"], json!(["Apps", "packages", "src"]));
        assert_eq!(
            result["scripts"],
            json!([
                { "id": "dev", "name": "Dev", "command": "pnpm dev", "icon": "play" },
                { "id": "long", "name": "Long", "command": "a".repeat(240) }
            ])
        );
        assert_eq!(
            find_project_script(&profile, &workspace, "dev").unwrap(),
            Some(("Dev".to_owned(), "pnpm dev".to_owned()))
        );
        assert_eq!(
            find_project_script(&profile, &workspace, "missing").unwrap(),
            None
        );
    }

    #[test]
    fn folders_are_capped_at_24_and_missing_profile_degrades_cleanly() {
        let root = TempDir::new("cap-24");
        let missing_profile = root.path().join("no-profile-yet");
        let workspace = root.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        for idx in 0..30 {
            fs::create_dir_all(workspace.join(format!("dir-{idx:02}"))).unwrap();
        }

        let result = metadata(&missing_profile, &workspace, &workspace).expect("metadata");
        assert_eq!(result["scripts"], json!([]));
        assert_eq!(result["folderOptions"], json!([]));
        let folders = result["folders"].as_array().expect("folders array");
        assert_eq!(folders.len(), MAX_LIST_FOLDERS);
        assert_eq!(folders[0], "dir-00");
        assert_eq!(folders[23], "dir-23");
    }

    #[test]
    fn secret_bearing_script_commands_are_redacted_natively() {
        let root = TempDir::new("secret-script");
        let profile = root.path().join("profile");
        let workspace = root.path().join("app");
        fs::create_dir_all(&workspace).unwrap();

        for (secret_cmd, leak) in [
            ("API_KEY=supersecretvalue pnpm dev", "supersecretvalue"),
            (
                "curl -H \"Authorization: Bearer abcdef123456\" http://localhost",
                "abcdef123456",
            ),
            ("echo sk-1234567890abcdef1234", "sk-1234567890abcdef1234"),
            (
                "curl https://alice:secretpass@example.com/hook",
                "secretpass",
            ),
        ] {
            write_projects_json(
                &profile,
                &json!({
                    "version": 1,
                    "projects": [project_record(&workspace, json!({
                        "scripts": [{ "id": "s1", "name": "Run", "command": secret_cmd }]
                    }))]
                }),
            );
            let res = metadata(&profile, &workspace, &workspace).expect("redacted scripts");
            let wire_cmd = res["scripts"][0]["command"].as_str().unwrap();
            assert!(!wire_cmd.contains(leak), "secret leaked in {wire_cmd}");
            assert!(wire_cmd.contains("<redacted>"));
        }
    }

    #[test]
    fn multi_root_and_remembered_repo_projects_resolve_folder_options_and_keys() {
        let root = TempDir::new("multi-root");
        let profile = root.path().join("profile");
        let main_app = root.path().join("main-app");
        let added_lib = root.path().join("shared-lib");
        let remembered_api = main_app.join("deep").join("nested").join("api");
        fs::create_dir_all(&main_app).unwrap();
        fs::create_dir_all(&added_lib).unwrap();
        fs::create_dir_all(remembered_api.join(".git")).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&main_app, json!({
                    "folders": [added_lib.to_str().unwrap()],
                    "rememberedRepositories": ["deep/nested/api"]
                }))]
            }),
        );

        let res = metadata(&profile, &main_app, &main_app).expect("multi-root metadata");
        let options = res["folderOptions"].as_array().expect("folderOptions");
        assert_eq!(options.len(), 3);
        assert_eq!(options[0]["source"], "root");
        assert_eq!(options[0]["isCurrent"], true);
        assert_eq!(options[1]["source"], "discovered");
        assert_eq!(options[1]["name"], "api");
        assert_eq!(options[1]["hint"], "deep/nested/api");
        assert_eq!(options[2]["source"], "added");
        assert_eq!(options[2]["name"], "shared-lib");

        let api_key = options[1]["key"].as_str().unwrap();
        let lib_key = options[2]["key"].as_str().unwrap();
        assert_eq!(api_key.len(), 16);
        assert_eq!(
            resolve_folder_key(&profile, &main_app, &main_app, api_key).unwrap(),
            Some((
                main_app.to_str().unwrap().to_owned(),
                Some("deep/nested/api".to_owned()),
            ))
        );
        assert_eq!(
            resolve_folder_key(&profile, &main_app, &main_app, lib_key).unwrap(),
            Some((added_lib.to_str().unwrap().to_owned(), None))
        );
        assert_eq!(
            resolve_folder_key(&profile, &main_app, &main_app, "0000000000000000").unwrap(),
            None
        );
    }

    #[test]
    fn shallow_subrepo_populates_folder_options_unless_ignored() {
        let root = TempDir::new("subrepo");
        let profile = root.path().join("profile");
        let project = root.path().join("monorepo");
        let sub_api = project.join("packages").join("api");
        fs::create_dir_all(sub_api.join(".git")).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({}))]
            }),
        );
        let res = metadata(&profile, &project, &project).expect("subrepo options");
        let options = res["folderOptions"].as_array().unwrap();
        assert_eq!(options.len(), 2);
        assert_eq!(options[0]["source"], "root");
        assert_eq!(options[1]["source"], "discovered");
        assert_eq!(options[1]["hint"], "packages/api");

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({
                    "ignoreRepositories": ["packages/api"]
                }))]
            }),
        );
        let result = metadata(&profile, &project, &project).expect("ignored subrepo ok");
        assert_eq!(result["folderOptions"], json!([]));
        assert_eq!(result["folders"], json!(["packages"]));
    }

    #[test]
    fn linked_worktree_outside_single_root_keeps_scripts_and_empty_folder_options() {
        let root = TempDir::new("worktree");
        let profile = root.path().join("profile");
        let project = root.path().join("repo");
        let worktree = root.path().join("repo-wt");
        fs::create_dir_all(project.join("packages").join("sub").join(".git")).unwrap();
        fs::create_dir_all(worktree.join("wt-dir")).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({
                    "scripts": [{ "id": "test", "name": "Test", "command": "cargo test", "icon": "test" }]
                }))]
            }),
        );

        let result = metadata(&profile, &project, &worktree).expect("worktree metadata");
        assert_eq!(result["folderOptions"], json!([]));
        assert_eq!(result["folders"], json!(["wt-dir"]));
        assert_eq!(
            result["scripts"],
            json!([{ "id": "test", "name": "Test", "command": "cargo test", "icon": "test" }])
        );
    }

    #[test]
    fn invalid_inputs_corrupt_store_archived_duplicates_and_drive_aliases() {
        let root = TempDir::new("safety");
        let profile = root.path().join("profile");
        let project = root.path().join("repo");
        fs::create_dir_all(&project).unwrap();

        // Archived project is skipped cleanly without error.
        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({
                    "archivedAt": 1_700_000_000_001u64,
                    "scripts": [{ "id": "dev", "name": "Dev", "command": "echo hi" }]
                }))]
            }),
        );
        let archived_res = metadata(&profile, &project, &project).expect("archived skipped");
        assert_eq!(archived_res["scripts"], json!([]));
        assert_eq!(archived_res["folderOptions"], json!([]));

        // Invalid / remote / sign-in paths are restricted.
        assert_eq!(
            metadata(&profile, Path::new("relative/path"), &project),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            metadata(&profile, &project, Path::new(HOME_SIGN_IN_WORKSPACE)),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            metadata(&profile, &project, Path::new("kettu-host:abc/repo")),
            Err(OPERATION_RESTRICTED)
        );

        // Corrupt JSON and wrong version fail closed with request_failed.
        fs::write(profile.join("state").join("projects.json"), b"{bad json").unwrap();
        assert_eq!(metadata(&profile, &project, &project), Err(REQUEST_FAILED));

        write_projects_json(
            &profile,
            &json!({ "version": 2, "projects": [project_record(&project, json!({}))] }),
        );
        assert_eq!(metadata(&profile, &project, &project), Err(REQUEST_FAILED));

        // Duplicate project records merge cleanly in memory.
        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [
                    project_record(&project, json!({
                        "scripts": [{ "id": "s1", "name": "One", "command": "echo 1" }]
                    })),
                    project_record(&project, json!({
                        "scripts": [{ "id": "s2", "name": "Two", "command": "echo 2" }]
                    }))
                ]
            }),
        );
        let merged = metadata(&profile, &project, &project).expect("merged duplicates");
        assert_eq!(merged["scripts"].as_array().unwrap().len(), 2);

        // drivePath alias resolves its project scripts natively.
        let alias_drive = root.path().join("mapped-drive");
        fs::create_dir_all(&alias_drive).unwrap();
        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({
                    "drivePath": alias_drive.to_str().unwrap(),
                    "scripts": [{ "id": "run", "name": "Run", "command": "echo ok" }]
                }))]
            }),
        );
        let aliased = metadata(&profile, &alias_drive, &alias_drive).expect("drive alias");
        assert_eq!(aliased["scripts"][0]["id"], "run");

        // Non-existent workspace degrades cleanly to empty folders.
        let missing_ws = root.path().join("virtual-ws");
        write_projects_json(&profile, &json!({ "version": 1, "projects": [] }));
        let virtual_res = metadata(&profile, &missing_ws, &missing_ws).expect("virtual workspace");
        assert_eq!(virtual_res["folders"], json!([]));
        assert_eq!(virtual_res["scripts"], json!([]));
        assert_eq!(virtual_res["folderOptions"], json!([]));
    }

    #[test]
    fn path_normalization_utf16_floor_and_locale_ordering_match_js_helpers() {
        assert_eq!(
            strip_windows_prefix("\\\\?\\\u{1f600}abc").as_ref(),
            "\u{1f600}abc"
        );
        assert_eq!(
            strip_windows_prefix(r"\\?\UNC\server\share\repo").as_ref(),
            r"\\server\share\repo"
        );
        assert!(same_folder_path(
            r"\\?\C:\Users\Alice\Repo\",
            "c:/users/alice/repo",
            true
        ));
        assert!(is_folder_within(
            r"C:\Users\Alice\Repo\packages\web",
            r"c:/users/alice/repo",
            true
        ));
        assert!(!is_folder_within(
            r"C:\Users\Alice\Repo2",
            r"C:\Users\Alice\Repo",
            true
        ));
        assert!(!same_folder_path("/Users/Alice", "/users/alice", false));
        assert_eq!(compact_display_path("/Users/alice/dev/app"), "~/dev/app");
        assert_eq!(compact_display_path(r"C:\Users\Alice\dev\app"), "~/dev/app");

        // Floor truncation never splits a non-BMP character across UTF-16 offset 240.
        let boundary_cmd = format!("{}\u{1f680}", "x".repeat(239));
        assert_eq!(
            slice_utf16_floor(&boundary_cmd, WIRE_SCRIPT_COMMAND_MAX),
            "x".repeat(239)
        );
        let fit_cmd = format!("{}\u{1f680}", "x".repeat(238));
        assert_eq!(
            slice_utf16_floor(&fit_cmd, WIRE_SCRIPT_COMMAND_MAX),
            fit_cmd.as_str()
        );

        let mut names = vec!["Beta", "alpha", "Alpha", "_lib", "10-tools", "aa", "Ab"];
        names.sort_by(|a, b| cmp_locale_like(a, b));
        assert_eq!(
            names,
            vec!["_lib", "10-tools", "aa", "Ab", "alpha", "Alpha", "Beta"]
        );
    }
}
