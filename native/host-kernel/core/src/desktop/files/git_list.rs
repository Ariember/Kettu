//! Native read-only Git file tree listing and content search for `desktop::files`.
//!
//! Mirrors `FilesService.listGit` and `FilesService.search` in `src/agent-host/files.ts`,
//! `native/host-kernel/src/file_list.rs`, and `native/host-kernel/src/files.rs` (`parse_grep`),
//! using `--no-optional-locks` + `GIT_OPTIONAL_LOCKS=0` so neither `.git/index` nor file
//! watchers are disturbed.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::git_read::{
    resolve_repo_dirs, run_git_check_ignore, try_run_git_ro, try_run_git_ro_status,
};
use super::{
    CanonicalRoot, FILE_MATCH_CHARS, FILE_SEARCH_LIMIT, LinkKind, SEARCH_RESPONSE_MAX_BYTES,
    WalkFileList, classify_symlink, cmp_utf16, collect_partial_folders, current_cap,
    format_match_preview, is_dir_entry_symlink, is_git_dir_name, is_safe_path, is_sensitive_file,
    is_skipped_walk_dir, is_symlink_or_reparse, path_depth, read_dir_snapshot, sanitize_match_text,
    select_fair_paths, sorted_unique, validate_root,
};

const IGNORE_BATCH: usize = 100;
const MAX_NESTED_REPO_DEPTH: usize = 4;
const FOLDER_SCAN_BUDGET: i64 = 20_000;

fn top_segment(relative: &str) -> &str {
    relative.find('/').map_or("", |slash| &relative[..slash])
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

fn split_tagged_ignored(tagged: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for entry in tagged {
        if let Some(folder) = entry.strip_suffix('/') {
            folders.push(folder.to_owned());
        } else {
            files.push(entry);
        }
    }
    (files, folders)
}

fn merge_ignored(
    own_files: &[String],
    own_folders: &[String],
    nested_files: &[String],
    nested_folders: &[String],
    limit: usize,
) -> (Vec<String>, Vec<String>, bool) {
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
            return (files, folders, true);
        }
        if let Some(folder) = entry.strip_suffix('/') {
            folders.push(folder.to_owned());
        } else {
            files.push(entry);
        }
    }
    (files, folders, false)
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

fn git_directory(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for name in relative.split('/') {
        if matches!(name, "" | "." | "..") || (cfg!(windows) && name.contains(['\\', ':'])) {
            return None;
        }
        path.push(name);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_dir() || is_symlink_or_reparse(&meta) {
            return None;
        }
    }
    Some(path)
}

fn scan_empty_folders(
    root: &Path,
    candidates: &[&str],
    max_depth: usize,
    folder_limit: usize,
    folder_scan: i64,
) -> Vec<String> {
    struct State {
        found: Vec<String>,
        budget: i64,
        max_depth: usize,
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
                self.found.push(folder.to_owned());
                return;
            }
            if depth >= self.max_depth || snapshot.has_git {
                return;
            }
            snapshot.entries.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));
            for (name, ft) in snapshot.entries {
                if self.full() {
                    return;
                }
                if !is_dir_entry_symlink(dir_path, &name, &ft)
                    && ft.is_dir()
                    && !is_skipped_walk_dir(&name)
                {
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
                    .map(str::to_owned)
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

fn filter_ignored_folders(
    root: &Path,
    candidates: Vec<String>,
) -> Result<Vec<String>, &'static str> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut ignored = HashSet::new();
    for batch in candidates.chunks(IGNORE_BATCH) {
        let refs: Vec<&str> = batch.iter().map(String::as_str).collect();
        match run_git_check_ignore(root, &refs)? {
            Some(stdout) => {
                for entry in stdout.split('\0') {
                    if !entry.is_empty() {
                        ignored.insert(entry.trim_end_matches('/').to_owned());
                    }
                }
            }
            None => {
                for folder in batch {
                    ignored.insert(folder.clone());
                }
            }
        }
    }
    Ok(candidates
        .into_iter()
        .filter(|folder| !ignored.contains(folder))
        .collect())
}

fn list_root_children(
    canonical_root: &CanonicalRoot,
    limit: usize,
) -> Result<(Vec<String>, Vec<String>, Vec<String>, bool), &'static str> {
    let mut snapshot = read_dir_snapshot(&canonical_root.path).map_err(|err| {
        if super::is_gone_error(&err) {
            "project_unavailable"
        } else {
            "request_failed"
        }
    })?;
    snapshot.entries.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));
    let mut files = Vec::new();
    let mut folders = Vec::new();
    let mut external_symlinks = Vec::new();
    let mut truncated = snapshot.skipped_invalid_name;

    for (name, ft) in snapshot.entries {
        if is_git_dir_name(&name) {
            continue;
        }
        let kind = if is_dir_entry_symlink(&canonical_root.path, &name, &ft) {
            classify_symlink(&canonical_root.key, &canonical_root.path.join(&name))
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
            truncated = true;
            break;
        }
        match kind {
            LinkKind::File => files.push(name),
            LinkKind::Folder => folders.push(name),
            LinkKind::ExternalFolder => external_symlinks.push(name),
        }
    }
    Ok((files, folders, external_symlinks, truncated))
}

struct GitListWithMeta {
    list: WalkFileList,
    root_truncated: bool,
}

fn list_git_recursive(
    canonical_root: &CanonicalRoot,
    limit: usize,
    folder_limit: usize,
    max_depth: usize,
    depth: usize,
) -> Result<Option<GitListWithMeta>, &'static str> {
    if resolve_repo_dirs(&canonical_root.path)?.is_none() {
        return Ok(None);
    }

    let Some(cached) = try_run_git_ro(&canonical_root.path, &["ls-files", "-z", "--stage"])? else {
        return Ok(None);
    };
    let Some(extra) = try_run_git_ro(
        &canonical_root.path,
        &["ls-files", "-z", "--others", "--exclude-standard"],
    )?
    else {
        return Ok(None);
    };
    let Some(gone) = try_run_git_ro(&canonical_root.path, &["ls-files", "-z", "--deleted"])? else {
        return Ok(None);
    };
    let Some(folders) = try_run_git_ro(
        &canonical_root.path,
        &[
            "ls-files",
            "-z",
            "--others",
            "--directory",
            "--exclude-standard",
        ],
    )?
    else {
        return Ok(None);
    };
    let Some(ignored) = try_run_git_ro(
        &canonical_root.path,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--directory",
            "--exclude-standard",
        ],
    )?
    else {
        return Ok(None);
    };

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
            if file_path != "." && !file_path.split('/').any(|seg| seg == "..") {
                nested_raw.push(file_path.to_owned());
            }
            continue;
        }
        raw_files.push(file_path.to_owned());
    }

    for entry in extra.split('\0') {
        if entry.is_empty() {
            continue;
        }
        if let Some(prefix) = entry.strip_suffix('/') {
            if !prefix.is_empty() && prefix != "." && !prefix.split('/').any(|seg| seg == "..") {
                nested_raw.push(prefix.to_owned());
            }
            continue;
        }
        if !missing.contains(entry) {
            raw_files.push(entry.to_owned());
        }
    }

    let own_paths = sorted_unique(raw_files);
    let nested = sorted_unique(nested_raw);

    let emptied = folders_without(&gone, &own_paths);
    let mut empty_inputs: Vec<&str> = folders.split('\0').collect();
    empty_inputs.extend(emptied);
    let empty_candidates = scan_empty_folders(
        &canonical_root.path,
        &empty_inputs,
        max_depth,
        folder_limit,
        FOLDER_SCAN_BUDGET,
    );
    let empty = filter_ignored_folders(&canonical_root.path, empty_candidates)?;

    if depth == 0 && ignored.split('\0').any(|entry| entry == "./") {
        let paths_truncated = own_paths.len() > limit;
        let (kept, dropped) = if paths_truncated {
            (own_paths[..limit].to_vec(), own_paths[limit..].to_vec())
        } else {
            (own_paths, Vec::new())
        };
        let (own_files, own_folders, own_ext, own_trunc) =
            list_root_children(canonical_root, limit)?;
        let partial = collect_partial_folders(&kept, &empty, &dropped, &[], folder_limit);
        let root_truncated = dropped.iter().any(|p| !p.contains('/')) || own_trunc;
        return Ok(Some(GitListWithMeta {
            list: WalkFileList {
                paths: kept,
                folders: empty,
                ignored: Some(own_files),
                ignored_folders: Some(own_folders),
                partial_folders: (!partial.is_empty()).then_some(partial),
                external_symlinks: (!own_ext.is_empty()).then_some(own_ext),
                truncated: paths_truncated || own_trunc,
            },
            root_truncated,
        }));
    }

    if nested.is_empty() || depth >= MAX_NESTED_REPO_DEPTH {
        let own_over_limit = own_paths.len() > limit;
        let nested_truncated = !nested.is_empty() && own_over_limit;
        let extra_partial = if nested_truncated { nested } else { Vec::new() };
        let selected = if own_over_limit {
            select_fair_paths(group_by_top_segment(&own_paths), limit)
        } else {
            super::FairSelection {
                paths: own_paths,
                dropped: Vec::new(),
                truncated: false,
            }
        };
        let partial = collect_partial_folders(
            &selected.paths,
            &empty,
            &selected.dropped,
            &extra_partial,
            folder_limit,
        );
        let ignored_budget = limit.saturating_sub(selected.paths.len());
        let (own_ignored_tagged, own_ignored_trunc) =
            ignored_entries_tagged(&ignored, ignored_budget);
        let (ign_files, ign_folders) = split_tagged_ignored(own_ignored_tagged);
        let root_truncated = selected.dropped.iter().any(|p| !p.contains('/'));
        return Ok(Some(GitListWithMeta {
            list: WalkFileList {
                paths: selected.paths,
                folders: empty,
                ignored: Some(ign_files),
                ignored_folders: Some(ign_folders),
                partial_folders: (!partial.is_empty()).then_some(partial),
                external_symlinks: None,
                truncated: selected.truncated || nested_truncated || own_ignored_trunc,
            },
            root_truncated,
        }));
    }

    let own_groups = group_by_top_segment(&own_paths);
    let own_overflow_count = own_groups.iter().filter(|g| g.len() > limit).count();
    let sub_limit = limit.min(current_cap(limit, own_overflow_count));
    let (own_ignored_tagged, own_ignored_over_limit) = ignored_entries_tagged(&ignored, limit);

    let mut all_groups = own_groups;
    let mut nested_folders = Vec::new();
    let mut nested_ignored_files = Vec::new();
    let mut nested_ignored_folders = Vec::new();
    let mut nested_partial_folders = Vec::new();
    let mut nested_external_symlinks = Vec::new();
    let mut nested_truncated = false;

    for prefix in nested {
        let Some(sub_dir) = git_directory(&canonical_root.path, &prefix) else {
            continue;
        };
        let Ok(sub_canon) = validate_root(&sub_dir) else {
            continue;
        };
        let has_git = fs::symlink_metadata(sub_dir.join(".git")).is_ok();
        let sub_res = if has_git {
            list_git_recursive(&sub_canon, sub_limit, folder_limit, max_depth, depth + 1)
                .ok()
                .flatten()
                .or_else(|| {
                    super::walk_project_at_depth(
                        &sub_canon,
                        sub_limit,
                        folder_limit,
                        max_depth,
                        depth + 1,
                    )
                    .ok()
                    .map(|list| GitListWithMeta {
                        list,
                        root_truncated: false,
                    })
                })
        } else {
            super::walk_project_at_depth(&sub_canon, sub_limit, folder_limit, max_depth, depth + 1)
                .ok()
                .map(|list| GitListWithMeta {
                    list,
                    root_truncated: false,
                })
        };
        let Some(GitListWithMeta {
            list: sub,
            root_truncated: sub_root_trunc,
        }) = sub_res
        else {
            continue;
        };

        let has_paths = !sub.paths.is_empty();
        let has_folders = !sub.folders.is_empty();
        let has_ignored = sub.ignored.as_ref().is_some_and(|v| !v.is_empty());
        let has_ignored_folders = sub.ignored_folders.as_ref().is_some_and(|v| !v.is_empty());
        let has_partial = sub.partial_folders.as_ref().is_some_and(|v| !v.is_empty());
        let has_ext = sub
            .external_symlinks
            .as_ref()
            .is_some_and(|v| !v.is_empty());

        if has_paths {
            all_groups.push(
                sub.paths
                    .into_iter()
                    .map(|p| format!("{prefix}/{p}"))
                    .collect(),
            );
        }
        for f in sub.folders {
            nested_folders.push(format!("{prefix}/{f}"));
        }
        if let Some(ign) = sub.ignored {
            for p in ign {
                nested_ignored_files.push(format!("{prefix}/{p}"));
            }
        }
        if let Some(ign_f) = sub.ignored_folders {
            for f in ign_f {
                nested_ignored_folders.push(format!("{prefix}/{f}"));
            }
        }
        if sub_root_trunc {
            nested_partial_folders.push(prefix.clone());
        } else if let Some(part) = sub.partial_folders {
            for f in part {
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
            && !has_partial
            && !has_ext
            && !sub_root_trunc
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
        let mut merged = empty;
        merged.extend(nested_folders);
        let mut sorted = sorted_unique(merged);
        sorted.truncate(folder_limit);
        sorted
    } else {
        empty
    };

    let partial = collect_partial_folders(
        &kept,
        &all_folders,
        &selected.dropped,
        &nested_partial_folders,
        folder_limit,
    );
    let all_ext = if !nested_external_symlinks.is_empty() {
        let mut sorted = sorted_unique(nested_external_symlinks);
        sorted.truncate(folder_limit);
        (!sorted.is_empty()).then_some(sorted)
    } else {
        None
    };

    let ignored_budget = limit.saturating_sub(kept.len());
    let own_ignored_trunc = own_ignored_over_limit || own_ignored_tagged.len() > ignored_budget;
    let take_own = own_ignored_tagged.len().min(ignored_budget);
    let (own_ign_files, own_ign_folders) =
        split_tagged_ignored(own_ignored_tagged.into_iter().take(take_own).collect());

    let (final_ign_files, final_ign_folders, merged_ign_trunc) =
        if nested_ignored_files.is_empty() && nested_ignored_folders.is_empty() {
            (own_ign_files, own_ign_folders, false)
        } else {
            merge_ignored(
                &own_ign_files,
                &own_ign_folders,
                &nested_ignored_files,
                &nested_ignored_folders,
                ignored_budget,
            )
        };
    let root_truncated = selected.dropped.iter().any(|p| !p.contains('/'));

    Ok(Some(GitListWithMeta {
        list: WalkFileList {
            paths: kept,
            folders: all_folders,
            ignored: Some(final_ign_files),
            ignored_folders: Some(final_ign_folders),
            partial_folders: (!partial.is_empty()).then_some(partial),
            external_symlinks: all_ext,
            truncated: truncated_paths || own_ignored_trunc || merged_ign_trunc,
        },
        root_truncated,
    }))
}

pub(super) fn list_git_project(
    canonical_root: &CanonicalRoot,
    limit: usize,
    folder_limit: usize,
    max_depth: usize,
) -> Result<Option<WalkFileList>, &'static str> {
    list_git_project_at_depth(canonical_root, limit, folder_limit, max_depth, 0)
}

pub(super) fn list_git_project_at_depth(
    canonical_root: &CanonicalRoot,
    limit: usize,
    folder_limit: usize,
    max_depth: usize,
    depth: usize,
) -> Result<Option<WalkFileList>, &'static str> {
    Ok(
        list_git_recursive(canonical_root, limit, folder_limit, max_depth, depth)?
            .map(|res| res.list),
    )
}

/// Runs read-only `git grep` for literal case-insensitive content search inside a Git repo,
/// mirroring `FilesService.search` (`src/agent-host/files.ts`) and `projectSearch`
/// (`native/desktop/preview/live-files.ts`). Returns `Ok(None)` when `git` is unavailable or
/// the directory is not a valid git repository so callers fall back to bounded file scanning.
pub(super) fn search_git_project(
    canonical_root: &CanonicalRoot,
    query: &str,
) -> Result<Option<Value>, &'static str> {
    if resolve_repo_dirs(&canonical_root.path)?.is_none() {
        return Ok(None);
    }

    let Some(out) = try_run_git_ro_status(
        &canonical_root.path,
        &[
            "grep",
            "-z",
            "-n",
            "-I",
            "-i",
            "-F",
            "--untracked",
            "--exclude-standard",
            "--no-color",
            "-e",
            query,
            "--",
        ],
        true,
    )?
    else {
        return Ok(None);
    };

    if !out.truncated && out.code == Some(1) {
        return Ok(Some(json!({
            "matches": [],
            "truncated": false,
        })));
    }
    if !out.truncated && out.code != Some(0) {
        // Exit code 128 indicates a non-repository directory (such as a stub `.git`); fall back.
        if out.code == Some(128) {
            return Ok(None);
        }
        return Err("request_failed");
    }

    let lower_query = query.to_lowercase();
    let mut matches: Vec<Value> = Vec::new();
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    let mut truncated = out.truncated;
    let mut remaining_wire_bytes = SEARCH_RESPONSE_MAX_BYTES;

    let bytes = out.stdout.as_bytes();
    let mut start = 0usize;
    while start < bytes.len() {
        let Some(rel_end) = memchr::memchr(b'\n', &bytes[start..]) else {
            if out.truncated {
                break;
            }
            let record = &out.stdout[start..];
            if push_grep_record(
                record,
                &lower_query,
                &mut seen,
                &mut matches,
                &mut remaining_wire_bytes,
                &mut truncated,
            ) {
                break;
            }
            break;
        };
        let end = start + rel_end;
        let record = &out.stdout[start..end];
        start = end + 1;
        if record.is_empty() {
            continue;
        }
        if push_grep_record(
            record,
            &lower_query,
            &mut seen,
            &mut matches,
            &mut remaining_wire_bytes,
            &mut truncated,
        ) {
            break;
        }
    }

    Ok(Some(json!({
        "matches": matches,
        "truncated": truncated,
    })))
}

/// Returns `true` when the caller should stop scanning due to limit/budget truncation.
fn push_grep_record(
    record: &str,
    lower_query: &str,
    seen: &mut HashSet<(String, u64)>,
    matches: &mut Vec<Value>,
    remaining_wire_bytes: &mut usize,
    truncated: &mut bool,
) -> bool {
    let Some(first_nul) = record.find('\0') else {
        return false;
    };
    let path = &record[..first_nul];
    let after_path = &record[first_nul + 1..];
    let Some(second_nul) = after_path.find('\0') else {
        return false;
    };
    let line_str = &after_path[..second_nul];
    let Ok(line_num) = line_str.parse::<u64>() else {
        return false;
    };
    if line_num == 0 {
        return false;
    }
    if !is_safe_path(path) || is_sensitive_file(path) {
        return false;
    }
    let key = (path.to_owned(), line_num);
    if !seen.insert(key) {
        return false;
    }
    if matches.len() >= FILE_SEARCH_LIMIT {
        *truncated = true;
        return true;
    }
    let raw_text = &after_path[second_nul + 1..];
    let preview = format_match_preview(raw_text, lower_query, FILE_MATCH_CHARS);
    let sanitized = sanitize_match_text(&preview);
    let cost = path.len() + sanitized.len() + 16;
    if cost > *remaining_wire_bytes {
        *truncated = true;
        return true;
    }
    *remaining_wire_bytes -= cost;
    matches.push(json!({
        "path": path,
        "line": line_num,
        "text": sanitized,
    }));
    false
}
