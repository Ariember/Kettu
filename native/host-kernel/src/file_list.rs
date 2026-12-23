//! Native host-kernel operations for project file tree enumeration, UTF-16 sorting,
//! fair water-filling budget selection, and ignored-entry merging (`fileList.*`).

use crate::host_paths::{path_key, within_key};
use crate::js_text::cmp_utf16;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileList {
    paths: Vec<String>,
    folders: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    ignored: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    ignored_folders: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    partial_folders: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    external_symlinks: Option<Vec<String>>,
    truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FolderList {
    files: Vec<String>,
    folders: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    external_symlinks: Option<Vec<String>>,
    truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FsErrorPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    message: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareGitInput {
    root: String,
    platform: String,
    limit: i64,
    depth: usize,
    max_nested_depth: usize,
    max_depth: i64,
    folder_limit: i64,
    folder_scan: i64,
    byte_lengths: [usize; 5],
    #[serde(default)]
    output: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct NestedDirectory {
    prefix: String,
    has_git: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum PrepareGitResponse {
    RootError {
        error: FsErrorPayload,
    },
    #[serde(rename_all = "camelCase")]
    IgnoredAll {
        paths: Vec<String>,
        empty_candidates: Vec<String>,
        own: FolderList,
        paths_truncated: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        partial_folders: Option<Vec<String>>,
        root_truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    Ready {
        paths: Vec<String>,
        empty_candidates: Vec<String>,
        ignored: Vec<String>,
        ignored_folders: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        partial_folders: Option<Vec<String>>,
        root_truncated: bool,
        truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    NeedsNested {
        own_groups: Vec<Vec<String>>,
        nested: Vec<NestedDirectory>,
        sub_limit: usize,
        empty_candidates: Vec<String>,
        own_ignored_tagged: Vec<String>,
        own_ignored_over_limit: bool,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NestedRepoResult {
    prefix: String,
    sub: FileList,
    #[serde(default)]
    root_truncated: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizeGitInput {
    limit: i64,
    folder_limit: i64,
    own_groups: Vec<Vec<String>>,
    own_empty_folders: Vec<String>,
    own_ignored_tagged: Vec<String>,
    own_ignored_over_limit: bool,
    nested: Vec<NestedRepoResult>,
    #[serde(default)]
    include_root_truncated: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FinalizeListResult {
    list: FileList,
    root_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WalkCursor {
    top: String,
    completed_depth: usize,
    next_depth: usize,
    next_level: Vec<String>,
    dir_group_counts: Vec<(String, usize)>,
    overflow_dir_groups: Vec<String>,
    overflow_count: usize,
    active_count: usize,
    folder_count: usize,
    external_symlink_count: usize,
    truncated: bool,
    #[serde(default)]
    walk_root_truncated: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WalkDelta {
    dir_groups: Vec<(String, Vec<String>)>,
    folders: Vec<String>,
    external_symlinks: Vec<String>,
    #[serde(default)]
    partial_folders: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolvedNestedSummary {
    path_count: usize,
    truncated: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WalkStepInput {
    root: String,
    platform: String,
    limit: i64,
    nested_depth: usize,
    max_nested_depth: usize,
    max_depth: i64,
    folder_limit: i64,
    #[serde(default)]
    cursor: Option<WalkCursor>,
    #[serde(default)]
    resolved_nested: Vec<ResolvedNestedSummary>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WalkStepResponse {
    RootError {
        error: FsErrorPayload,
    },
    #[serde(rename_all = "camelCase")]
    Done {
        list: FileList,
        root_truncated: bool,
    },
    #[serde(rename_all = "camelCase")]
    Nested {
        cursor: WalkCursor,
        nested_repos: Vec<String>,
        sub_limit: usize,
        delta: WalkDelta,
    },
    #[serde(rename_all = "camelCase")]
    Finished {
        delta: WalkDelta,
        truncated: bool,
        walk_root_truncated: bool,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizeWalkInput {
    limit: i64,
    folder_limit: i64,
    deltas: Vec<WalkDelta>,
    truncated: bool,
    nested: Vec<NestedRepoResult>,
    #[serde(default)]
    walk_root_truncated: bool,
    #[serde(default)]
    include_root_truncated: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListFolderInput {
    top: String,
    real: String,
    relative: String,
    limit: i64,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ListFolderResponse {
    Ok { list: FolderList },
    FsError { error: FsErrorPayload },
}

/// Dispatches `fileList.*` operations invoked by the host kernel.
pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "fileList.prepareGit" => {
            let req: PrepareGitInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let res = prepare_git(&req)?;
            serde_json::to_value(res)
                .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        "fileList.finalizeGit" => {
            let req: FinalizeGitInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let include_root = req.include_root_truncated;
            let res = finalize_git(req);
            if include_root {
                serde_json::to_value(res)
            } else {
                serde_json::to_value(res.list)
            }
            .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        "fileList.walkStep" => {
            let req: WalkStepInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let res = walk_step(req);
            serde_json::to_value(res)
                .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        "fileList.finalizeWalk" => {
            let req: FinalizeWalkInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let include_root = req.include_root_truncated;
            let res = finalize_walk(req);
            if include_root {
                serde_json::to_value(res)
            } else {
                serde_json::to_value(res.list)
            }
            .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        "fileList.listFolder" => {
            let req: ListFolderInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let res = list_folder(&req);
            serde_json::to_value(res)
                .map_err(|err| format!("failed to serialize {method} output: {err}"))
        }
        _ => Err(format!("unknown fileList operation: {method}")),
    }
}

fn clamp_non_negative_usize(value: i64) -> usize {
    if value <= 0 {
        0
    } else {
        usize::try_from(value).unwrap_or(usize::MAX)
    }
}

fn is_skipped_dir(name: &str) -> bool {
    name == ".git" || name == "node_modules"
}

fn sorted_unique(mut items: Vec<String>) -> Vec<String> {
    items.sort_by(|a, b| cmp_utf16(a, b));
    items.dedup();
    items
}

fn path_depth(relative: &str) -> usize {
    relative.as_bytes().iter().filter(|&&b| b == b'/').count()
}

fn by_depth_then_utf16(a: &str, b: &str) -> Ordering {
    path_depth(a)
        .cmp(&path_depth(b))
        .then_with(|| cmp_utf16(a, b))
}

fn top_segment(relative: &str) -> &str {
    relative.find('/').map_or("", |slash| &relative[..slash])
}

fn directory_group_key(directory: &str) -> &str {
    if directory.is_empty() {
        ""
    } else {
        directory
            .find('/')
            .map_or(directory, |slash| &directory[..slash])
    }
}

fn group_by_top_segment(paths: &[String]) -> Vec<Vec<String>> {
    let mut buckets: HashMap<&str, Vec<String>> = HashMap::new();
    for file in paths {
        buckets
            .entry(top_segment(file))
            .or_default()
            .push(file.clone());
    }
    let mut pairs: Vec<(&str, Vec<String>)> = buckets.into_iter().collect();
    pairs.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));
    pairs.into_iter().map(|(_, group)| group).collect()
}

fn current_cap(limit: usize, overflow_count: usize) -> usize {
    limit.div_ceil(overflow_count + 1) + 1
}

struct FairSelection {
    paths: Vec<String>,
    dropped: Vec<String>,
    truncated: bool,
}

/// Picks up to `limit` paths across groups with water-filling fairness: smaller groups keep all
/// paths while oversized groups share the remaining budget equally, keeping shallowest paths first
/// inside each group. Returns paths sorted by JS UTF-16 code units alongside any dropped paths.
fn select_fair_paths(groups: Vec<Vec<String>>, limit: usize) -> FairSelection {
    let mut non_empty: Vec<Vec<String>> = Vec::new();
    let mut raw_total = 0usize;
    for group in groups {
        if group.is_empty() {
            continue;
        }
        let unique = sorted_unique(group);
        raw_total += unique.len();
        non_empty.push(unique);
    }
    if raw_total == 0 {
        return FairSelection {
            paths: Vec::new(),
            dropped: Vec::new(),
            truncated: false,
        };
    }
    if raw_total <= limit {
        let mut merged = Vec::with_capacity(raw_total);
        for group in non_empty {
            merged.extend(group);
        }
        return FairSelection {
            paths: sorted_unique(merged),
            dropped: Vec::new(),
            truncated: false,
        };
    }
    if limit == 0 {
        let mut merged = Vec::with_capacity(raw_total);
        for group in non_empty {
            merged.extend(group);
        }
        return FairSelection {
            paths: Vec::new(),
            dropped: sorted_unique(merged),
            truncated: true,
        };
    }

    let mut seen: HashSet<String> = HashSet::with_capacity(raw_total);
    let mut deduped: Vec<Vec<String>> = Vec::with_capacity(non_empty.len());
    let mut unique_total = 0usize;
    for group in non_empty {
        let mut clean = Vec::with_capacity(group.len());
        for file in group {
            if seen.insert(file.clone()) {
                clean.push(file);
            }
        }
        if !clean.is_empty() {
            unique_total += clean.len();
            deduped.push(clean);
        }
    }
    if unique_total <= limit {
        let mut merged = Vec::with_capacity(unique_total);
        for group in deduped {
            merged.extend(group);
        }
        return FairSelection {
            paths: sorted_unique(merged),
            dropped: Vec::new(),
            truncated: false,
        };
    }

    deduped.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| cmp_utf16(&a[0], &b[0])));

    let mut quotas = vec![0usize; deduped.len()];
    let mut remaining_budget = limit;
    let mut remaining_groups = deduped.len();
    for (i, group) in deduped.iter().enumerate() {
        let fair_share = remaining_budget / remaining_groups;
        if group.len() <= fair_share {
            quotas[i] = group.len();
            remaining_budget -= group.len();
            remaining_groups -= 1;
            continue;
        }
        let base = remaining_budget / remaining_groups;
        let extra = remaining_budget % remaining_groups;
        let mut rest: Vec<usize> = (i..deduped.len()).collect();
        rest.sort_by(|&a, &b| cmp_utf16(&deduped[a][0], &deduped[b][0]));
        for (j, idx) in rest.into_iter().enumerate() {
            quotas[idx] = base + usize::from(j < extra);
        }
        break;
    }

    let mut picked = Vec::with_capacity(limit);
    let mut dropped = Vec::with_capacity(unique_total.saturating_sub(limit));
    for (mut group, quota) in deduped.into_iter().zip(quotas) {
        if quota == 0 {
            dropped.extend(group);
            continue;
        }
        if quota >= group.len() {
            picked.extend(group);
        } else {
            group.select_nth_unstable_by(quota, |a, b| by_depth_then_utf16(a, b));
            let rest = group.split_off(quota);
            picked.extend(group);
            dropped.extend(rest);
        }
    }
    FairSelection {
        paths: sorted_unique(picked),
        dropped,
        truncated: true,
    }
}

fn folder_of(relative: &str) -> &str {
    relative.rfind('/').map_or("", |slash| &relative[..slash])
}

fn has_ancestor_folder(folder: &str, set: &HashSet<String>) -> bool {
    let mut cur = folder_of(folder);
    while !cur.is_empty() {
        if set.contains(cur) {
            return true;
        }
        cur = folder_of(cur);
    }
    false
}

fn first_missing_folder_prefix<'a>(folder: &'a str, known_folders: &HashSet<String>) -> &'a str {
    for (idx, b) in folder.bytes().enumerate() {
        if b == b'/' && idx > 0 {
            let prefix = &folder[..idx];
            if !known_folders.contains(prefix) {
                return prefix;
            }
        }
    }
    folder
}

fn outermost_folders(candidates: HashSet<String>) -> HashSet<String> {
    let mut ordered: Vec<String> = candidates.into_iter().collect();
    ordered.sort_by(|a, b| by_depth_then_utf16(a, b));
    let mut minimal = HashSet::with_capacity(ordered.len());
    for folder in ordered {
        if !has_ancestor_folder(&folder, &minimal) {
            minimal.insert(folder);
        }
    }
    minimal
}

struct PartialFoldersResult {
    partial_folders: Vec<String>,
    root_truncated: bool,
}

/// Resolves the outermost folders whose contents were dropped or left unread during a truncated
/// listing, bounded to `limit` by collapsing deepest folders into their parent when needed.
fn collect_partial_folders(
    kept_paths: &[String],
    kept_folders: &[String],
    dropped_paths: &[String],
    extra_partial: &[String],
    limit: usize,
) -> PartialFoldersResult {
    if dropped_paths.is_empty() && extra_partial.is_empty() {
        return PartialFoldersResult {
            partial_folders: Vec::new(),
            root_truncated: false,
        };
    }

    let mut kept_known_folders = HashSet::new();
    let mut add_ancestors = |folder: &str| {
        let mut cur = folder;
        while !cur.is_empty() && kept_known_folders.insert(cur.to_string()) {
            cur = folder_of(cur);
        }
    };
    for file in kept_paths {
        add_ancestors(folder_of(file));
    }
    for folder in kept_folders {
        add_ancestors(folder);
    }

    let mut candidates = HashSet::new();
    let mut root_truncated = false;
    for file in dropped_paths {
        let parent = folder_of(file);
        if parent.is_empty() {
            root_truncated = true;
            continue;
        }
        candidates.insert(first_missing_folder_prefix(parent, &kept_known_folders).to_string());
    }
    for folder in extra_partial {
        if folder.is_empty() {
            root_truncated = true;
            continue;
        }
        candidates.insert(first_missing_folder_prefix(folder, &kept_known_folders).to_string());
    }
    if candidates.is_empty() {
        return PartialFoldersResult {
            partial_folders: Vec::new(),
            root_truncated,
        };
    }
    if limit == 0 {
        return PartialFoldersResult {
            partial_folders: Vec::new(),
            root_truncated: true,
        };
    }

    let mut minimal = outermost_folders(candidates);
    while minimal.len() > limit {
        let max_depth = minimal
            .iter()
            .map(String::as_str)
            .map(path_depth)
            .max()
            .unwrap_or(0);
        if max_depth == 0 {
            root_truncated = true;
            let mut sorted: Vec<String> = minimal.into_iter().collect();
            sorted.sort_by(|a, b| cmp_utf16(a, b));
            sorted.truncate(limit);
            return PartialFoldersResult {
                partial_folders: sorted,
                root_truncated,
            };
        }
        let mut next = HashSet::with_capacity(minimal.len());
        for folder in minimal {
            if path_depth(&folder) == max_depth {
                let parent = folder_of(&folder);
                if !parent.is_empty() {
                    next.insert(parent.to_string());
                } else {
                    root_truncated = true;
                }
            } else {
                next.insert(folder);
            }
        }
        minimal = outermost_folders(next);
    }
    let mut sorted: Vec<String> = minimal.into_iter().collect();
    sorted.sort_by(|a, b| cmp_utf16(a, b));
    PartialFoldersResult {
        partial_folders: sorted,
        root_truncated,
    }
}

struct IgnoredResult {
    files: Vec<String>,
    folders: Vec<String>,
    truncated: bool,
}

fn ignored_entries_tagged(output: &str, limit: usize) -> (Vec<String>, bool) {
    let entries = sorted_unique(
        output
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(str::to_string)
            .collect(),
    );
    let mut tagged = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let is_folder = entry.ends_with('/');
        if is_folder
            && entries
                .get(i + 1)
                .is_some_and(|next| next.starts_with(entry.as_str()))
        {
            continue;
        }
        if tagged.len() >= limit {
            return (tagged, true);
        }
        tagged.push(entry.clone());
    }
    (tagged, false)
}

fn ignored_entries(output: &str, limit: usize) -> IgnoredResult {
    let (tagged, truncated) = ignored_entries_tagged(output, limit);
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for entry in tagged {
        if let Some(folder) = entry.strip_suffix('/') {
            folders.push(folder.to_string());
        } else {
            files.push(entry);
        }
    }
    IgnoredResult {
        files,
        folders,
        truncated,
    }
}

fn merge_ignored(
    own_files: &[String],
    own_folders: &[String],
    nested_files: &[String],
    nested_folders: &[String],
    limit: usize,
) -> IgnoredResult {
    let mut raw = Vec::with_capacity(
        own_files.len() + own_folders.len() + nested_files.len() + nested_folders.len(),
    );
    raw.extend(own_files.iter().cloned());
    raw.extend(nested_files.iter().cloned());
    raw.extend(own_folders.iter().map(|folder| format!("{folder}/")));
    raw.extend(nested_folders.iter().map(|folder| format!("{folder}/")));
    let tagged = sorted_unique(raw);

    let mut files = Vec::new();
    let mut folders = Vec::new();
    for entry in tagged {
        if files.len() + folders.len() >= limit {
            return IgnoredResult {
                files,
                folders,
                truncated: true,
            };
        }
        if let Some(folder) = entry.strip_suffix('/') {
            folders.push(folder.to_string());
        } else {
            files.push(entry);
        }
    }
    IgnoredResult {
        files,
        folders,
        truncated: false,
    }
}

fn holds_listed(paths: &[String], prefix: &str) -> bool {
    let idx = paths.partition_point(|path| cmp_utf16(path, prefix) == Ordering::Less);
    paths.get(idx).is_some_and(|path| path.starts_with(prefix))
}

fn folders_without<'a>(gone: &'a str, own_paths: &[String]) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in gone.split('\0') {
        let mut slash_opt = path.find('/');
        while let Some(slash) = slash_opt {
            if slash == 0 {
                break;
            }
            let folder = &path[..=slash];
            if holds_listed(own_paths, folder) {
                slash_opt = path[slash + 1..].find('/').map(|rel| slash + 1 + rel);
                continue;
            }
            if seen.insert(folder) {
                out.push(folder);
            }
            break;
        }
    }
    out
}

fn io_error_code(err: &io::Error) -> Option<&'static str> {
    #[cfg(unix)]
    if let Some(raw) = err.raw_os_error() {
        match raw {
            libc::ENOENT => return Some("ENOENT"),
            libc::ENOTDIR => return Some("ENOTDIR"),
            libc::EACCES => return Some("EACCES"),
            libc::EPERM => return Some("EPERM"),
            libc::ELOOP => return Some("ELOOP"),
            libc::ENAMETOOLONG => return Some("ENAMETOOLONG"),
            libc::EIO => return Some("EIO"),
            libc::EMFILE => return Some("EMFILE"),
            libc::ENFILE => return Some("ENFILE"),
            _ => {}
        }
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        match raw as u32 {
            2 | 3 | 123 => return Some("ENOENT"),
            267 => return Some("ENOTDIR"),
            5 => return Some("EACCES"),
            1921 => return Some("ELOOP"),
            206 => return Some("ENAMETOOLONG"),
            _ => {}
        }
    }
    match err.kind() {
        io::ErrorKind::NotFound => Some("ENOENT"),
        io::ErrorKind::NotADirectory => Some("ENOTDIR"),
        io::ErrorKind::PermissionDenied => Some("EACCES"),
        _ => None,
    }
}

fn fs_error_payload(err: &io::Error) -> FsErrorPayload {
    FsErrorPayload {
        code: io_error_code(err).map(str::to_string),
        message: err.to_string(),
    }
}

/// Classifies reparse points on Windows (including NTFS directory junctions) as symlinks so
/// directory traversal never mistakes an external junction for a plain subdirectory.
fn is_symlink_entry(ft: &fs::FileType) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        ft.is_symlink()
    }
}

// A deleted tracked file may have been replaced by a link to a different
// project. Check every component before scanning a Git-supplied directory.
fn git_directory(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for name in relative.split('/') {
        if matches!(name, "" | "." | "..") || (cfg!(windows) && name.contains(['\\', ':'])) {
            return None;
        }
        path.push(name);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_dir() || is_symlink_entry(&meta.file_type()) {
            return None;
        }
    }
    Some(path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    File,
    Folder,
    ExternalFolder,
}

fn link_kind(top_key: &str, link_path: &Path, windows: bool) -> Option<LinkKind> {
    let info = fs::metadata(link_path).ok()?;
    if info.is_file() {
        return Some(LinkKind::File);
    }
    if !info.is_dir() {
        return None;
    }
    let target = fs::canonicalize(link_path).ok()?;
    let target_key = path_key(&target.to_string_lossy(), windows);
    if within_key(top_key, &target_key, windows) {
        Some(LinkKind::Folder)
    } else {
        Some(LinkKind::ExternalFolder)
    }
}

struct DirSnapshot {
    total_entries: usize,
    has_git: bool,
    entries: Vec<(String, fs::FileType)>,
}

fn read_dir_snapshot(dir_path: &Path) -> io::Result<DirSnapshot> {
    let read_dir = fs::read_dir(dir_path)?;
    let mut total_entries = 0usize;
    let mut has_git = false;
    let mut entries = Vec::new();
    for entry_res in read_dir {
        let Ok(entry) = entry_res else {
            continue;
        };
        total_entries += 1;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            has_git = true;
        }
        if let Ok(ft) = entry.file_type() {
            entries.push((name, ft));
        }
    }
    Ok(DirSnapshot {
        total_entries,
        has_git,
        entries,
    })
}

fn scan_empty_folders(
    root: &Path,
    candidates: &[&str],
    max_depth: i64,
    folder_limit: usize,
    folder_scan: i64,
) -> Vec<String> {
    struct State {
        found: Vec<String>,
        budget: i64,
        max_depth: i64,
        folder_limit: usize,
    }

    impl State {
        fn full(&self) -> bool {
            self.budget <= 0 || self.found.len() >= self.folder_limit
        }

        fn scan(&mut self, dir_path: &Path, folder: &str, depth: usize) {
            let Ok(mut snapshot) = read_dir_snapshot(dir_path) else {
                return;
            };
            self.budget -= snapshot.total_entries as i64;
            if snapshot.total_entries == 0 {
                self.found.push(folder.to_string());
                return;
            }
            if (depth as i64) >= self.max_depth || snapshot.has_git {
                return;
            }
            snapshot.entries.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));
            for (name, ft) in snapshot.entries {
                if self.full() {
                    return;
                }
                if !is_symlink_entry(&ft) && ft.is_dir() && !is_skipped_dir(&name) {
                    let child_folder = format!("{folder}/{name}");
                    let child_path = dir_path.join(&name);
                    self.scan(&child_path, &child_folder, depth + 1);
                }
            }
        }
    }

    let mut state = State {
        found: Vec::new(),
        budget: folder_scan,
        max_depth,
        folder_limit,
    };
    let ordered_candidates = sorted_unique(
        candidates
            .iter()
            .filter_map(|candidate| {
                candidate
                    .strip_suffix('/')
                    .filter(|folder| !folder.is_empty())
                    .map(str::to_string)
            })
            .collect(),
    );
    for folder in &ordered_candidates {
        if state.full() {
            break;
        }
        let Some(dir_path) = git_directory(root, folder) else {
            continue;
        };
        let depth = path_depth(folder) + 1;
        state.scan(&dir_path, folder, depth);
    }
    sorted_unique(state.found)
}

fn list_folder_dir(
    top_key: &str,
    real: &Path,
    relative: &str,
    limit: usize,
    windows: bool,
) -> Result<FolderList, FsErrorPayload> {
    let mut snapshot = read_dir_snapshot(real).map_err(|err| fs_error_payload(&err))?;
    snapshot.entries.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));

    let mut files = Vec::new();
    let mut folders = Vec::new();
    let mut external_symlinks = Vec::new();

    for (name, ft) in snapshot.entries {
        if name == ".git" {
            continue;
        }
        let kind = if is_symlink_entry(&ft) {
            link_kind(top_key, &real.join(&name), windows)
        } else if ft.is_dir() {
            Some(LinkKind::Folder)
        } else if ft.is_file() {
            Some(LinkKind::File)
        } else {
            None
        };
        let Some(kind) = kind else {
            continue;
        };
        if files.len() + folders.len() + external_symlinks.len() >= limit {
            return Ok(FolderList {
                files,
                folders,
                external_symlinks: (!external_symlinks.is_empty()).then_some(external_symlinks),
                truncated: true,
            });
        }
        let entry_path = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        match kind {
            LinkKind::Folder => folders.push(entry_path),
            LinkKind::ExternalFolder => external_symlinks.push(entry_path),
            LinkKind::File => files.push(entry_path),
        }
    }

    Ok(FolderList {
        files,
        folders,
        external_symlinks: (!external_symlinks.is_empty()).then_some(external_symlinks),
        truncated: false,
    })
}

fn list_folder(req: &ListFolderInput) -> ListFolderResponse {
    let windows = req.platform == "win32";
    let top_key = path_key(&req.top, windows);
    let limit = clamp_non_negative_usize(req.limit);
    match list_folder_dir(
        &top_key,
        Path::new(&req.real),
        &req.relative,
        limit,
        windows,
    ) {
        Ok(list) => ListFolderResponse::Ok { list },
        Err(error) => ListFolderResponse::FsError { error },
    }
}

fn slice_part<'a>(output: &'a str, offset: &mut usize, len: usize) -> Result<&'a str, String> {
    let end = offset
        .checked_add(len)
        .ok_or_else(|| "byteLengths overflow".to_string())?;
    if end > output.len() || !output.is_char_boundary(*offset) || !output.is_char_boundary(end) {
        return Err("invalid byteLengths slice bounds".to_string());
    }
    let slice = &output[*offset..end];
    *offset = end;
    Ok(slice)
}

fn prepare_git(req: &PrepareGitInput) -> Result<PrepareGitResponse, String> {
    let mut offset = 0usize;
    let cached = slice_part(&req.output, &mut offset, req.byte_lengths[0])?;
    let extra = slice_part(&req.output, &mut offset, req.byte_lengths[1])?;
    let gone = slice_part(&req.output, &mut offset, req.byte_lengths[2])?;
    let folders = slice_part(&req.output, &mut offset, req.byte_lengths[3])?;
    let ignored = slice_part(&req.output, &mut offset, req.byte_lengths[4])?;
    if offset != req.output.len() {
        return Err("byteLengths do not cover output".to_string());
    }

    let limit = clamp_non_negative_usize(req.limit);
    let folder_limit = clamp_non_negative_usize(req.folder_limit);
    let windows = req.platform == "win32";

    let missing: HashSet<&str> = gone.split('\0').collect();
    let mut raw_files: Vec<String> = Vec::new();
    let mut nested_raw: Vec<String> = Vec::new();

    for entry in cached.split('\0') {
        if entry.is_empty() {
            continue;
        }
        let Some(tab) = entry.find('\t') else {
            continue;
        };
        if tab == 0 {
            continue;
        }
        let file_path = &entry[tab + 1..];
        if file_path.is_empty() || missing.contains(file_path) {
            continue;
        }
        if entry.starts_with("160000 ") {
            if file_path != "." && !file_path.split('/').any(|segment| segment == "..") {
                nested_raw.push(file_path.to_string());
            }
            continue;
        }
        raw_files.push(file_path.to_string());
    }

    for entry in extra.split('\0') {
        if entry.is_empty() {
            continue;
        }
        if let Some(prefix) = entry.strip_suffix('/') {
            if !prefix.is_empty()
                && prefix != "."
                && !prefix.split('/').any(|segment| segment == "..")
            {
                nested_raw.push(prefix.to_string());
            }
            continue;
        }
        if !missing.contains(entry) {
            raw_files.push(entry.to_string());
        }
    }

    let own_paths = sorted_unique(raw_files);
    let nested = sorted_unique(nested_raw);

    let emptied = folders_without(gone, &own_paths);
    let mut empty_inputs: Vec<&str> = folders.split('\0').collect();
    empty_inputs.extend(emptied);
    let empty_candidates = scan_empty_folders(
        Path::new(&req.root),
        &empty_inputs,
        req.max_depth,
        folder_limit,
        req.folder_scan,
    );

    if req.depth == 0 && ignored.split('\0').any(|entry| entry == "./") {
        let paths_truncated = own_paths.len() > limit;
        let (kept, dropped) = if paths_truncated {
            (own_paths[..limit].to_vec(), own_paths[limit..].to_vec())
        } else {
            (own_paths, Vec::new())
        };
        let top = match fs::canonicalize(&req.root) {
            Ok(path) => path,
            Err(err) => {
                return Ok(PrepareGitResponse::RootError {
                    error: fs_error_payload(&err),
                });
            }
        };
        let top_key = path_key(&top.to_string_lossy(), windows);
        let own = match list_folder_dir(&top_key, &top, "", limit, windows) {
            Ok(list) => list,
            Err(error) => return Ok(PrepareGitResponse::RootError { error }),
        };
        let partial =
            collect_partial_folders(&kept, &empty_candidates, &dropped, &[], folder_limit);
        let root_truncated = partial.root_truncated || own.truncated;
        return Ok(PrepareGitResponse::IgnoredAll {
            paths: kept,
            empty_candidates,
            own,
            paths_truncated,
            partial_folders: (!partial.partial_folders.is_empty())
                .then_some(partial.partial_folders),
            root_truncated,
        });
    }

    if nested.is_empty() || req.depth >= req.max_nested_depth {
        let own_over_limit = own_paths.len() > limit;
        let nested_truncated = !nested.is_empty() && own_over_limit;
        let extra_partial = if nested_truncated { nested } else { Vec::new() };
        let selected = if own_over_limit {
            select_fair_paths(group_by_top_segment(&own_paths), limit)
        } else {
            FairSelection {
                paths: own_paths,
                dropped: Vec::new(),
                truncated: false,
            }
        };
        let partial = collect_partial_folders(
            &selected.paths,
            &empty_candidates,
            &selected.dropped,
            &extra_partial,
            folder_limit,
        );
        let ignored_budget = limit.saturating_sub(selected.paths.len());
        let own_ignored = ignored_entries(ignored, ignored_budget);
        return Ok(PrepareGitResponse::Ready {
            paths: selected.paths,
            empty_candidates,
            ignored: own_ignored.files,
            ignored_folders: own_ignored.folders,
            partial_folders: (!partial.partial_folders.is_empty())
                .then_some(partial.partial_folders),
            root_truncated: partial.root_truncated,
            truncated: selected.truncated || nested_truncated || own_ignored.truncated,
        });
    }

    let own_groups = group_by_top_segment(&own_paths);
    let own_overflow_count = own_groups
        .iter()
        .filter(|group| group.len() > limit)
        .count();
    let sub_limit = limit.min(current_cap(limit, own_overflow_count));
    let (own_ignored_tagged, own_ignored_over_limit) = ignored_entries_tagged(ignored, limit);

    let nested = nested
        .into_iter()
        .filter_map(|prefix| {
            let dir = git_directory(Path::new(&req.root), &prefix)?;
            let has_git = fs::symlink_metadata(dir.join(".git")).is_ok();
            Some(NestedDirectory { prefix, has_git })
        })
        .collect();
    Ok(PrepareGitResponse::NeedsNested {
        own_groups,
        nested,
        sub_limit,
        empty_candidates,
        own_ignored_tagged,
        own_ignored_over_limit,
    })
}

fn finalize_git(req: FinalizeGitInput) -> FinalizeListResult {
    let limit = clamp_non_negative_usize(req.limit);
    let folder_limit = clamp_non_negative_usize(req.folder_limit);

    let mut all_groups = req.own_groups;
    let mut nested_folders: Vec<String> = Vec::new();
    let mut nested_ignored_files: Vec<String> = Vec::new();
    let mut nested_ignored_folders: Vec<String> = Vec::new();
    let mut nested_partial_folders: Vec<String> = Vec::new();
    let mut nested_external_symlinks: Vec<String> = Vec::new();
    let mut nested_truncated = false;

    for item in req.nested {
        let prefix = item.prefix;
        let sub = item.sub;
        let sub_root_truncated = item.root_truncated;
        let has_paths = !sub.paths.is_empty();
        let has_folders = !sub.folders.is_empty();
        let has_ignored = sub.ignored.as_ref().is_some_and(|v| !v.is_empty());
        let has_ignored_folders = sub.ignored_folders.as_ref().is_some_and(|v| !v.is_empty());
        let has_partial_folders = sub.partial_folders.as_ref().is_some_and(|v| !v.is_empty());
        let has_ext_symlinks = sub
            .external_symlinks
            .as_ref()
            .is_some_and(|v| !v.is_empty());

        if has_paths {
            all_groups.push(
                sub.paths
                    .into_iter()
                    .map(|entry| format!("{prefix}/{entry}"))
                    .collect(),
            );
        }
        for f in sub.folders {
            nested_folders.push(format!("{prefix}/{f}"));
        }
        if let Some(ignored) = sub.ignored {
            for p in ignored {
                nested_ignored_files.push(format!("{prefix}/{p}"));
            }
        }
        if let Some(ignored_folders) = sub.ignored_folders {
            for f in ignored_folders {
                nested_ignored_folders.push(format!("{prefix}/{f}"));
            }
        }
        if sub_root_truncated {
            nested_partial_folders.push(prefix.clone());
        } else if let Some(partial) = sub.partial_folders {
            for f in partial {
                nested_partial_folders.push(format!("{prefix}/{f}"));
            }
        }
        if let Some(links) = sub.external_symlinks {
            for link in links {
                nested_external_symlinks.push(format!("{prefix}/{link}"));
            }
        }
        if !has_paths
            && !has_folders
            && !has_ignored
            && !has_ignored_folders
            && !has_partial_folders
            && !has_ext_symlinks
            && !sub_root_truncated
        {
            nested_folders.push(prefix);
        }
        if sub.truncated {
            nested_truncated = true;
        }
    }

    let selected = select_fair_paths(all_groups, limit);
    let truncated_paths = selected.truncated || nested_truncated;
    let kept = selected.paths;

    let all_folders = if !nested_folders.is_empty() {
        let mut merged = req.own_empty_folders;
        merged.extend(nested_folders);
        let mut sorted = sorted_unique(merged);
        sorted.truncate(folder_limit);
        sorted
    } else {
        req.own_empty_folders
    };

    let partial = collect_partial_folders(
        &kept,
        &all_folders,
        &selected.dropped,
        &nested_partial_folders,
        folder_limit,
    );
    let partial_folders = (!partial.partial_folders.is_empty()).then_some(partial.partial_folders);

    let all_external_symlinks = if !nested_external_symlinks.is_empty() {
        let mut sorted = sorted_unique(nested_external_symlinks);
        sorted.truncate(folder_limit);
        (!sorted.is_empty()).then_some(sorted)
    } else {
        None
    };

    let ignored_budget = limit.saturating_sub(kept.len());
    let own_ignored_truncated =
        req.own_ignored_over_limit || req.own_ignored_tagged.len() > ignored_budget;
    let take_own = req.own_ignored_tagged.len().min(ignored_budget);
    let mut own_ignored_files = Vec::new();
    let mut own_ignored_folders = Vec::new();
    for entry in req.own_ignored_tagged.into_iter().take(take_own) {
        if let Some(folder) = entry.strip_suffix('/') {
            own_ignored_folders.push(folder.to_string());
        } else {
            own_ignored_files.push(entry);
        }
    }

    if nested_ignored_files.is_empty() && nested_ignored_folders.is_empty() {
        return FinalizeListResult {
            list: FileList {
                paths: kept,
                folders: all_folders,
                ignored: Some(own_ignored_files),
                ignored_folders: Some(own_ignored_folders),
                partial_folders,
                external_symlinks: all_external_symlinks,
                truncated: truncated_paths || own_ignored_truncated,
            },
            root_truncated: partial.root_truncated,
        };
    }

    let merged_ignored = merge_ignored(
        &own_ignored_files,
        &own_ignored_folders,
        &nested_ignored_files,
        &nested_ignored_folders,
        ignored_budget,
    );
    FinalizeListResult {
        list: FileList {
            paths: kept,
            folders: all_folders,
            ignored: Some(merged_ignored.files),
            ignored_folders: Some(merged_ignored.folders),
            partial_folders,
            external_symlinks: all_external_symlinks,
            truncated: truncated_paths || own_ignored_truncated || merged_ignored.truncated,
        },
        root_truncated: partial.root_truncated,
    }
}

struct WalkState {
    top_path: PathBuf,
    top_str: String,
    depth: usize,
    level: Vec<String>,
    dir_group_counts: HashMap<String, usize>,
    overflow_dir_groups: HashSet<String>,
    overflow_count: usize,
    active_count: usize,
    folder_count: usize,
    external_symlink_count: usize,
    truncated: bool,
    walk_root_truncated: bool,
}

impl WalkState {
    fn mark_dir_overflow(&mut self, group_key: &str) {
        if !self.overflow_dir_groups.insert(group_key.to_string()) {
            return;
        }
        self.truncated = true;
        if let Some(&existing) = self.dir_group_counts.get(group_key) {
            self.active_count = self.active_count.saturating_sub(existing);
        }
        self.overflow_count += 1;
    }
}

fn into_walk_delta(
    order: Vec<String>,
    mut map: HashMap<String, Vec<String>>,
    folders: Vec<String>,
    external_symlinks: Vec<String>,
    partial_folders: Vec<String>,
) -> WalkDelta {
    let mut dir_groups = Vec::with_capacity(order.len());
    for key in order {
        if let Some(paths) = map.remove(&key) {
            dir_groups.push((key, paths));
        }
    }
    WalkDelta {
        dir_groups,
        folders,
        external_symlinks,
        partial_folders,
    }
}

fn walk_step(req: WalkStepInput) -> WalkStepResponse {
    let limit = clamp_non_negative_usize(req.limit);
    let folder_limit = clamp_non_negative_usize(req.folder_limit);
    let windows = req.platform == "win32";

    let is_resume = req.cursor.is_some();
    let mut state = if let Some(cursor) = req.cursor {
        let mut counts = HashMap::with_capacity(cursor.dir_group_counts.len());
        for (key, count) in cursor.dir_group_counts {
            counts.insert(key, count);
        }
        let overflow_set: HashSet<String> = cursor.overflow_dir_groups.into_iter().collect();
        let mut ov_count = cursor.overflow_count;
        let mut act_count = cursor.active_count;
        let mut trunc = cursor.truncated;

        for item in &req.resolved_nested {
            if item.path_count > 0 {
                if item.truncated || item.path_count >= current_cap(limit, ov_count) {
                    ov_count += 1;
                } else {
                    act_count += item.path_count;
                }
            }
        }

        if cursor.completed_depth >= 1 && act_count > limit {
            let mut delta = WalkDelta::default();
            if !cursor.next_level.is_empty() {
                trunc = true;
                delta.partial_folders = cursor.next_level;
            }
            return WalkStepResponse::Finished {
                delta,
                truncated: trunc,
                walk_root_truncated: cursor.walk_root_truncated,
            };
        }

        let top_path = PathBuf::from(&cursor.top);
        WalkState {
            top_path,
            top_str: cursor.top,
            depth: cursor.next_depth,
            level: cursor.next_level,
            dir_group_counts: counts,
            overflow_dir_groups: overflow_set,
            overflow_count: ov_count,
            active_count: act_count,
            folder_count: cursor.folder_count,
            external_symlink_count: cursor.external_symlink_count,
            truncated: trunc,
            walk_root_truncated: cursor.walk_root_truncated,
        }
    } else {
        let top_path = match fs::canonicalize(&req.root) {
            Ok(path) => path,
            Err(err) => {
                return WalkStepResponse::RootError {
                    error: fs_error_payload(&err),
                };
            }
        };
        let top_str = top_path.to_string_lossy().into_owned();
        WalkState {
            top_path,
            top_str,
            depth: 0,
            level: vec![String::new()],
            dir_group_counts: HashMap::new(),
            overflow_dir_groups: HashSet::new(),
            overflow_count: 0,
            active_count: 0,
            folder_count: 0,
            external_symlink_count: 0,
            truncated: false,
            walk_root_truncated: false,
        }
    };

    let top_key = path_key(&state.top_str, windows);
    let mut delta_dir_order: Vec<String> = Vec::new();
    let mut delta_dir_groups: HashMap<String, Vec<String>> = HashMap::new();
    let mut delta_folders: Vec<String> = Vec::new();
    let mut delta_external_symlinks: Vec<String> = Vec::new();
    let mut delta_partial_folders: Vec<String> = Vec::new();

    while !state.level.is_empty() && (state.depth as i64) <= req.max_depth {
        state.level.sort_by(|a, b| cmp_utf16(a, b));
        let current_level = std::mem::take(&mut state.level);
        let mut next: Vec<String> = Vec::new();
        let mut level_nested_repos: Vec<String> = Vec::new();

        for directory in &current_level {
            let group_key = directory_group_key(directory);
            if !directory.is_empty() {
                if state.overflow_dir_groups.contains(group_key) {
                    delta_partial_folders.push(directory.clone());
                    continue;
                }
                let existing = state.dir_group_counts.get(group_key).copied().unwrap_or(0);
                if existing >= current_cap(limit, state.overflow_count) {
                    state.mark_dir_overflow(group_key);
                    delta_partial_folders.push(directory.clone());
                    continue;
                }
            }

            let dir_path = state.top_path.join(directory);
            let mut snapshot = match read_dir_snapshot(&dir_path) {
                Ok(snap) => snap,
                Err(err) => {
                    // Only the project folder itself must be readable.
                    if directory.is_empty() {
                        return WalkStepResponse::RootError {
                            error: fs_error_payload(&err),
                        };
                    }
                    continue;
                }
            };

            if snapshot.total_entries == 0 && !directory.is_empty() {
                if state.folder_count < folder_limit {
                    delta_folders.push(directory.clone());
                    state.folder_count += 1;
                }
                continue;
            }

            if !directory.is_empty() && req.nested_depth < req.max_nested_depth && snapshot.has_git
            {
                level_nested_repos.push(directory.clone());
                continue;
            }

            snapshot.entries.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));
            let cap = current_cap(limit, state.overflow_count);

            for (name, ft) in snapshot.entries {
                let relative = if directory.is_empty() {
                    name.clone()
                } else {
                    format!("{directory}/{name}")
                };

                if is_symlink_entry(&ft) {
                    if !directory.is_empty() && state.overflow_dir_groups.contains(group_key) {
                        delta_partial_folders.push(directory.clone());
                        break;
                    }
                    // Never recurse into symlinked folders; record external ones for the UI.
                    let kind = link_kind(&top_key, &dir_path.join(&name), windows);
                    if kind == Some(LinkKind::ExternalFolder) {
                        if state.external_symlink_count < folder_limit {
                            delta_external_symlinks.push(relative);
                            state.external_symlink_count += 1;
                        }
                        continue;
                    }
                    if kind != Some(LinkKind::File) || state.overflow_dir_groups.contains(group_key)
                    {
                        continue;
                    }
                } else if ft.is_dir() {
                    if !is_skipped_dir(&name)
                        && (directory.is_empty() || !state.overflow_dir_groups.contains(group_key))
                    {
                        next.push(relative);
                    }
                    continue;
                } else {
                    if state.overflow_dir_groups.contains(group_key) {
                        if directory.is_empty() {
                            continue;
                        }
                        delta_partial_folders.push(directory.clone());
                        break;
                    }
                    if !ft.is_file() {
                        continue;
                    }
                }

                let existing_count = state.dir_group_counts.get(group_key).copied().unwrap_or(0);
                if existing_count >= cap {
                    state.mark_dir_overflow(group_key);
                    if directory.is_empty() {
                        state.walk_root_truncated = true;
                        continue;
                    }
                    delta_partial_folders.push(directory.clone());
                    break;
                }

                if let Some(bucket) = delta_dir_groups.get_mut(group_key) {
                    bucket.push(relative);
                } else {
                    let owned_key = group_key.to_string();
                    delta_dir_order.push(owned_key.clone());
                    delta_dir_groups.insert(owned_key, vec![relative]);
                }
                *state
                    .dir_group_counts
                    .entry(group_key.to_string())
                    .or_insert(0) += 1;
                state.active_count += 1;
            }
        }

        if !level_nested_repos.is_empty() {
            let sub_limit = limit.min(current_cap(limit, state.overflow_count));
            let nested_repos = sorted_unique(level_nested_repos);
            let cursor = WalkCursor {
                top: state.top_str,
                completed_depth: state.depth,
                next_depth: state.depth + 1,
                next_level: next,
                dir_group_counts: state.dir_group_counts.into_iter().collect(),
                overflow_dir_groups: state.overflow_dir_groups.into_iter().collect(),
                overflow_count: state.overflow_count,
                active_count: state.active_count,
                folder_count: state.folder_count,
                external_symlink_count: state.external_symlink_count,
                truncated: state.truncated,
                walk_root_truncated: state.walk_root_truncated,
            };
            return WalkStepResponse::Nested {
                cursor,
                nested_repos,
                sub_limit,
                delta: into_walk_delta(
                    delta_dir_order,
                    delta_dir_groups,
                    delta_folders,
                    delta_external_symlinks,
                    delta_partial_folders,
                ),
            };
        }

        if state.depth >= 1 && state.active_count > limit {
            if !next.is_empty() {
                state.truncated = true;
                delta_partial_folders.extend(next);
            }
            break;
        }
        state.level = next;
        state.depth += 1;
    }

    if is_resume {
        return WalkStepResponse::Finished {
            delta: into_walk_delta(
                delta_dir_order,
                delta_dir_groups,
                delta_folders,
                delta_external_symlinks,
                delta_partial_folders,
            ),
            truncated: state.truncated,
            walk_root_truncated: state.walk_root_truncated,
        };
    }

    let mut groups = Vec::with_capacity(delta_dir_order.len());
    for key in delta_dir_order {
        if let Some(bucket) = delta_dir_groups.remove(&key) {
            groups.push(bucket);
        }
    }
    let own_folders = sorted_unique(delta_folders);
    let selected = select_fair_paths(groups, limit);
    let partial = collect_partial_folders(
        &selected.paths,
        &own_folders,
        &selected.dropped,
        &delta_partial_folders,
        folder_limit,
    );
    let partial_folders = (!partial.partial_folders.is_empty()).then_some(partial.partial_folders);
    let external_symlinks = if !delta_external_symlinks.is_empty() {
        let mut sorted = sorted_unique(delta_external_symlinks);
        sorted.truncate(folder_limit);
        (!sorted.is_empty()).then_some(sorted)
    } else {
        None
    };

    WalkStepResponse::Done {
        list: FileList {
            paths: selected.paths,
            folders: own_folders,
            ignored: None,
            ignored_folders: None,
            partial_folders,
            external_symlinks,
            truncated: state.truncated || selected.truncated,
        },
        root_truncated: state.walk_root_truncated || partial.root_truncated,
    }
}

fn finalize_walk(req: FinalizeWalkInput) -> FinalizeListResult {
    let limit = clamp_non_negative_usize(req.limit);
    let folder_limit = clamp_non_negative_usize(req.folder_limit);

    let mut dir_groups_order: Vec<String> = Vec::new();
    let mut dir_groups_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut own_folders: Vec<String> = Vec::new();
    let mut own_external_symlinks: Vec<String> = Vec::new();
    let mut walk_partial: Vec<String> = Vec::new();

    for delta in req.deltas {
        for (key, paths) in delta.dir_groups {
            if let Some(bucket) = dir_groups_map.get_mut(&key) {
                bucket.extend(paths);
            } else {
                dir_groups_order.push(key.clone());
                dir_groups_map.insert(key, paths);
            }
        }
        own_folders.extend(delta.folders);
        own_external_symlinks.extend(delta.external_symlinks);
        walk_partial.extend(delta.partial_folders);
    }

    let mut all_groups = Vec::with_capacity(dir_groups_order.len() + req.nested.len());
    for key in dir_groups_order {
        if let Some(bucket) = dir_groups_map.remove(&key) {
            all_groups.push(bucket);
        }
    }

    let mut nested_folders: Vec<String> = Vec::new();
    let mut nested_ignored_files: Vec<String> = Vec::new();
    let mut nested_ignored_folders: Vec<String> = Vec::new();
    let mut nested_partial_folders: Vec<String> = Vec::new();
    let mut nested_external_symlinks: Vec<String> = Vec::new();
    let mut nested_truncated = false;

    for item in req.nested {
        let prefix = item.prefix;
        let sub = item.sub;
        let sub_root_truncated = item.root_truncated;
        let has_paths = !sub.paths.is_empty();
        let has_folders = !sub.folders.is_empty();
        let has_ignored = sub.ignored.as_ref().is_some_and(|v| !v.is_empty());
        let has_ignored_folders = sub.ignored_folders.as_ref().is_some_and(|v| !v.is_empty());
        let has_partial_folders = sub.partial_folders.as_ref().is_some_and(|v| !v.is_empty());
        let has_ext_symlinks = sub
            .external_symlinks
            .as_ref()
            .is_some_and(|v| !v.is_empty());

        if has_paths {
            all_groups.push(
                sub.paths
                    .into_iter()
                    .map(|entry| format!("{prefix}/{entry}"))
                    .collect(),
            );
        }
        for f in sub.folders {
            nested_folders.push(format!("{prefix}/{f}"));
        }
        if let Some(ignored) = sub.ignored {
            for p in ignored {
                nested_ignored_files.push(format!("{prefix}/{p}"));
            }
        }
        if let Some(ignored_folders) = sub.ignored_folders {
            for f in ignored_folders {
                nested_ignored_folders.push(format!("{prefix}/{f}"));
            }
        }
        if sub_root_truncated {
            nested_partial_folders.push(prefix.clone());
        } else if let Some(partial) = sub.partial_folders {
            for f in partial {
                nested_partial_folders.push(format!("{prefix}/{f}"));
            }
        }
        if let Some(links) = sub.external_symlinks {
            for link in links {
                nested_external_symlinks.push(format!("{prefix}/{link}"));
            }
        }
        if !has_paths
            && !has_folders
            && !has_ignored
            && !has_ignored_folders
            && !has_partial_folders
            && !has_ext_symlinks
            && !sub_root_truncated
        {
            nested_folders.push(prefix);
        }
        if sub.truncated {
            nested_truncated = true;
        }
    }

    let own_folders = sorted_unique(own_folders);
    let selected = select_fair_paths(all_groups, limit);
    let truncated_paths = req.truncated || selected.truncated || nested_truncated;
    let kept = selected.paths;

    let all_folders = if !nested_folders.is_empty() {
        let mut merged = own_folders;
        merged.extend(nested_folders);
        let mut sorted = sorted_unique(merged);
        sorted.truncate(folder_limit);
        sorted
    } else {
        own_folders
    };

    walk_partial.extend(nested_partial_folders);
    let partial = collect_partial_folders(
        &kept,
        &all_folders,
        &selected.dropped,
        &walk_partial,
        folder_limit,
    );
    let partial_folders = (!partial.partial_folders.is_empty()).then_some(partial.partial_folders);
    let root_truncated = req.walk_root_truncated || partial.root_truncated;

    let all_external_symlinks =
        if !own_external_symlinks.is_empty() || !nested_external_symlinks.is_empty() {
            let mut merged = own_external_symlinks;
            merged.extend(nested_external_symlinks);
            let mut sorted = sorted_unique(merged);
            sorted.truncate(folder_limit);
            (!sorted.is_empty()).then_some(sorted)
        } else {
            None
        };

    if nested_ignored_files.is_empty() && nested_ignored_folders.is_empty() {
        return FinalizeListResult {
            list: FileList {
                paths: kept,
                folders: all_folders,
                ignored: None,
                ignored_folders: None,
                partial_folders,
                external_symlinks: all_external_symlinks,
                truncated: truncated_paths,
            },
            root_truncated,
        };
    }

    let ignored_budget = limit.saturating_sub(kept.len());
    let merged_ignored = merge_ignored(
        &[],
        &[],
        &nested_ignored_files,
        &nested_ignored_folders,
        ignored_budget,
    );
    FinalizeListResult {
        list: FileList {
            paths: kept,
            folders: all_folders,
            ignored: Some(merged_ignored.files),
            ignored_folders: Some(merged_ignored.folders),
            partial_folders,
            external_symlinks: all_external_symlinks,
            truncated: truncated_paths || merged_ignored.truncated,
        },
        root_truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "kettu-host-kernel-file-list-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pack_git_parts(
        cached: &str,
        extra: &str,
        gone: &str,
        folders: &str,
        ignored: &str,
    ) -> ([usize; 5], String) {
        let lengths = [
            cached.len(),
            extra.len(),
            gone.len(),
            folders.len(),
            ignored.len(),
        ];
        let mut packed = String::with_capacity(lengths.iter().sum());
        packed.push_str(cached);
        packed.push_str(extra);
        packed.push_str(gone);
        packed.push_str(folders);
        packed.push_str(ignored);
        (lengths, packed)
    }

    #[test]
    fn utf16_ordering_matches_js_across_bmp_and_surrogates() {
        // U+1F600 (UTF-16 0xD83D 0xDE00) sorts BEFORE U+FF01 (UTF-16 0xFF01) in JS,
        // even though UTF-8 byte order puts U+FF01 (0xEF) before U+1F600 (0xF0).
        let emoji = "\u{1F600}.txt";
        let fullwidth = "\u{FF01}.txt";
        assert_eq!(cmp_utf16(emoji, fullwidth), Ordering::Less);
        assert_eq!(cmp_utf16(fullwidth, emoji), Ordering::Greater);

        let items = vec![
            fullwidth.to_string(),
            "z.txt".to_string(),
            emoji.to_string(),
            "\u{E000}.txt".to_string(),
            "a.txt".to_string(),
            "\u{1F601}.txt".to_string(),
        ];
        assert_eq!(
            sorted_unique(items),
            vec![
                "a.txt",
                "z.txt",
                "\u{1F600}.txt",
                "\u{1F601}.txt",
                "\u{E000}.txt",
                "\u{FF01}.txt",
            ]
        );
    }

    #[test]
    fn fair_selection_distributes_water_filling_quotas_and_prefers_shallow_paths() {
        let groups = vec![
            vec![
                "big/a/deep/1.ts".to_string(),
                "big/a/deep/2.ts".to_string(),
                "big/a/deep/3.ts".to_string(),
                "big/a/deep/4.ts".to_string(),
                "big/root.ts".to_string(),
            ],
            vec!["small/only.ts".to_string()],
            vec![
                "mid/deep/1.ts".to_string(),
                "mid/deep/2.ts".to_string(),
                "mid/top.ts".to_string(),
            ],
        ];
        let picked = select_fair_paths(groups, 6);
        assert!(picked.truncated);
        assert_eq!(picked.paths.len(), 6);
        // small gets 1, remaining 5 split across big (3, alphabetically first) and mid (2).
        assert_eq!(
            picked.paths,
            vec![
                "big/a/deep/1.ts",
                "big/a/deep/2.ts",
                "big/root.ts",
                "mid/deep/1.ts",
                "mid/top.ts",
                "small/only.ts",
            ]
        );

        let zero_limit = select_fair_paths(vec![vec!["a.ts".to_string()]], 0);
        assert_eq!(zero_limit.paths, Vec::<String>::new());
        assert!(zero_limit.truncated);
    }

    #[test]
    fn within_key_enforces_separator_boundaries_on_unix_and_windows() {
        assert!(within_key("/tmp/proj", "/tmp/proj", false));
        assert!(within_key("/tmp/proj", "/tmp/proj/sub", false));
        assert!(!within_key("/tmp/proj", "/tmp/proj-outside", false));
        assert!(within_key("/", "/etc/hosts", false));

        let win_top = path_key(r"\\?\C:\Work\Project\", true);
        let win_in = path_key(r"c:/work/project/src", true);
        let win_sibling = path_key(r"\\?\C:\Work\Project-Other", true);
        assert!(within_key(&win_top, &win_in, true));
        assert!(!within_key(&win_top, &win_sibling, true));

        let win_unc_top = path_key(r"\\?\UNC\Server\Share\Repo", true);
        let win_unc_in = path_key(r"\\server\share\repo\a", true);
        assert!(within_key(&win_unc_top, &win_unc_in, true));
    }

    #[test]
    fn walk_step_reports_missing_and_non_directory_root_errors() {
        let base = make_temp_dir("root-err");
        let missing = base.join("does-not-exist");
        let file = base.join("plain.txt");
        fs::write(&file, "hello").unwrap();

        let platform = if cfg!(windows) { "win32" } else { "darwin" };
        let missing_res = run(
            "fileList.walkStep",
            json!({
                "root": missing.to_string_lossy(),
                "platform": platform,
                "limit": 100,
                "nestedDepth": 0,
                "maxNestedDepth": 4,
                "maxDepth": 20,
                "folderLimit": 100
            }),
        )
        .unwrap();
        assert_eq!(missing_res["kind"], "rootError");
        assert_eq!(missing_res["error"]["code"], "ENOENT");

        let file_res = run(
            "fileList.walkStep",
            json!({
                "root": file.to_string_lossy(),
                "platform": platform,
                "limit": 100,
                "nestedDepth": 0,
                "maxNestedDepth": 4,
                "maxDepth": 20,
                "folderLimit": 100
            }),
        )
        .unwrap();
        assert_eq!(file_res["kind"], "rootError");
        assert_eq!(file_res["error"]["code"], "ENOTDIR");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prepare_git_parses_ignored_containers_emptied_folders_and_nested_repos() {
        let base = make_temp_dir("prepare-git");
        fs::create_dir_all(base.join("libs/sub/.git")).unwrap();
        fs::create_dir_all(base.join("packages/api")).unwrap();
        fs::create_dir_all(base.join("docs").join("deep")).unwrap();
        fs::create_dir_all(base.join("empty-untracked")).unwrap();

        let cached = "100644 deadbeef 0\tkept.md\x00100644 deadbeef 0\tdocs/deep/gone.md\x00160000 deadbeef 0\tlibs/sub\0";
        let extra = "fresh.ts\0packages/api/\0";
        let gone = "docs/deep/gone.md\0";
        let folders = "empty-untracked/\0";
        let ignored = "logs/\0logs/a.log\0dist/\0";
        let (byte_lengths, packed) = pack_git_parts(cached, extra, gone, folders, ignored);

        let platform = if cfg!(windows) { "win32" } else { "darwin" };
        let res = run(
            "fileList.prepareGit",
            json!({
                "root": base.to_string_lossy(),
                "platform": platform,
                "limit": 50,
                "depth": 0,
                "maxNestedDepth": 4,
                "maxDepth": 20,
                "folderLimit": 50,
                "folderScan": 100,
                "byteLengths": byte_lengths,
                "output": packed
            }),
        )
        .unwrap();

        assert_eq!(res["kind"], "needsNested");
        assert_eq!(
            res["nested"],
            json!([
                {"prefix":"libs/sub", "hasGit":true},
                {"prefix":"packages/api", "hasGit":false}
            ])
        );
        assert_eq!(
            res["emptyCandidates"],
            json!(["docs/deep", "empty-untracked"])
        );
        // `logs/` had child `logs/a.log` so only `dist/` and `logs/a.log` survive.
        assert_eq!(res["ownIgnoredTagged"], json!(["dist/", "logs/a.log"]));
        assert_eq!(res["ownIgnoredOverLimit"], false);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn collect_partial_folders_bounds_and_collapses_deepest_branches() {
        let kept = vec!["keep/ok.ts".to_string()];
        let mut dropped = Vec::new();
        for i in 0..6 {
            dropped.push(format!("bulk/d{i}/a.txt"));
            dropped.push(format!("bulk/d{i}/b.txt"));
        }
        let res = collect_partial_folders(&kept, &[], &dropped, &[], 3);
        assert_eq!(res.partial_folders, vec!["bulk"]);
        assert!(!res.root_truncated);

        // Root-level dropped files set root_truncated without emitting "".
        let root_drop = collect_partial_folders(
            &["a.txt".to_string()],
            &[],
            &["b.txt".to_string()],
            &["child-repo".to_string()],
            10,
        );
        assert_eq!(root_drop.partial_folders, vec!["child-repo"]);
        assert!(root_drop.root_truncated);
    }

    #[test]
    fn scan_empty_folders_orders_candidates_and_entries_deterministically() {
        let base = make_temp_dir("empty-order");
        for root_name in ["z-root", "m-root", "a-root"] {
            for child in ["d-z", "d-m", "d-a"] {
                fs::create_dir_all(base.join(root_name).join(child)).unwrap();
            }
        }
        let found = scan_empty_folders(&base, &["z-root/", "m-root/", "a-root/"], 20, 50, 7);
        assert_eq!(
            found,
            vec![
                "a-root/d-a",
                "a-root/d-m",
                "a-root/d-z",
                "m-root/d-a",
                "m-root/d-m",
                "m-root/d-z",
            ]
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn walk_step_records_partial_folders_for_overflow_and_unvisited_bfs_levels() {
        let base = make_temp_dir("walk-partial");
        for branch in ["a", "b", "c"] {
            fs::create_dir_all(base.join(branch)).unwrap();
            for i in 0..4 {
                fs::write(base.join(branch).join(format!("f{i}.txt")), "").unwrap();
            }
        }
        fs::create_dir_all(base.join("d/sub")).unwrap();
        fs::write(base.join("d/sub/deep.txt"), "").unwrap();

        let platform = if cfg!(windows) { "win32" } else { "darwin" };
        let res = run(
            "fileList.walkStep",
            json!({
                "root": base.to_string_lossy(),
                "platform": platform,
                "limit": 8,
                "nestedDepth": 0,
                "maxNestedDepth": 4,
                "maxDepth": 20,
                "folderLimit": 50
            }),
        )
        .unwrap();
        assert_eq!(res["kind"], "done");
        assert_eq!(res["list"]["truncated"], true);
        assert_eq!(res["list"]["partialFolders"], json!(["a", "b", "c", "d"]));

        let _ = fs::remove_dir_all(&base);
    }
}
