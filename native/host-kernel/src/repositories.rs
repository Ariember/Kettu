//! Native host-kernel operations for repository discovery, `.git` probing, and submodule classification.
//!
//! Moves real filesystem scanning, `.git` pointer resolution, and batch directory probing out of
//! the Node.js event loop while preserving the platform path rules, realpath containment checks,
//! linked-worktree exclusion, and deterministic ordering of `src/agent-host/project-repositories.ts`.

use crate::git_metadata::{read_dot_git_pointer_file, read_first_line};
#[cfg(test)]
use crate::host_paths::strip_windows_prefix;
use crate::host_paths::{
    canonicalize_path, dirname_for_platform, is_inside, join_path, join_relative_segments,
    path_key, resolve_git_path, resolve_path,
};
use crate::js_text::cmp_utf16;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

const DEFAULT_MAX_PROBED_FOLDERS: usize = 2_000;
const DEFAULT_MAX_WATCHED_FOLDERS: usize = 32;
const SKIPPED_SHALLOW_FOLDER: &str = "node_modules";

/// Common build artifact, cache, and dependency directories skipped during deep discovery.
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

fn default_max_probed_folders() -> usize {
    DEFAULT_MAX_PROBED_FOLDERS
}

fn default_max_watched_folders() -> usize {
    DEFAULT_MAX_WATCHED_FOLDERS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum GitEntryKind {
    Directory,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum FolderKind {
    Repository,
    Skipped,
    Plain,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitEntryInput {
    folder: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GitEntryOutput {
    kind: Option<GitEntryKind>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GitEntriesInput {
    #[serde(default)]
    folders: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GitEntriesOutput {
    kinds: Vec<Option<GitEntryKind>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IsInRepositoryInput {
    folder: String,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct IsInRepositoryOutput {
    in_repository: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InRepositoriesInput {
    #[serde(default)]
    folders: Vec<String>,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InRepositoriesOutput {
    results: Vec<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverShallowInput {
    project_path: String,
    platform: String,
    #[serde(default = "default_max_probed_folders")]
    max_probed_folders: usize,
    #[serde(default = "default_max_watched_folders")]
    max_watched_folders: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverShallowOutput {
    in_repository: bool,
    repositories: Vec<String>,
    plain_names: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareDeepInput {
    project_path: String,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PrepareDeepOutput {
    in_repository: bool,
    module_roots: Vec<String>,
    top: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeepBatchEntry {
    relative: String,
    depth: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProbeDeepBatchInput {
    project_path: String,
    platform: String,
    #[serde(default)]
    module_roots: Vec<String>,
    #[serde(default)]
    entries: Vec<DeepBatchEntry>,
    max_depth: usize,
    #[serde(default)]
    expand_children: bool,
    #[serde(default)]
    check_has_children_when_full: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeepBatchItem {
    kind: FolderKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeDeepBatchOutput {
    items: Vec<DeepBatchItem>,
    has_more_children: bool,
}

struct EnclosingRepository {
    in_repository: bool,
    module_roots: Vec<String>,
}

/// Dispatches `repositories.*` operations invoked by the host kernel.
pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "repositories.gitEntry" => {
            let req: GitEntryInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid repositories.gitEntry input: {err}"))?;
            let out = GitEntryOutput {
                kind: git_entry_host(&req.folder),
            };
            serde_json::to_value(out)
                .map_err(|err| format!("failed to encode repositories.gitEntry output: {err}"))
        }
        "repositories.gitEntries" => {
            let req: GitEntriesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid repositories.gitEntries input: {err}"))?;
            let kinds = req
                .folders
                .iter()
                .map(|folder| git_entry_host(folder))
                .collect();
            let out = GitEntriesOutput { kinds };
            serde_json::to_value(out)
                .map_err(|err| format!("failed to encode repositories.gitEntries output: {err}"))
        }
        "repositories.isInRepository" => {
            let req: IsInRepositoryInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid repositories.isInRepository input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = IsInRepositoryOutput {
                in_repository: is_in_repository(&req.folder, is_windows),
            };
            serde_json::to_value(out).map_err(|err| {
                format!("failed to encode repositories.isInRepository output: {err}")
            })
        }
        "repositories.inRepositories" => {
            let req: InRepositoriesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid repositories.inRepositories input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let mut cache = HashMap::new();
            let results = req
                .folders
                .iter()
                .map(|folder| is_in_repository_cached(folder, is_windows, &mut cache))
                .collect();
            let out = InRepositoriesOutput { results };
            serde_json::to_value(out).map_err(|err| {
                format!("failed to encode repositories.inRepositories output: {err}")
            })
        }
        "repositories.discoverShallow" => {
            let req: DiscoverShallowInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid repositories.discoverShallow input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = discover_shallow(&req, is_windows);
            serde_json::to_value(out).map_err(|err| {
                format!("failed to encode repositories.discoverShallow output: {err}")
            })
        }
        "repositories.prepareDeep" => {
            let req: PrepareDeepInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid repositories.prepareDeep input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = prepare_deep(&req, is_windows);
            serde_json::to_value(out)
                .map_err(|err| format!("failed to encode repositories.prepareDeep output: {err}"))
        }
        "repositories.probeDeepBatch" => {
            let req: ProbeDeepBatchInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid repositories.probeDeepBatch input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = probe_deep_batch(&req, is_windows);
            serde_json::to_value(out).map_err(|err| {
                format!("failed to encode repositories.probeDeepBatch output: {err}")
            })
        }
        _ => Err(format!("unsupported repositories operation: {method}")),
    }
}

fn validate_platform(platform: &str) -> Result<bool, String> {
    match platform {
        "win32" => Ok(true),
        "darwin" | "linux" => Ok(false),
        other => Err(format!("unsupported repositories platform: {other}")),
    }
}

fn git_entry_path(dot_git: &Path) -> Option<GitEntryKind> {
    let meta = fs::metadata(dot_git).ok()?;
    if meta.is_dir() {
        Some(GitEntryKind::Directory)
    } else {
        Some(GitEntryKind::File)
    }
}

fn git_entry_host(folder: &str) -> Option<GitEntryKind> {
    git_entry_path(&Path::new(folder).join(".git"))
}

fn git_entry_platform(folder: &str, is_windows: bool) -> Option<GitEntryKind> {
    let dot_git = join_path(folder, ".git", is_windows);
    git_entry_path(Path::new(&dot_git))
}

fn is_directory(target: &str) -> bool {
    fs::metadata(target).is_ok_and(|meta| meta.is_dir())
}

fn path_stat_exists(target: &str) -> bool {
    fs::metadata(target).is_ok()
}

fn is_in_repository(folder: &str, is_windows: bool) -> bool {
    is_in_repository_cached(folder, is_windows, &mut HashMap::new())
}

fn is_in_repository_cached(
    folder: &str,
    is_windows: bool,
    cache: &mut HashMap<String, Option<GitEntryKind>>,
) -> bool {
    let mut current = folder.to_string();
    loop {
        let key = path_key(&current, is_windows);
        let kind = *cache
            .entry(key)
            .or_insert_with(|| git_entry_platform(&current, is_windows));
        if kind.is_some() {
            return true;
        }
        let parent = dirname_for_platform(&current, is_windows);
        if parent == current {
            return false;
        }
        current = parent;
    }
}

/// Linked worktree gitdirs always contain `commondir` and `gitdir` files; submodule gitdirs do not.
fn is_linked_worktree_git_dir(git_dir: &str, is_windows: bool) -> bool {
    path_stat_exists(&join_path(git_dir, "commondir", is_windows))
        || path_stat_exists(&join_path(git_dir, "gitdir", is_windows))
}

fn resolve_enclosing_repository(folder: &str, is_windows: bool) -> EnclosingRepository {
    let mut current = folder.to_string();
    let mut enclosing_git_dir: Option<String> = None;
    let mut in_repository = false;

    loop {
        if let Some(kind) = git_entry_platform(&current, is_windows) {
            in_repository = true;
            match kind {
                GitEntryKind::Directory => {
                    enclosing_git_dir = Some(join_path(&current, ".git", is_windows));
                }
                GitEntryKind::File => {
                    if let Some(pointer) = read_dot_git_pointer_file(&current, is_windows) {
                        enclosing_git_dir = Some(resolve_git_path(&current, &pointer, is_windows));
                    }
                }
            }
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
    if let Some(common_raw) = read_first_line(&commondir_path) {
        let common_dir = resolve_git_path(&enclosing_git_dir, &common_raw, is_windows);
        candidates.push(join_path(&common_dir, "modules", is_windows));
    }

    let mut module_roots = Vec::new();
    let mut seen = HashSet::new();
    for candidate in candidates {
        if !is_directory(&candidate) {
            continue;
        }
        let canonical = canonicalize_path(&candidate, is_windows)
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

/// True when `folder`'s `.git` file points to a submodule gitdir owned by the enclosing repository
/// (strictly under its `.git/modules/`), excluding linked worktrees and external or broken pointers.
fn is_project_submodule(folder: &str, module_roots: &[String], is_windows: bool) -> bool {
    if module_roots.is_empty() {
        return false;
    }
    let Some(pointer) = read_dot_git_pointer_file(folder, is_windows) else {
        return false;
    };
    let target = resolve_git_path(folder, &pointer, is_windows);
    let Some(canonical_target) = canonicalize_path(&target, is_windows) else {
        return false;
    };
    if !is_directory(&canonical_target) {
        return false;
    }
    if !module_roots
        .iter()
        .any(|root| is_inside(&canonical_target, root, is_windows))
    {
        return false;
    }
    if !path_stat_exists(&join_path(&canonical_target, "HEAD", is_windows)) {
        return false;
    }
    if is_linked_worktree_git_dir(&canonical_target, is_windows) {
        return false;
    }
    true
}

fn classify_folder(folder: &str, module_roots: &[String], is_windows: bool) -> FolderKind {
    match git_entry_platform(folder, is_windows) {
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
    if !name.is_ascii() {
        return false;
    }
    DEEP_IGNORED_DIRS
        .iter()
        .any(|ignored| name.eq_ignore_ascii_case(ignored))
}

/// Real child directories for shallow discovery (excludes dot folders, `node_modules`, and links).
fn child_folders(folder: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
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

/// Real child directories eligible for deep discovery (excludes dot folders, links, and artifacts).
fn deep_child_folders(folder: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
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
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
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

fn discover_shallow(req: &DiscoverShallowInput, is_windows: bool) -> DiscoverShallowOutput {
    let enclosing = resolve_enclosing_repository(&req.project_path, is_windows);
    let top = child_folders(&req.project_path);

    let mut budget = req.max_probed_folders;
    let first_len = top.len().min(budget);
    budget -= first_len;

    let mut found = Vec::new();
    let mut plain = Vec::new();
    for name in &top[..first_len] {
        let folder = join_path(&req.project_path, name, is_windows);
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
            let parent_dir = join_path(&req.project_path, name, is_windows);
            let children = child_folders(&parent_dir);
            for child in children {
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

    found.sort_by(|a, b| cmp_utf16(a, b));
    plain.truncate(req.max_watched_folders);

    DiscoverShallowOutput {
        in_repository: enclosing.in_repository,
        repositories: found,
        plain_names: plain,
    }
}

fn prepare_deep(req: &PrepareDeepInput, is_windows: bool) -> PrepareDeepOutput {
    let enclosing = resolve_enclosing_repository(&req.project_path, is_windows);
    let top = deep_child_folders(&req.project_path);
    PrepareDeepOutput {
        in_repository: enclosing.in_repository,
        module_roots: enclosing.module_roots,
        top,
    }
}

fn probe_deep_batch(req: &ProbeDeepBatchInput, is_windows: bool) -> ProbeDeepBatchOutput {
    let mut items = Vec::with_capacity(req.entries.len());
    let mut has_more_children = false;

    for entry in &req.entries {
        let Some(abs) = join_relative_segments(&req.project_path, &entry.relative, is_windows)
        else {
            items.push(DeepBatchItem {
                kind: FolderKind::Skipped,
                children: None,
            });
            continue;
        };

        let kind = classify_folder(&abs, &req.module_roots, is_windows);
        let mut children = None;
        if kind == FolderKind::Plain && entry.depth < req.max_depth {
            if req.expand_children {
                children = Some(deep_child_folders(&abs));
            } else if req.check_has_children_when_full
                && !has_more_children
                && has_any_deep_child_folder(&abs)
            {
                has_more_children = true;
            }
        }

        items.push(DeepBatchItem { kind, children });
    }

    ProbeDeepBatchOutput {
        items,
        has_more_children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-repos-test-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            let canonical = fs::canonicalize(&dir).unwrap_or(dir);
            let path = if cfg!(windows) {
                PathBuf::from(strip_windows_prefix(&canonical.to_string_lossy()))
            } else {
                canonical
            };
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn host_platform() -> &'static str {
        if cfg!(windows) {
            "win32"
        } else if cfg!(target_os = "macos") {
            "darwin"
        } else {
            "linux"
        }
    }

    fn make_repo(dir: &Path) {
        fs::create_dir_all(dir.join(".git")).expect("create .git dir");
    }

    fn make_symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
    }

    #[test]
    fn path_and_pointer_helpers_match_node_rules() {
        assert_eq!(dirname_for_platform("/a/b/c", false), "/a/b");
        assert_eq!(dirname_for_platform("/a/b/c/", false), "/a/b");
        assert_eq!(dirname_for_platform("/a", false), "/");
        assert_eq!(dirname_for_platform("/", false), "/");
        assert_eq!(dirname_for_platform("///a", false), "/");
        assert_eq!(dirname_for_platform("a/b", false), "a");
        assert_eq!(dirname_for_platform("a", false), ".");
        assert_eq!(dirname_for_platform(".", false), ".");

        assert_eq!(dirname_for_platform("C:\\a\\b\\c", true), "C:\\a\\b");
        assert_eq!(dirname_for_platform("C:\\a", true), "C:\\");
        assert_eq!(dirname_for_platform("C:\\", true), "C:\\");
        assert_eq!(dirname_for_platform("C:/a/b", true), "C:/a");
        assert_eq!(dirname_for_platform("C:a\\b", true), "C:a");
        assert_eq!(dirname_for_platform("C:", true), "C:");
        assert_eq!(
            dirname_for_platform("\\\\server\\share\\a\\b", true),
            "\\\\server\\share\\a"
        );
        assert_eq!(
            dirname_for_platform("\\\\server\\share\\a", true),
            "\\\\server\\share\\"
        );
        assert_eq!(
            dirname_for_platform("\\\\server\\share\\", true),
            "\\\\server\\share\\"
        );

        assert_eq!(
            resolve_git_path(
                "C:\\work\\super\\packages\\sub",
                "../../.git/modules/packages/sub",
                true
            ),
            "C:\\work\\super\\.git\\modules\\packages\\sub"
        );
        assert_eq!(
            resolve_git_path("C:\\work\\wt", "/c/work/super/.git/worktrees/wt", true),
            "C:\\work\\super\\.git\\worktrees\\wt"
        );
        assert_eq!(
            resolve_git_path("/work/super/packages/sub", "../../.git/modules/sub", false),
            "/work/super/.git/modules/sub"
        );

        assert_eq!(strip_windows_prefix("\\\\?\\C:\\work"), "C:\\work");
        assert_eq!(
            strip_windows_prefix("\\\\?\\UNC\\server\\share\\work"),
            "\\\\server\\share\\work"
        );

        assert!(is_inside(
            "/repo/.git/modules/sub",
            "/repo/.git/modules",
            false
        ));
        assert!(!is_inside(
            "/repo/.git/modules",
            "/repo/.git/modules",
            false
        ));
        assert!(!is_inside(
            "/repo/.git/modules-evil/sub",
            "/repo/.git/modules",
            false
        ));
        assert!(is_inside(
            "c:\\Repo\\.git\\modules\\sub",
            "C:\\repo\\.git\\modules\\",
            true
        ));
        assert!(!is_inside(
            "C:\\repo\\.git\\modules",
            "C:\\repo\\.git\\modules",
            true
        ));
        assert!(!is_inside("relative/sub", "/repo/.git/modules", false));
    }

    #[test]
    fn git_entry_and_is_in_repository_probe_real_filesystem() {
        let tmp = TempDir::new("probe");
        let repo = tmp.path.join("repo");
        let nested = repo.join("a").join("b");
        let linked = tmp.path.join("linked");
        let plain = tmp.path.join("plain");
        make_repo(&repo);
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&linked).unwrap();
        fs::write(
            linked.join(".git"),
            "gitdir: ../repo/.git/worktrees/linked\n",
        )
        .unwrap();
        fs::create_dir_all(&plain).unwrap();

        let platform = host_platform();
        assert_eq!(
            run(
                "repositories.gitEntry",
                json!({ "folder": repo.to_string_lossy() })
            )
            .unwrap(),
            json!({ "kind": "directory" })
        );
        assert_eq!(
            run(
                "repositories.gitEntry",
                json!({ "folder": linked.to_string_lossy() })
            )
            .unwrap(),
            json!({ "kind": "file" })
        );
        assert_eq!(
            run(
                "repositories.gitEntry",
                json!({ "folder": plain.to_string_lossy() })
            )
            .unwrap(),
            json!({ "kind": null })
        );

        assert_eq!(
            run(
                "repositories.gitEntries",
                json!({
                    "folders": [
                        repo.to_string_lossy(),
                        linked.to_string_lossy(),
                        plain.to_string_lossy(),
                        tmp.path.join("missing").to_string_lossy()
                    ]
                })
            )
            .unwrap(),
            json!({ "kinds": ["directory", "file", null, null] })
        );

        assert_eq!(
            run(
                "repositories.isInRepository",
                json!({ "folder": nested.to_string_lossy(), "platform": platform })
            )
            .unwrap(),
            json!({ "inRepository": true })
        );
        assert_eq!(
            run(
                "repositories.inRepositories",
                json!({
                    "folders": [
                        nested.to_string_lossy(),
                        plain.to_string_lossy(),
                        linked.to_string_lossy()
                    ],
                    "platform": platform
                })
            )
            .unwrap(),
            json!({ "results": [true, false, true] })
        );

        assert!(run("repositories.unknown", json!({})).is_err());
        assert!(
            run(
                "repositories.isInRepository",
                json!({ "folder": plain.to_string_lossy(), "platform": "freebsd" })
            )
            .is_err()
        );
    }

    #[test]
    fn discover_shallow_enforces_submodule_realpath_worktree_and_budget_rules() {
        let tmp = TempDir::new("shallow");
        let super_repo = tmp.path.join("super");
        let external = tmp.path.join("external");
        make_repo(&super_repo);
        make_repo(&external);
        fs::write(external.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();

        // Valid submodule gitdirs under `.git/modules/`.
        let mod_a = super_repo.join(".git").join("modules").join("sub-a");
        let mod_b = super_repo
            .join(".git")
            .join("modules")
            .join("packages")
            .join("sub-b");
        let mod_wt = mod_a.join("worktrees").join("sub-a-wt");
        fs::create_dir_all(&mod_a).unwrap();
        fs::write(mod_a.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(&mod_b).unwrap();
        fs::write(mod_b.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(&mod_wt).unwrap();
        fs::write(mod_wt.join("HEAD"), "ref: refs/heads/wt\n").unwrap();
        fs::write(mod_wt.join("commondir"), "../..\n").unwrap();
        fs::write(mod_wt.join("gitdir"), "../../../../sub-a-wt/.git\n").unwrap();
        // Put HEAD directly inside `.git/modules` to verify exact-root pointers are still rejected.
        fs::write(
            super_repo.join(".git").join("modules").join("HEAD"),
            "ref: refs/heads/fake\n",
        )
        .unwrap();

        // Normal repos and submodules.
        make_repo(&super_repo.join("api"));
        fs::create_dir_all(super_repo.join("sub-a")).unwrap();
        fs::write(
            super_repo.join("sub-a").join(".git"),
            "gitdir: ../.git/modules/sub-a\n",
        )
        .unwrap();
        fs::create_dir_all(super_repo.join("packages").join("sub-b")).unwrap();
        fs::write(
            super_repo.join("packages").join("sub-b").join(".git"),
            "gitdir: ../../.git/modules/packages/sub-b\n",
        )
        .unwrap();
        // Linked worktree of submodule must be skipped.
        fs::create_dir_all(super_repo.join("sub-a-wt")).unwrap();
        fs::write(
            super_repo.join("sub-a-wt").join(".git"),
            "gitdir: ../.git/modules/sub-a/worktrees/sub-a-wt\n",
        )
        .unwrap();
        // Pointer to `.git/modules` root itself and intermediate directory without HEAD must be skipped.
        fs::create_dir_all(super_repo.join("root-ptr")).unwrap();
        fs::write(
            super_repo.join("root-ptr").join(".git"),
            "gitdir: ../.git/modules\n",
        )
        .unwrap();
        fs::create_dir_all(super_repo.join("intermediate-ptr")).unwrap();
        fs::write(
            super_repo.join("intermediate-ptr").join(".git"),
            "gitdir: ../.git/modules/packages\n",
        )
        .unwrap();
        // Broken pointer, dot folder, and node_modules must be skipped.
        fs::create_dir_all(super_repo.join("broken-ptr")).unwrap();
        fs::write(
            super_repo.join("broken-ptr").join(".git"),
            "gitdir: ../.git/modules/missing\n",
        )
        .unwrap();
        make_repo(&super_repo.join(".hidden"));
        make_repo(&super_repo.join("node_modules").join("dep"));

        // Symlinked gitdir escaping `.git/modules/` must be rejected after canonicalization.
        let escape_link = super_repo.join(".git").join("modules").join("escaped");
        if make_symlink_dir(&external.join(".git"), &escape_link) {
            fs::create_dir_all(super_repo.join("escaped-sub")).unwrap();
            fs::write(
                super_repo.join("escaped-sub").join(".git"),
                "gitdir: ../.git/modules/escaped\n",
            )
            .unwrap();
        }
        let _ = make_symlink_dir(&external, &super_repo.join("symlink-repo"));

        let platform = host_platform();
        let out = run(
            "repositories.discoverShallow",
            json!({
                "projectPath": super_repo.to_string_lossy(),
                "platform": platform
            }),
        )
        .unwrap();
        assert_eq!(out["inRepository"], json!(true));
        assert_eq!(
            out["repositories"],
            json!(["api", "packages/sub-b", "sub-a"])
        );
        assert_eq!(out["plainNames"], json!(["packages"]));

        // Linked worktree superproject resolves submodules through `commondir`.
        let wt_gitdir = super_repo.join(".git").join("worktrees").join("ext-wt");
        let ext_wt = tmp.path.join("ext-wt");
        fs::create_dir_all(&wt_gitdir).unwrap();
        fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        fs::create_dir_all(ext_wt.join("sub-a")).unwrap();
        fs::write(
            ext_wt.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.to_string_lossy()),
        )
        .unwrap();
        fs::write(
            ext_wt.join("sub-a").join(".git"),
            format!("gitdir: {}\n", mod_a.to_string_lossy()),
        )
        .unwrap();
        let wt_out = run(
            "repositories.discoverShallow",
            json!({
                "projectPath": ext_wt.to_string_lossy(),
                "platform": platform
            }),
        )
        .unwrap();
        assert_eq!(wt_out["inRepository"], json!(true));
        assert_eq!(wt_out["repositories"], json!(["sub-a"]));

        // Budget caps total probed folders across levels.
        let budgeted = run(
            "repositories.discoverShallow",
            json!({
                "projectPath": super_repo.to_string_lossy(),
                "platform": platform,
                "maxProbedFolders": 1,
                "maxWatchedFolders": 1
            }),
        )
        .unwrap();
        assert_eq!(budgeted["repositories"], json!(["api"]));
    }

    #[test]
    fn deep_prepare_and_probe_batch_enforce_ignores_depth_and_full_checks() {
        let tmp = TempDir::new("deep");
        let project = tmp.path.join("workspace");
        fs::create_dir_all(&project).unwrap();

        for ignored in DEEP_IGNORED_DIRS {
            make_repo(&project.join(ignored).join("repo"));
        }
        make_repo(&project.join("Pods").join("mixed-case"));
        make_repo(&project.join("DerivedData").join("mixed-case"));
        make_repo(&project.join(".hidden").join("repo"));
        make_repo(&project.join("api"));
        make_repo(&project.join("group").join("nested").join("deep-repo"));
        fs::create_dir_all(project.join("empty-dir")).unwrap();

        let platform = host_platform();
        let prepared = run(
            "repositories.prepareDeep",
            json!({
                "projectPath": project.to_string_lossy(),
                "platform": platform
            }),
        )
        .unwrap();
        assert_eq!(prepared["inRepository"], json!(false));
        assert_eq!(prepared["moduleRoots"], json!([]));
        assert_eq!(prepared["top"], json!(["api", "empty-dir", "group"]));

        // Normal expand pass.
        let batch = run(
            "repositories.probeDeepBatch",
            json!({
                "projectPath": project.to_string_lossy(),
                "platform": platform,
                "moduleRoots": [],
                "entries": [
                    { "relative": "api", "depth": 1 },
                    { "relative": "empty-dir", "depth": 1 },
                    { "relative": "group", "depth": 1 }
                ],
                "maxDepth": 6,
                "expandChildren": true,
                "checkHasChildrenWhenFull": false
            }),
        )
        .unwrap();
        assert_eq!(
            batch,
            json!({
                "items": [
                    { "kind": "repository" },
                    { "kind": "plain", "children": [] },
                    { "kind": "plain", "children": ["nested"] }
                ],
                "hasMoreChildren": false
            })
        );

        // Full check detects remaining children when an expandable plain folder is non-empty.
        let full_with_more = run(
            "repositories.probeDeepBatch",
            json!({
                "projectPath": project.to_string_lossy(),
                "platform": platform,
                "moduleRoots": [],
                "entries": [
                    { "relative": "empty-dir", "depth": 1 },
                    { "relative": "group", "depth": 1 }
                ],
                "maxDepth": 6,
                "expandChildren": false,
                "checkHasChildrenWhenFull": true
            }),
        )
        .unwrap();
        assert_eq!(full_with_more["hasMoreChildren"], json!(true));

        // Full check reports false when no remaining expandable folder has eligible children.
        let full_without_more = run(
            "repositories.probeDeepBatch",
            json!({
                "projectPath": project.to_string_lossy(),
                "platform": platform,
                "moduleRoots": [],
                "entries": [
                    { "relative": "empty-dir", "depth": 1 }
                ],
                "maxDepth": 6,
                "expandChildren": false,
                "checkHasChildrenWhenFull": true
            }),
        )
        .unwrap();
        assert_eq!(full_without_more["hasMoreChildren"], json!(false));
    }
}
