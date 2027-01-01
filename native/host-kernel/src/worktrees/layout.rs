//! Pure worktree naming, validation, task-folder layout, repository selection, and nesting helpers.

use crate::host_paths::{is_absolute_for_platform, is_inside, join_path, path_key, resolve_path};
use crate::js_text::{cmp_utf16, is_js_whitespace, utf16_len};
use crate::worktrees::{
    PlatformKind, folder_name, inside_root, relative_path, same_path, split_root_and_segments,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub(crate) const MAX_BRANCH_LENGTH: usize = 100;
pub(crate) const MAX_BASE_REF_LENGTH: usize = 250;
pub(crate) const MAX_SUFFIX: usize = 100;
pub(crate) const RANDOM_SUFFIXES: usize = 5;
pub(crate) const MAX_LOST_NAMES: usize = 20;
pub(crate) const WORKTREE_DEFAULT_REPO_LIMIT: usize = 8;
pub(crate) const TASK_FOLDER_CONCURRENCY: usize = 4;

const MAX_FOLDER_PREFIX: usize = 24;
const MAX_PROJECT_PREFIX: usize = 24;

/// Matches `branchProblem` in `src/shared/branch-name.ts`.
pub(crate) fn branch_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("empty");
    }
    if name.starts_with('-') {
        return Some("dash");
    }
    if name == "@" || name == "HEAD" {
        return Some("reserved");
    }
    if name.bytes().any(|b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
    }) {
        return Some("special");
    }
    if name.contains("..") {
        return Some("dots");
    }
    if name.contains("@{") {
        return Some("atBrace");
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return Some("emptyComponent");
    }
    if name.ends_with('.') {
        return Some("endsDot");
    }
    for component in name.split('/') {
        if component.starts_with('.') {
            return Some("componentDot");
        }
        if component.ends_with(".lock") {
            return Some("componentLock");
        }
    }
    if utf16_len(name) > MAX_BRANCH_LENGTH {
        return Some("tooLong");
    }
    None
}

/// Matches `baseRefProblem` in `src/shared/branch-name.ts`.
pub(crate) fn base_ref_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("empty");
    }
    if utf16_len(name) > MAX_BASE_REF_LENGTH {
        return Some("tooLong");
    }
    if name == "HEAD" {
        return None;
    }
    if name.starts_with('-') {
        return Some("dash");
    }
    if name == "@" {
        return Some("reserved");
    }
    if name.chars().any(|ch| {
        is_js_whitespace(ch)
            || (ch as u32) <= 0x1f
            || ch == '\u{7f}'
            || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        return Some("special");
    }
    if name.contains("..") {
        return Some("dots");
    }
    if name.contains("@{") {
        return Some("atBrace");
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return Some("emptyComponent");
    }
    if name.ends_with('.') {
        return Some("endsDot");
    }
    for component in name.split('/') {
        if component.starts_with('.') {
            return Some("componentDot");
        }
        if component.ends_with(".lock") {
            return Some("componentLock");
        }
    }
    None
}

/// Trim the name to keep the suffixed branch within the UTF-16 length limit.
pub(crate) fn name_with_suffix(name: &str, suffix: &str) -> String {
    let max_kept = MAX_BRANCH_LENGTH.saturating_sub(utf16_len(suffix) + 1);
    let mut kept_end = 0usize;
    let mut u16_count = 0usize;
    for (idx, ch) in name.char_indices() {
        let width = ch.len_utf16();
        if u16_count + width > max_kept {
            break;
        }
        u16_count += width;
        kept_end = idx + ch.len_utf8();
    }
    let kept = name[..kept_end].trim_end_matches(['-', '.', '/']);
    format!("{kept}-{suffix}")
}

pub(crate) fn is_branch_made_meanwhile(stderr: &str) -> bool {
    for raw_line in stderr.split('\n') {
        let lower = raw_line
            .strip_suffix('\r')
            .unwrap_or(raw_line)
            .to_ascii_lowercase();
        if let Some(pos) = lower.find("a branch named ")
            && lower[pos + "a branch named ".len()..].contains(" already exists")
        {
            return true;
        }
        if let Some(pos) = lower.find("cannot lock ref ") {
            let tail = &lower[pos + "cannot lock ref ".len()..];
            if tail.contains("file exists") || tail.contains("reference already exists") {
                return true;
            }
        }
    }
    false
}

pub(crate) fn extract_unreadable_worktree_id(stderr: &str) -> Option<String> {
    for raw_line in stderr.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let lower = line.to_ascii_lowercase();
        let Some(failed_pos) = lower.find("failed to read ") else {
            continue;
        };
        let rest_offset = failed_pos + "failed to read ".len();
        let rest_lower = &lower[rest_offset..];
        let rest_orig = &line[rest_offset..];
        let mut search_from = 0usize;
        while let Some(rel) = rest_lower[search_from..].find("worktrees") {
            let wt_pos = search_from + rel;
            let after_wt = wt_pos + "worktrees".len();
            let valid_before =
                wt_pos == 0 || matches!(rest_lower.as_bytes()[wt_pos - 1], b'/' | b'\\' | b'\'');
            if valid_before && matches!(rest_lower.as_bytes().get(after_wt), Some(b'/' | b'\\')) {
                let id_start = after_wt + 1;
                let tail_lower = &rest_lower[id_start..];
                if let Some(sep_rel) = tail_lower.find(['/', '\\']) {
                    let id = &rest_orig[id_start..id_start + sep_rel];
                    let after_sep = &tail_lower[sep_rel + 1..];
                    if !id.is_empty() && after_sep.starts_with("commondir") {
                        return Some(id.to_owned());
                    }
                }
            }
            search_from = wt_pos + 1;
        }
    }
    None
}

/// First 8 lowercase hex characters of SHA-256 of `value`.
pub(crate) fn sha256_hex_prefix8(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

fn sanitize_prefix(value: &str, max_len: usize, is_windows: bool) -> String {
    let mut collapsed = String::with_capacity(value.len());
    let mut prev_dash = false;
    for ch in value.chars() {
        let safe =
            ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || (!is_windows && ch == '.');
        if safe {
            if ch == '-' {
                if !prev_dash {
                    collapsed.push('-');
                    prev_dash = true;
                }
            } else {
                collapsed.push(ch);
                prev_dash = false;
            }
        } else if !prev_dash {
            collapsed.push('-');
            prev_dash = true;
        }
    }
    let trimmed = collapsed.trim_matches(['.', '-']);
    let cut = &trimmed[..trimmed.len().min(max_len)];
    cut.trim_matches(['.', '-']).to_owned()
}

/// The hash keeps branches with the same sanitized prefix in separate folders.
pub(crate) fn folder_name_for(branch: &str, is_windows: bool) -> String {
    let hash = sha256_hex_prefix8(branch);
    let prefix = sanitize_prefix(branch, MAX_FOLDER_PREFIX, is_windows);
    if prefix.is_empty() {
        hash
    } else {
        format!("{prefix}-{hash}")
    }
}

pub(crate) fn task_folder_name_for(project_name: &str, branch: &str, is_windows: bool) -> String {
    let branch_part = folder_name_for(branch, is_windows);
    let project_part = sanitize_prefix(project_name, MAX_PROJECT_PREFIX, is_windows);
    if project_part.is_empty() {
        branch_part
    } else {
        format!("{project_part}-{branch_part}")
    }
}

/// Fold refs and flat folder names on Windows and macOS.
pub(crate) fn fold_ref(value: &str, platform: PlatformKind) -> String {
    if platform.is_case_insensitive_fs() {
        value.to_lowercase()
    } else {
        value.to_owned()
    }
}

fn fold_segment(segment: &str, is_windows: bool) -> String {
    if is_windows {
        segment.to_lowercase()
    } else {
        segment.to_owned()
    }
}

/// Matches Node's `path.win32.isAbsolute` / `path.posix.isAbsolute`.
pub(crate) fn is_node_absolute(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    let bytes = value.as_bytes();
    if bytes.first().is_some_and(|&b| b == b'/' || b == b'\\') {
        return true;
    }
    is_absolute_for_platform(value, true)
}

/// Normalizes a project-relative repository path with `/` separators; None if absolute or escaping.
pub(crate) fn normalize_relative_repo_path(value: &str) -> Option<String> {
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
        return None;
    }
    Some(segments.join("/"))
}

/// True when a `.git` file's `gitdir:` pointer targets a linked worktree rather than a submodule.
pub(crate) fn is_worktree_gitdir_pointer(pointer: &str) -> bool {
    let normalized = pointer.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    let Some((prefix, leaf)) = trimmed.rsplit_once('/') else {
        return false;
    };
    if leaf.is_empty() {
        return false;
    }
    let parent = prefix.rsplit('/').next().unwrap_or(prefix);
    parent.eq_ignore_ascii_case("worktrees")
}

/// True when Git's stderr reports a missing/broken worktree gitdir.
pub(crate) fn stderr_mentions_broken_worktree(stderr: &str) -> bool {
    for raw_line in stderr.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let lower = line.to_ascii_lowercase();
        let Some(pos) = lower.find("not a git repository:") else {
            continue;
        };
        let rest = line[pos + "not a git repository:".len()..].trim_start();
        if is_worktree_gitdir_pointer(rest) {
            return true;
        }
    }
    false
}

fn split_resolved(value: &str, is_windows: bool) -> (String, Vec<String>) {
    let resolved = resolve_path(value, "", is_windows);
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

pub(crate) fn lowest_common_ancestor(paths: &[String], is_windows: bool) -> Option<String> {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepoPathMapping {
    pub(crate) repo: String,
    pub(crate) path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskFolderLayout {
    pub(crate) project_root: String,
    pub(crate) cwd: String,
    pub(crate) repositories: Vec<RepoPathMapping>,
}

fn unique_flat_name(desired: &str, used: &mut HashSet<String>, platform: PlatformKind) -> String {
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
        let key = fold_ref(&candidate, platform);
        if used.insert(key) {
            return candidate;
        }
    }
    unreachable!()
}

pub(crate) fn compute_task_folder_layout(
    container_root: &str,
    project_root: &str,
    session_cwd: &str,
    repositories: &[String],
    platform: PlatformKind,
) -> Result<TaskFolderLayout, String> {
    let is_windows = platform.is_windows();
    let container_root = resolve_path(container_root, "", is_windows);
    let project_root = resolve_path(project_root, "", is_windows);
    let session_cwd = resolve_path(session_cwd, "", is_windows);
    let repos: Vec<String> = repositories
        .iter()
        .map(|repo| resolve_path(repo, "", is_windows))
        .collect();

    let mut all_paths = Vec::with_capacity(2 + repos.len());
    all_paths.push(project_root.clone());
    all_paths.push(session_cwd.clone());
    all_paths.extend(repos.iter().cloned());

    if let Some(common_root) = lowest_common_ancestor(&all_paths, is_windows) {
        let map_relative = |source: &str| -> Result<String, String> {
            let rel = relative_path(&common_root, source, is_windows);
            if rel.is_empty() {
                return Ok(container_root.clone());
            }
            let target = resolve_path(&container_root, &rel, is_windows);
            if !inside_root(&container_root, &target, is_windows) {
                return Err(format!(
                    "Mapped task folder path escapes container: {target}"
                ));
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
    let project_base =
        unique_flat_name(&folder_name(&project_root, is_windows), &mut used, platform);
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
            let target = resolve_path(&mapped_project_root, &rel, is_windows);
            assigned.insert(key, target.clone());
            return target;
        }
        let name = unique_flat_name(&folder_name(source, is_windows), &mut used, platform);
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
    if !inside_root(container_root, target, is_windows) {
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

pub(crate) fn resolve_added_repository_path(
    container_root: &str,
    session_cwd: &str,
    existing_cwd: &str,
    existing_repos: &[RepoPathMapping],
    new_repo: &str,
    platform: PlatformKind,
) -> String {
    let is_windows = platform.is_windows();
    let container_root = resolve_path(container_root, "", is_windows);
    let new_repo = resolve_path(new_repo, "", is_windows);

    let mut anchors = Vec::with_capacity(1 + existing_repos.len());
    anchors.push((
        resolve_path(session_cwd, "", is_windows),
        resolve_path(existing_cwd, "", is_windows),
    ));
    for entry in existing_repos {
        anchors.push((
            resolve_path(&entry.repo, "", is_windows),
            resolve_path(&entry.path, "", is_windows),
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
        let candidate = resolve_path(&container_root, &rel, is_windows);
        if !inside_root(&container_root, &candidate, is_windows) {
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
        if !inside_root(&container_root, target, is_windows) {
            continue;
        }
        let rel = relative_path(&container_root, target, is_windows);
        if let Some(first_seg) = rel.split(['/', '\\']).find(|seg| !seg.is_empty()) {
            used_names.insert(fold_ref(first_seg, platform));
        }
    }
    let name = unique_flat_name(
        &folder_name(&new_repo, is_windows),
        &mut used_names,
        platform,
    );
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
            || inside_root(container_root, target, is_windows))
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
        || inside_root(container_root, &candidate, is_windows))
    .then_some(candidate)
}

pub(crate) fn infer_task_folder_project_root(
    container_root: &str,
    project_root: &str,
    session_cwd: &str,
    existing_cwd: &str,
    repositories: &[RepoPathMapping],
    platform: PlatformKind,
) -> String {
    let is_windows = platform.is_windows();
    let container_root = resolve_path(container_root, "", is_windows);
    let project_root = resolve_path(project_root, "", is_windows);
    let session_cwd = resolve_path(session_cwd, "", is_windows);
    let existing_cwd = resolve_path(existing_cwd, "", is_windows);

    if same_path(&project_root, &session_cwd, is_windows) {
        if same_path(&existing_cwd, &container_root, is_windows)
            || inside_root(&container_root, &existing_cwd, is_windows)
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
        let repo = resolve_path(&entry.repo, "", is_windows);
        let target = resolve_path(&entry.path, "", is_windows);
        if same_path(&repo, &project_root, is_windows) {
            if same_path(&target, &container_root, is_windows)
                || inside_root(&container_root, &target, is_windows)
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
        platform,
    )
    .map(|layout| layout.project_root)
    .unwrap_or(container_root)
}

/// Splits items into nesting layers so ancestor directories always run before their descendants.
pub(crate) fn group_by_nesting_layers<T: Clone>(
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
pub(crate) fn sort_deepest_first<T: Clone>(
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

pub(crate) fn has_nested_child(entry_path: &str, all_paths: &[&str], is_windows: bool) -> bool {
    all_paths
        .iter()
        .any(|other| *other != entry_path && is_inside(other, entry_path, is_windows))
}

pub(crate) fn nested_child_rel_paths(
    parent_path: &str,
    all_paths: &[&str],
    is_windows: bool,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for other in all_paths {
        if !is_inside(other, parent_path, is_windows) {
            continue;
        }
        let rel = relative_path(parent_path, other, is_windows)
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_owned();
        if rel.is_empty() {
            continue;
        }
        let key = if is_windows { rel.to_lowercase() } else { rel };
        if seen.insert(key.clone()) {
            out.push(key);
        }
    }
    out
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum DefaultRepositoriesSetting {
    All(String),
    List(Vec<String>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SelectRepositoriesResult {
    Ok(Vec<String>),
    Empty,
    TooMany,
    Invalid(String),
}

pub(crate) fn select_worktree_repositories(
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
            DefaultRepositoriesSetting::All(val) if val == "all" => {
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
            DefaultRepositoriesSetting::All(_) => {}
        }
    }

    if available_by_key.len() <= limit {
        SelectRepositoriesResult::Ok(available_order)
    } else {
        SelectRepositoriesResult::TooMany
    }
}

pub(crate) fn format_repository_label(
    repo_path: &str,
    project_root: &str,
    is_windows: bool,
) -> String {
    let resolved_root = resolve_path(project_root, "", is_windows);
    let resolved_repo = resolve_path(repo_path, "", is_windows);
    if same_path(&resolved_repo, &resolved_root, is_windows) {
        return ".".to_owned();
    }
    if is_inside(&resolved_repo, &resolved_root, is_windows) {
        let rel = relative_path(&resolved_root, &resolved_repo, is_windows);
        return if is_windows {
            rel.replace('\\', "/")
        } else {
            rel
        };
    }
    repo_path.to_owned()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResolveRequestedResult {
    Ok(Vec<String>),
    Empty,
    Invalid(String),
    Ambiguous {
        input: String,
        candidates: Vec<String>,
    },
}

pub(crate) fn resolve_requested_repositories(
    available: &[String],
    requested: &[String],
    project_root: &str,
    is_windows: bool,
) -> ResolveRequestedResult {
    if requested.is_empty() {
        return ResolveRequestedResult::Empty;
    }
    let resolved_root = resolve_path(project_root, "", is_windows);
    let mut available_by_key: HashMap<String, String> = HashMap::new();
    let mut by_basename: HashMap<String, Vec<String>> = HashMap::new();
    for repo in available {
        let key = path_key(repo, is_windows);
        if available_by_key.contains_key(&key) {
            continue;
        }
        available_by_key.insert(key, repo.clone());
        let base_key = fold_segment(&folder_name(repo, is_windows), is_windows);
        by_basename.entry(base_key).or_default().push(repo.clone());
    }

    let mut seen = HashSet::new();
    let mut resolved = Vec::new();
    for entry in requested {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return ResolveRequestedResult::Invalid(entry.clone());
        }
        let matched = if is_node_absolute(trimmed, is_windows) {
            available_by_key
                .get(&path_key(trimmed, is_windows))
                .cloned()
        } else {
            let normalized_rel = trimmed.trim_end_matches(['/', '\\']);
            let joined = if normalized_rel.is_empty() || normalized_rel == "." {
                resolved_root.clone()
            } else {
                resolve_path(&resolved_root, normalized_rel, is_windows)
            };
            let direct = available_by_key
                .get(&path_key(&joined, is_windows))
                .cloned();
            if direct.is_some() {
                direct
            } else if !normalized_rel.contains(['/', '\\']) {
                let candidates = by_basename
                    .get(&fold_segment(normalized_rel, is_windows))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                if candidates.len() == 1 {
                    Some(candidates[0].clone())
                } else if candidates.len() > 1 {
                    let mut labels: Vec<String> = candidates
                        .iter()
                        .map(|repo| format_repository_label(repo, &resolved_root, is_windows))
                        .collect();
                    labels.sort_by(|a, b| cmp_utf16(a, b));
                    return ResolveRequestedResult::Ambiguous {
                        input: entry.clone(),
                        candidates: labels,
                    };
                } else {
                    None
                }
            } else {
                None
            }
        };

        let Some(matched) = matched else {
            return ResolveRequestedResult::Invalid(entry.clone());
        };
        let key = path_key(&matched, is_windows);
        if seen.insert(key) {
            resolved.push(matched);
        }
    }

    if resolved.is_empty() {
        ResolveRequestedResult::Empty
    } else {
        ResolveRequestedResult::Ok(resolved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_branch_and_base_ref_rules() {
        assert_eq!(branch_problem("kettu/fix-1"), None);
        assert_eq!(branch_problem(""), Some("empty"));
        assert_eq!(branch_problem("-f"), Some("dash"));
        assert_eq!(branch_problem("HEAD"), Some("reserved"));
        assert_eq!(branch_problem("@"), Some("reserved"));
        assert_eq!(branch_problem("a..b"), Some("dots"));
        assert_eq!(branch_problem("a@{1}"), Some("atBrace"));
        assert_eq!(branch_problem("a//b"), Some("emptyComponent"));
        assert_eq!(branch_problem("a/.hidden"), Some("componentDot"));
        assert_eq!(branch_problem("a/foo.lock"), Some("componentLock"));
        assert_eq!(branch_problem(&"a".repeat(101)), Some("tooLong"));

        assert_eq!(base_ref_problem("HEAD"), None);
        assert_eq!(base_ref_problem("origin/dev"), None);
        assert_eq!(base_ref_problem("--all"), Some("dash"));
        assert_eq!(base_ref_problem("main..dev"), Some("dots"));
        assert_eq!(base_ref_problem("bad ref"), Some("special"));
    }

    #[test]
    fn computes_folder_and_task_folder_names_deterministically() {
        let posix = folder_name_for("kettu/fix-login", false);
        assert!(posix.starts_with("kettu-fix-login-"));
        assert_eq!(posix.len(), "kettu-fix-login-".len() + 8);

        let win = folder_name_for("con.x", true);
        assert!(win.starts_with("con-x-"));

        let task = task_folder_name_for("my-project", "kettu/fix", false);
        assert!(task.starts_with("my-project-kettu-fix-"));
    }

    #[test]
    fn common_ancestor_preserves_spelling_and_respects_drive_boundaries() {
        assert_eq!(
            lowest_common_ancestor(
                &["/work/ws/a".into(), "/work/ws/b".into(), "/work/ws".into()],
                false
            )
            .as_deref(),
            Some("/work/ws")
        );
        assert_eq!(
            lowest_common_ancestor(&[r"C:\Work\App".into(), r"c:\work\Sibling".into()], true)
                .as_deref(),
            Some(r"C:\Work")
        );
        assert_eq!(
            lowest_common_ancestor(&[r"C:\Work\App".into(), r"D:\Extra\Lib".into()], true),
            None
        );
    }

    #[test]
    fn computes_relative_and_cross_drive_flat_layouts() {
        let posix = compute_task_folder_layout(
            "/wt/ws-feat",
            "/work/ws",
            "/work/ws",
            &["/work/ws/a".into(), "/work/ws/packages/b".into()],
            PlatformKind::Darwin,
        )
        .unwrap();
        assert_eq!(posix.project_root, "/wt/ws-feat");
        assert_eq!(posix.cwd, "/wt/ws-feat");
        assert_eq!(posix.repositories[0].path, "/wt/ws-feat/a");
        assert_eq!(posix.repositories[1].path, "/wt/ws-feat/packages/b");

        let siblings = compute_task_folder_layout(
            "/wt/app-feat",
            "/work/app",
            "/work/app",
            &["/work/app".into(), "/work/sibling".into()],
            PlatformKind::Linux,
        )
        .unwrap();
        assert_eq!(siblings.project_root, "/wt/app-feat/app");
        assert_eq!(siblings.cwd, siblings.project_root);
        assert_eq!(siblings.repositories[0].path, siblings.project_root);
        assert_eq!(siblings.repositories[1].path, "/wt/app-feat/sibling");

        let flat = compute_task_folder_layout(
            "C:\\wt\\ws-feat",
            "C:\\work\\app",
            "C:\\work\\app",
            &[
                "C:\\work\\app".into(),
                "C:\\work\\app\\nested".into(),
                "D:\\other\\app".into(),
                "E:\\more\\APP".into(),
            ],
            PlatformKind::Win32,
        )
        .unwrap();
        assert_eq!(flat.project_root, "C:\\wt\\ws-feat\\app");
        assert_eq!(flat.cwd, flat.project_root);
        assert_eq!(flat.repositories[0].path, "C:\\wt\\ws-feat\\app");
        assert_eq!(flat.repositories[1].path, "C:\\wt\\ws-feat\\app\\nested");
        assert_eq!(flat.repositories[2].path, "C:\\wt\\ws-feat\\app-2");
        assert_eq!(flat.repositories[3].path, "C:\\wt\\ws-feat\\APP-3");
    }

    #[test]
    fn groups_nesting_layers_and_sorts_deepest_first() {
        let items = vec![
            "/wt/super/libs/sub-b".to_string(),
            "/wt/super".to_string(),
            "/wt/super/sub-a".to_string(),
        ];
        let layers = group_by_nesting_layers(&items, String::as_str, false);
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0], vec!["/wt/super"]);
        assert_eq!(layers[1], vec!["/wt/super/libs/sub-b", "/wt/super/sub-a"]);

        let deepest = sort_deepest_first(&items, String::as_str, false);
        assert_eq!(deepest[0], "/wt/super/libs/sub-b");
        assert_eq!(deepest[1], "/wt/super/sub-a");
        assert_eq!(deepest[2], "/wt/super");
    }

    #[test]
    fn explicit_and_configured_selections_override_the_eight_repository_limit() {
        let repos: Vec<_> = (1..=9).map(|i| format!("/ws/r{i}")).collect();
        let select = |available: &[String],
                      requested: Option<&[String]>,
                      setting: Option<&DefaultRepositoriesSetting>| {
            select_worktree_repositories(
                available,
                requested,
                setting,
                false,
                WORKTREE_DEFAULT_REPO_LIMIT,
            )
        };
        assert_eq!(
            select(&repos[..8], None, None),
            SelectRepositoriesResult::Ok(repos[..8].to_vec())
        );
        assert_eq!(
            select(&repos, None, None),
            SelectRepositoriesResult::TooMany
        );
        let all = DefaultRepositoriesSetting::All("all".into());
        assert_eq!(
            select(&repos, None, Some(&all)),
            SelectRepositoriesResult::Ok(repos.clone())
        );
        let picks = ["/ws/r2".into(), "/ws/r5".into()];
        assert_eq!(
            select(&repos, Some(&picks), Some(&all)),
            SelectRepositoriesResult::Ok(picks.to_vec())
        );
        assert_eq!(
            select(&repos, Some(&["/ws/unknown".into()]), None),
            SelectRepositoriesResult::Invalid("/ws/unknown".into())
        );
    }

    #[test]
    fn resolves_added_repo_paths_and_requested_repositories() {
        let existing = vec![RepoPathMapping {
            repo: "/work/ws/a".into(),
            path: "/wt/ws-feat/a".into(),
        }];
        assert_eq!(
            resolve_added_repository_path(
                "/wt/ws-feat",
                "/work/ws",
                "/wt/ws-feat",
                &existing,
                "/work/ws/packages/c",
                PlatformKind::Darwin,
            ),
            "/wt/ws-feat/packages/c"
        );
        assert_eq!(
            resolve_added_repository_path(
                "/wt/ws-feat",
                "/work/ws",
                "/wt/ws-feat",
                &existing,
                "/external/a",
                PlatformKind::Darwin,
            ),
            "/wt/ws-feat/a-2"
        );

        let available = vec![
            "/work/Projects/kettu".into(),
            "/work/Projects/services/api".into(),
            "/work/Projects/packages/web".into(),
            "/work/Projects/legacy/web".into(),
        ];
        assert_eq!(
            resolve_requested_repositories(
                &available,
                &[
                    "kettu".into(),
                    "api".into(),
                    "/work/Projects/packages/web".into()
                ],
                "/work/Projects",
                false
            ),
            ResolveRequestedResult::Ok(vec![
                "/work/Projects/kettu".into(),
                "/work/Projects/services/api".into(),
                "/work/Projects/packages/web".into(),
            ])
        );
        assert_eq!(
            resolve_requested_repositories(
                &available,
                &["missing".into()],
                "/work/Projects",
                false
            ),
            ResolveRequestedResult::Invalid("missing".into())
        );
        assert_eq!(
            resolve_requested_repositories(&available, &["web".into()], "/work/Projects", false),
            ResolveRequestedResult::Ambiguous {
                input: "web".into(),
                candidates: vec!["legacy/web".into(), "packages/web".into()],
            }
        );
    }

    #[test]
    fn detects_worktree_gitdir_pointers_and_broken_stderr() {
        assert!(is_worktree_gitdir_pointer("/repo/.git/worktrees/step-1"));
        assert!(is_worktree_gitdir_pointer(
            "C:\\repo\\.git\\modules\\vendor\\worktrees\\wt-1\\"
        ));
        assert!(!is_worktree_gitdir_pointer(
            "/repo/.git/worktrees/wt-1/modules/vendor"
        ));
        assert!(stderr_mentions_broken_worktree(
            "fatal: not a git repository: /repo/.git/worktrees/missing\n"
        ));
        assert!(!stderr_mentions_broken_worktree(
            "fatal: not a git repository (or any of the parent directories): .git\n"
        ));
    }

    #[test]
    fn formats_suffixed_branch_names_and_detects_concurrent_add_errors() {
        let long = "b".repeat(100);
        assert_eq!(
            name_with_suffix(&long, "2"),
            format!("{}-2", "b".repeat(98))
        );
        assert_eq!(
            name_with_suffix("kettu/busy", "abcdef"),
            "kettu/busy-abcdef"
        );
        assert_eq!(
            name_with_suffix(&format!("{}-", "a".repeat(97)), "2"),
            format!("{}-2", "a".repeat(97))
        );

        assert!(is_branch_made_meanwhile(
            "fatal: a branch named 'kettu/demo' already exists\n"
        ));
        assert!(is_branch_made_meanwhile(
            "fatal: cannot lock ref 'refs/heads/kettu/demo': File exists\n"
        ));
        assert!(!is_branch_made_meanwhile(
            "fatal: could not create leading directories: No space left on device\n"
        ));

        assert_eq!(
            extract_unreadable_worktree_id(
                "fatal: failed to read '/repo/.git/worktrees/theirs/commondir'\n"
            ),
            Some("theirs".to_owned())
        );
        assert_eq!(
            extract_unreadable_worktree_id(
                "fatal: failed to read 'C:\\repo\\.git\\worktrees\\win-wt\\commondir': invalid\n"
            ),
            Some("win-wt".to_owned())
        );
        assert_eq!(
            extract_unreadable_worktree_id("fatal: failed to read '/repo/.git/HEAD'\n"),
            None
        );
    }
}
