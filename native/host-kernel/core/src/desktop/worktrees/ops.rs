//! Local Git worktree mutation primitives: base resolution, saved-commit protection,
//! atomic rollback, safe removal, multi-repo `addRepository`, creation, recovery, and
//! external linked-worktree resolution.
//!
//! Mirrors `native/host-kernel/src/worktrees/ops.rs`, `rollback.rs`, and `saved_commits.rs`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use time::OffsetDateTime;

use super::copy::copy_local_files;
use super::git_inspect::{
    COMMAND_TIMEOUT, GitOutput, WORKTREE_ADD_TIMEOUT, WORKTREE_REMOVE_TIMEOUT, WorktreeInspection,
    WorktreeRepoInspection, branch_head, ensure_repo_safe, entry_of,
    extract_unreadable_worktree_id, inspect_worktree, is_ancestor, is_branch_made_meanwhile,
    is_commit_oid, is_retryable_worktree_remove_error, is_safe_leftover_dir, list_worktrees,
    read_dot_git_pointer, resolve_commit, revision_count, run_git, run_git_mut, same_inspection,
    verify_dot_git, verify_mutual_worktree_links,
};
use super::layout::{
    DEFAULT_REMOVE_RETRY_DELAYS_MS, PrepareTargetStatus, RepoPathMapping, SelectRepositoriesResult,
    WORKTREE_DEFAULT_REPO_LIMIT, compute_task_folder_layout, ensure_worktree_root,
    group_by_nesting_layers, has_nested_child, infer_task_folder_project_root, prepare_add_target,
    remove_container_safely_with_retry, resolve_added_repository_path,
    select_worktree_repositories, share_plain_entries, sort_deepest_first,
};
use super::paths::{
    base_ref_problem, branch_problem, canonicalize_clean, dirname_for_platform, fold_ref,
    folder_name, folder_name_for, is_existing_dir, is_inside, is_node_absolute,
    is_symlink_or_junction, join_path, name_with_suffix, path_key, relative_path, resolve_git_path,
    resolve_path, resolve_relative, same_path, sha256_hex_prefix8, task_folder_name_for,
};
use super::state::{AgentDirCopy, DefaultRepositoriesSetting, StoredWorktree, StoredWorktreeRepo};

const SAVED_REFS: &str = "refs/kettu/removed/";
const SAVED_COMMITS_DAYS: i64 = 30;
const DAY_SECS: i64 = 86_400;
const MAX_SUFFIX: usize = 100;
const RANDOM_SUFFIXES: usize = 5;
const MAX_LOST_NAMES: usize = 20;
const DEFAULT_ADD_RETRY_DELAYS_MS: &[u64] = &[150, 400];

static FALLBACK_SUFFIX_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub(super) enum WorktreeOpError {
    InvalidRequest,
    Conflict,
    NotFound,
    Restricted,
    GitRefused(String),
    Failed,
}

impl WorktreeOpError {
    pub(super) fn into_code(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::Conflict => "conflict",
            Self::NotFound => "not_found",
            Self::Restricted => "operation_restricted",
            Self::GitRefused(_) | Self::Failed => "request_failed",
        }
    }
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), WorktreeOpError> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        Err(WorktreeOpError::GitRefused(
            "Worktree operation was cancelled".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn map_pre_err(code: &'static str) -> WorktreeOpError {
    match code {
        "invalid_request" => WorktreeOpError::InvalidRequest,
        "conflict" => WorktreeOpError::Conflict,
        "not_found" => WorktreeOpError::NotFound,
        "operation_restricted" => WorktreeOpError::Restricted,
        _ => WorktreeOpError::Failed,
    }
}

fn git_failure_message(label: &str, out: &GitOutput) -> String {
    let detail = if !out.stderr.trim().is_empty() {
        out.stderr.trim()
    } else if !out.stdout.trim().is_empty() {
        out.stdout.trim()
    } else {
        "command failed"
    };
    format!("{label}: {detail}")
}

// ---------------------------------------------------------------------------
// Base resolution
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct ResolvedBase {
    pub(super) base: String,
    pub(super) base_oid: String,
}

#[derive(Debug, Clone)]
struct RepoBaseResolution {
    repo: String,
    base: String,
    base_oid: String,
    matched_preferred: bool,
}

fn is_inside_work_tree(repo: &str) -> bool {
    run_git(
        Path::new(repo),
        &["rev-parse", "--is-inside-work-tree"],
        COMMAND_TIMEOUT,
    )
    .ok()
    .is_some_and(|r| r.ok() && r.stdout.trim() == "true")
}

fn symbolic_ref_short(repo: &str, name: &str) -> Option<String> {
    let res = run_git(
        Path::new(repo),
        &["symbolic-ref", "--quiet", "--short", name],
        COMMAND_TIMEOUT,
    )
    .ok()?;
    if !res.ok() {
        return None;
    }
    let trimmed = res.stdout.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn primary_remote(repo: &str) -> Option<String> {
    let res = run_git(Path::new(repo), &["remote"], COMMAND_TIMEOUT).ok()?;
    if !res.ok() {
        return None;
    }
    let remotes: Vec<&str> = res
        .stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if remotes.contains(&"origin") {
        Some("origin".to_owned())
    } else if remotes.len() == 1 {
        Some(remotes[0].to_owned())
    } else {
        None
    }
}

fn pick_local_or_remote(
    repo: &str,
    branch_name: &str,
    remote: Option<&str>,
) -> Result<Option<ResolvedBase>, WorktreeOpError> {
    let local_oid =
        resolve_commit(repo, &format!("refs/heads/{branch_name}")).map_err(map_pre_err)?;
    let remote_oid = match remote {
        Some(r) => {
            resolve_commit(repo, &format!("refs/remotes/{r}/{branch_name}")).map_err(map_pre_err)?
        }
        None => None,
    };

    if let (Some(l_oid), Some(r_oid), Some(rem)) = (&local_oid, &remote_oid, remote) {
        if l_oid == r_oid {
            return Ok(Some(ResolvedBase {
                base: branch_name.to_owned(),
                base_oid: l_oid.clone(),
            }));
        }
        if is_ancestor(repo, l_oid, r_oid).unwrap_or(false) {
            return Ok(Some(ResolvedBase {
                base: format!("{rem}/{branch_name}"),
                base_oid: r_oid.clone(),
            }));
        }
        if is_ancestor(repo, r_oid, l_oid).unwrap_or(false) {
            return Ok(Some(ResolvedBase {
                base: branch_name.to_owned(),
                base_oid: l_oid.clone(),
            }));
        }
        return Ok(Some(ResolvedBase {
            base: format!("{rem}/{branch_name}"),
            base_oid: r_oid.clone(),
        }));
    }
    if let (Some(r_oid), Some(rem)) = (remote_oid, remote) {
        return Ok(Some(ResolvedBase {
            base: format!("{rem}/{branch_name}"),
            base_oid: r_oid,
        }));
    }
    if let Some(l_oid) = local_oid {
        return Ok(Some(ResolvedBase {
            base: branch_name.to_owned(),
            base_oid: l_oid,
        }));
    }
    Ok(None)
}

fn resolve_default_base(repo: &str) -> Result<Option<ResolvedBase>, WorktreeOpError> {
    if !is_inside_work_tree(repo) {
        return Ok(None);
    }
    let remote = primary_remote(repo);
    if let Some(ref rem) = remote {
        let sym_ref = format!("refs/remotes/{rem}/HEAD");
        if let Ok(sym) = run_git(
            Path::new(repo),
            &["symbolic-ref", "--quiet", &sym_ref],
            COMMAND_TIMEOUT,
        ) && sym.ok()
        {
            let target = sym.stdout.trim();
            let prefix = format!("refs/remotes/{rem}/");
            if let Some(branch_name) = target.strip_prefix(&prefix)
                && !branch_name.is_empty()
                && let Some(found) = pick_local_or_remote(repo, branch_name, Some(rem))?
            {
                return Ok(Some(found));
            }
        }
    }
    for candidate in ["main", "master"] {
        if let Some(found) = pick_local_or_remote(repo, candidate, remote.as_deref())? {
            return Ok(Some(found));
        }
    }
    if let Some(head_branch) = symbolic_ref_short(repo, "HEAD")
        && let Some(oid) =
            resolve_commit(repo, &format!("refs/heads/{head_branch}")).map_err(map_pre_err)?
    {
        return Ok(Some(ResolvedBase {
            base: head_branch,
            base_oid: oid,
        }));
    }
    if let Some(head_oid) = resolve_commit(repo, "HEAD").map_err(map_pre_err)? {
        return Ok(Some(ResolvedBase {
            base: "HEAD".to_owned(),
            base_oid: head_oid,
        }));
    }
    Ok(None)
}

fn resolve_current_or_default_base(repo: &str) -> Result<Option<ResolvedBase>, WorktreeOpError> {
    if !is_inside_work_tree(repo) {
        return Ok(None);
    }
    if let Some(head_branch) = symbolic_ref_short(repo, "HEAD")
        && let Some(oid) =
            resolve_commit(repo, &format!("refs/heads/{head_branch}")).map_err(map_pre_err)?
    {
        return Ok(Some(ResolvedBase {
            base: head_branch,
            base_oid: oid,
        }));
    }
    resolve_default_base(repo)
}

fn resolve_explicit_base(
    repo: &str,
    raw_base: &str,
) -> Result<Option<ResolvedBase>, WorktreeOpError> {
    if base_ref_problem(raw_base).is_some() {
        return Err(WorktreeOpError::InvalidRequest);
    }
    if raw_base == "HEAD" {
        if let Some(head_branch) = symbolic_ref_short(repo, "HEAD")
            && let Some(oid) =
                resolve_commit(repo, &format!("refs/heads/{head_branch}")).map_err(map_pre_err)?
        {
            return Ok(Some(ResolvedBase {
                base: head_branch,
                base_oid: oid,
            }));
        }
        return Ok(resolve_commit(repo, "HEAD")
            .map_err(map_pre_err)?
            .map(|oid| ResolvedBase {
                base: "HEAD".to_owned(),
                base_oid: oid,
            }));
    }
    if raw_base.starts_with("refs/") {
        return Ok(resolve_commit(repo, raw_base)
            .map_err(map_pre_err)?
            .map(|oid| ResolvedBase {
                base: raw_base.to_owned(),
                base_oid: oid,
            }));
    }
    if let Some(local_oid) =
        resolve_commit(repo, &format!("refs/heads/{raw_base}")).map_err(map_pre_err)?
    {
        return Ok(Some(ResolvedBase {
            base: raw_base.to_owned(),
            base_oid: local_oid,
        }));
    }
    if let Some(remote_direct) =
        resolve_commit(repo, &format!("refs/remotes/{raw_base}")).map_err(map_pre_err)?
    {
        return Ok(Some(ResolvedBase {
            base: raw_base.to_owned(),
            base_oid: remote_direct,
        }));
    }
    if let Some(remote) = primary_remote(repo) {
        let prefixed = format!("{remote}/{raw_base}");
        if let Some(remote_oid) =
            resolve_commit(repo, &format!("refs/remotes/{prefixed}")).map_err(map_pre_err)?
        {
            return Ok(Some(ResolvedBase {
                base: prefixed,
                base_oid: remote_oid,
            }));
        }
    }
    Ok(resolve_commit(repo, raw_base)
        .map_err(map_pre_err)?
        .map(|oid| ResolvedBase {
            base: raw_base.to_owned(),
            base_oid: oid,
        }))
}

fn resolve_repo_base(
    repo: &str,
    preferred: Option<&str>,
) -> Result<RepoBaseResolution, WorktreeOpError> {
    if let Some(pref) = preferred
        && let Some(matched) = resolve_explicit_base(repo, pref)?
    {
        return Ok(RepoBaseResolution {
            repo: repo.to_owned(),
            base: matched.base,
            base_oid: matched.base_oid,
            matched_preferred: true,
        });
    }
    if let Some(resolved) = resolve_current_or_default_base(repo)? {
        return Ok(RepoBaseResolution {
            repo: repo.to_owned(),
            base: resolved.base,
            base_oid: resolved.base_oid,
            matched_preferred: false,
        });
    }
    Err(WorktreeOpError::InvalidRequest)
}

// ---------------------------------------------------------------------------
// Saved commits protection (`refs/kettu/removed/*`)
// ---------------------------------------------------------------------------

fn format_utc_stamp(unix_secs: i64) -> Result<String, WorktreeOpError> {
    let dt = OffsetDateTime::from_unix_timestamp(unix_secs).map_err(|_| WorktreeOpError::Failed)?;
    Ok(format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        dt.year(),
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    ))
}

fn saved_ref_name(now_secs: i64, branch: &str, oid: &str) -> Result<String, WorktreeOpError> {
    let stamp = format_utc_stamp(now_secs)?;
    let mut name = String::new();
    for c in branch.chars() {
        if name.len() == 60 {
            break;
        }
        if c.is_ascii_alphanumeric() || c == '_' {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    if !name.is_empty() && !name.ends_with('-') {
        name.push('-');
    }
    Ok(format!("{SAVED_REFS}{stamp}-{name}{}", &oid[..12]))
}

fn saved_stamp<'a>(reference: &'a str, oid: &str) -> Option<&'a str> {
    let name = reference.strip_prefix(SAVED_REFS)?;
    let (stamp, suffix) = name.split_once('-')?;
    if stamp.len() != 16
        || !stamp.bytes().enumerate().all(|(i, b)| match i {
            8 => b == b'T',
            15 => b == b'Z',
            _ => b.is_ascii_digit(),
        })
        || !is_commit_oid(oid)
        || suffix.rsplit('-').next()? != &oid[..12]
    {
        return None;
    }
    Some(stamp)
}

fn drop_saved_refs(
    repo: &str,
    now_secs: i64,
    replaced: Option<(&str, &str)>,
) -> Result<(), WorktreeOpError> {
    let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
    if let Some((oid, _)) = replaced {
        args.extend(["--points-at", oid]);
    }
    args.push(SAVED_REFS);
    let out = run_git_mut(Path::new(repo), &args, COMMAND_TIMEOUT, None)
        .map_err(|_| WorktreeOpError::Failed)?;
    if !out.ok() {
        return Ok(());
    }
    let oldest = format_utc_stamp(now_secs.saturating_sub(SAVED_COMMITS_DAYS * DAY_SECS))?;
    for line in out.stdout.lines() {
        let Some((oid, reference)) = line.split_once(' ') else {
            continue;
        };
        let Some(stamp) = saved_stamp(reference, oid) else {
            continue;
        };
        let expired = match replaced {
            Some((old_oid, current)) => oid == old_oid && reference != current,
            None => stamp < oldest.as_str(),
        };
        if expired {
            let _ = run_git_mut(
                Path::new(repo),
                &["update-ref", "-d", reference, oid],
                COMMAND_TIMEOUT,
                None,
            );
        }
    }
    Ok(())
}

struct LeavingCommit<'a> {
    oid: &'a str,
    branch: &'a str,
    goes: bool,
}

fn keep_before_removal(
    repo: &str,
    target: &str,
    branch: &str,
    head: Option<&str>,
    checkout: Option<&str>,
    merged: bool,
    delete_branch: bool,
    is_windows: bool,
) -> Result<(), WorktreeOpError> {
    if !is_existing_dir(repo) {
        return Ok(());
    }
    let own = entry_of(repo, target, is_windows).map_err(|_| WorktreeOpError::Failed)?;
    if own.as_ref().and_then(|e| e.head.as_deref()) != checkout {
        return Err(WorktreeOpError::Conflict);
    }
    let mut leaving = Vec::new();
    if let Some(oid) = head
        && delete_branch
        && merged
    {
        leaving.push(LeavingCommit {
            oid,
            branch,
            goes: true,
        });
    }
    if let Some(oid) = checkout {
        let checkout_branch = own
            .as_ref()
            .and_then(|e| e.branch.as_deref())
            .unwrap_or(branch);
        leaving.push(LeavingCommit {
            oid,
            branch: checkout_branch,
            goes: false,
        });
    }

    let exclude = leaving
        .iter()
        .find(|e| e.goes)
        .map(|e| format!("--exclude={}", e.branch));
    let mut excluded = Vec::new();
    if let Some(ref ex) = exclude {
        excluded.push(ex.as_str());
    }
    excluded.extend(["--branches", "--tags"]);

    let now_secs = OffsetDateTime::now_utc().unix_timestamp();
    let mut seen = HashSet::new();
    for entry in &leaving {
        if !seen.insert(entry.oid) {
            continue;
        }
        if !is_commit_oid(entry.oid) {
            return Err(WorktreeOpError::Conflict);
        }
        let count =
            revision_count(repo, entry.oid, &excluded).map_err(|_| WorktreeOpError::Failed)?;
        if count == 0 {
            continue;
        }
        let reference = saved_ref_name(now_secs, entry.branch, entry.oid)?;
        let res = run_git_mut(
            Path::new(repo),
            &[
                "update-ref",
                "-m",
                "kettu: removed worktree",
                &reference,
                entry.oid,
            ],
            COMMAND_TIMEOUT,
            None,
        )
        .map_err(|_| WorktreeOpError::Failed)?;
        if !res.ok() {
            return Err(WorktreeOpError::GitRefused(git_failure_message(
                "git update-ref",
                &res,
            )));
        }
        let _ = drop_saved_refs(repo, now_secs, Some((entry.oid, &reference)));
    }
    let _ = drop_saved_refs(repo, now_secs, None);
    Ok(())
}

// ---------------------------------------------------------------------------
// Pre-add state capture, retry, and atomic rollback
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct RollbackWorktreeTarget {
    pub(super) repo: String,
    pub(super) path: String,
    pub(super) base_oid: String,
    pub(super) branch_existed_before: bool,
    pub(super) worktree_registered_before: bool,
    pub(super) dir_existed_before: bool,
    pub(super) worktree_add_succeeded: bool,
    pub(super) restore_empty_dir: bool,
}

fn capture_pre_add_state(
    repo_path: &str,
    branch: &str,
    target_path: &str,
    base_oid: &str,
    restore_empty_dir: bool,
    is_windows: bool,
) -> RollbackWorktreeTarget {
    let canonical_target = canonicalize_clean(target_path, is_windows)
        .unwrap_or_else(|| resolve_path(target_path, is_windows));
    let branch_existed_before = branch_head(repo_path, branch).ok().flatten().is_some();
    let worktree_registered_before = match list_worktrees(repo_path, is_windows) {
        Err(_) => true,
        Ok(entries) => entries.get(1..).unwrap_or(&[]).iter().any(|entry| {
            same_path(&entry.path, &canonical_target, is_windows)
                || same_path(&entry.path, target_path, is_windows)
        }),
    };
    let dir_existed_before = fs::symlink_metadata(target_path).is_ok();
    RollbackWorktreeTarget {
        repo: repo_path.to_owned(),
        path: target_path.to_owned(),
        base_oid: base_oid.to_owned(),
        branch_existed_before,
        worktree_registered_before,
        dir_existed_before,
        worktree_add_succeeded: false,
        restore_empty_dir,
    }
}

fn common_git_dir(repo: &str, is_windows: bool) -> Option<String> {
    let res = run_git_mut(
        Path::new(repo),
        &["rev-parse", "--git-common-dir"],
        COMMAND_TIMEOUT,
        None,
    )
    .ok()?;
    if !res.ok() {
        return None;
    }
    let raw = res.stdout.trim();
    if raw.is_empty() {
        return None;
    }
    let resolved = resolve_git_path(repo, raw, is_windows);
    Some(canonicalize_clean(&resolved, is_windows).unwrap_or(resolved))
}

fn met_unreadable_record(
    repo: &str,
    target_path: &str,
    result: &GitOutput,
    is_windows: bool,
) -> bool {
    let Some(id) = extract_unreadable_worktree_id(&result.stderr) else {
        return false;
    };
    let Some(common_dir) = common_git_dir(repo, is_windows) else {
        return false;
    };
    let record_dir = join_path(
        &join_path(&common_dir, "worktrees", is_windows),
        &id,
        is_windows,
    );
    let gitdir_file = join_path(&record_dir, "gitdir", is_windows);
    let pointer = fs::read_to_string(&gitdir_file).unwrap_or_default();
    let trimmed = pointer.trim();
    if trimmed.is_empty() {
        return true;
    }
    let resolved = resolve_git_path(&record_dir, trimmed, is_windows);
    let folder = dirname_for_platform(&resolved, is_windows);
    let canon_folder = canonicalize_clean(&folder, is_windows)
        .unwrap_or_else(|| resolve_path(&folder, is_windows));
    let canon_target = canonicalize_clean(target_path, is_windows)
        .unwrap_or_else(|| resolve_path(target_path, is_windows));
    !same_path(&canon_folder, &canon_target, is_windows)
}

fn clear_failed_add(target: &RollbackWorktreeTarget, branch: &str, is_windows: bool) -> bool {
    let Ok(listed) = list_worktrees(&target.repo, is_windows) else {
        return false;
    };
    let canon_target = canonicalize_clean(&target.path, is_windows)
        .unwrap_or_else(|| resolve_path(&target.path, is_windows));
    if listed
        .iter()
        .any(|entry| same_path(&entry.path, &canon_target, is_windows))
    {
        return false;
    }
    let empty_or_missing = match fs::read_dir(&target.path) {
        Ok(mut iter) => iter.next().is_none(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    };
    if !empty_or_missing {
        return false;
    }
    let Ok(Some(head_oid)) = branch_head(&target.repo, branch) else {
        return true;
    };
    let folded_branch = fold_ref(branch);
    if head_oid != target.base_oid
        || target.branch_existed_before
        || listed.iter().any(|entry| {
            entry
                .branch
                .as_deref()
                .is_some_and(|b| fold_ref(b) == folded_branch)
        })
    {
        return false;
    }
    let ref_name = format!("refs/heads/{branch}");
    let Ok(log) = run_git_mut(
        Path::new(&target.repo),
        &["log", "-g", "--format=%gs", &ref_name, "--"],
        COMMAND_TIMEOUT,
        None,
    ) else {
        return false;
    };
    if !log.ok() || log.stdout.trim() != format!("branch: Created from {}", target.base_oid) {
        return false;
    }
    run_git_mut(
        Path::new(&target.repo),
        &["update-ref", "-d", &ref_name, &target.base_oid],
        COMMAND_TIMEOUT,
        None,
    )
    .is_ok_and(|res| res.ok())
}

fn run_worktree_add(
    repo: &str,
    target_path: &str,
    args: &[&str],
    created: Option<(&RollbackWorktreeTarget, &str)>,
    cancel: Option<&AtomicBool>,
    is_windows: bool,
) -> Result<GitOutput, WorktreeOpError> {
    let mut result = run_git_mut(Path::new(repo), args, WORKTREE_ADD_TIMEOUT, cancel)
        .map_err(|_| WorktreeOpError::Failed)?;
    for &delay in DEFAULT_ADD_RETRY_DELAYS_MS {
        if result.ok() || !met_unreadable_record(repo, target_path, &result, is_windows) {
            return Ok(result);
        }
        check_cancelled(cancel)?;
        thread::sleep(Duration::from_millis(delay));
        check_cancelled(cancel)?;
        let cleared = match created {
            None => true,
            Some((target, branch)) => clear_failed_add(target, branch, is_windows),
        };
        if cleared {
            result = run_git_mut(Path::new(repo), args, WORKTREE_ADD_TIMEOUT, cancel)
                .map_err(|_| WorktreeOpError::Failed)?;
        }
    }
    if !result.ok()
        && let Some((target, branch)) = created
        && met_unreadable_record(repo, target_path, &result, is_windows)
    {
        let _ = clear_failed_add(target, branch, is_windows);
    }
    Ok(result)
}

fn remove_registered_worktree_with_retry(
    repo_path: &str,
    worktree_path: &str,
    force: bool,
    container_root: Option<&str>,
    is_windows: bool,
) -> Result<(), WorktreeOpError> {
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push("--");
    args.push(worktree_path);

    for attempt in 0usize.. {
        let result = run_git_mut(Path::new(repo_path), &args, WORKTREE_REMOVE_TIMEOUT, None)
            .map_err(|_| WorktreeOpError::Failed)?;
        if result.ok() {
            return Ok(());
        }
        if !is_retryable_worktree_remove_error(&result) {
            return Err(WorktreeOpError::GitRefused(git_failure_message(
                "git worktree remove",
                &result,
            )));
        }
        // Partial-unregistration recovery (common on Windows EBUSY): if Git already
        // unregistered the worktree before failing rmdir, remove the leftover safely.
        if entry_of(repo_path, worktree_path, is_windows)
            .ok()
            .flatten()
            .is_none()
        {
            if is_safe_leftover_dir(repo_path, worktree_path, container_root, is_windows) {
                remove_container_safely_with_retry(worktree_path, DEFAULT_REMOVE_RETRY_DELAYS_MS)
                    .map_err(WorktreeOpError::GitRefused)?;
            } else if is_existing_dir(worktree_path) {
                return Err(WorktreeOpError::GitRefused(git_failure_message(
                    "git worktree remove",
                    &result,
                )));
            }
            return Ok(());
        }
        if attempt >= DEFAULT_REMOVE_RETRY_DELAYS_MS.len() {
            return Err(WorktreeOpError::GitRefused(git_failure_message(
                "git worktree remove",
                &result,
            )));
        }
        let delay = DEFAULT_REMOVE_RETRY_DELAYS_MS[attempt];
        if delay > 0 {
            thread::sleep(Duration::from_millis(delay));
        }
    }
    unreachable!()
}

/// Rolls back a single attempted worktree checkout without ever deleting pre-existing
/// or concurrently moved branches or unrelated worktrees.
pub(super) fn rollback_attempted_worktree(
    target: &RollbackWorktreeTarget,
    branch: &str,
    owned_root: Option<&str>,
    is_windows: bool,
) -> bool {
    let canonical_target = canonicalize_clean(&target.path, is_windows)
        .unwrap_or_else(|| resolve_path(&target.path, is_windows));
    let Ok(listed) = list_worktrees(&target.repo, is_windows) else {
        return false;
    };
    if target.worktree_registered_before
        || listed.is_empty()
        || same_path(&listed[0].path, &canonical_target, is_windows)
    {
        return false;
    }
    let own = listed[1..].iter().find(|entry| {
        same_path(&entry.path, &canonical_target, is_windows)
            || same_path(&entry.path, &target.path, is_windows)
    });
    if let Some(wt) = own {
        if wt.branch.as_deref().is_some_and(|b| b != branch)
            || wt
                .head
                .as_deref()
                .is_some_and(|head| head != target.base_oid)
            || (wt.branch.is_none() && wt.head.is_none())
        {
            return false;
        }
        if remove_registered_worktree_with_retry(
            &target.repo,
            &wt.path,
            true,
            owned_root,
            is_windows,
        )
        .is_err()
        {
            return false;
        }
    } else if (!target.dir_existed_before || target.restore_empty_dir)
        && fs::symlink_metadata(&target.path).is_ok()
    {
        if !is_safe_leftover_dir(&target.repo, &target.path, owned_root, is_windows) {
            return false;
        }
        if fs::remove_dir(&target.path).is_err() {
            return false;
        }
    }

    if target.restore_empty_dir && fs::create_dir_all(&target.path).is_err() {
        return false;
    }

    let created_branch = !target.branch_existed_before
        && (target.worktree_add_succeeded
            || own.is_some_and(|wt| wt.branch.as_deref() == Some(branch)));
    if created_branch {
        let key = fold_ref(branch);
        let Ok(live) = list_worktrees(&target.repo, is_windows) else {
            return false;
        };
        if live.is_empty()
            || live.iter().any(|entry| {
                entry
                    .branch
                    .as_deref()
                    .is_some_and(|name| fold_ref(name) == key)
            })
        {
            return false;
        }
        let ref_name = format!("refs/heads/{branch}");
        if !run_git_mut(
            Path::new(&target.repo),
            &["update-ref", "-d", &ref_name, &target.base_oid],
            COMMAND_TIMEOUT,
            None,
        )
        .is_ok_and(|res| res.ok())
        {
            return false;
        }
    }
    true
}

fn rollback_task_folder(
    container: &str,
    branch: &str,
    attempted: &[RollbackWorktreeTarget],
    remove_container: bool,
    is_windows: bool,
) {
    let ordered = sort_deepest_first(attempted, |entry| entry.path.as_str(), is_windows);
    let mut kept: Vec<&str> = Vec::new();
    for entry in &ordered {
        if kept
            .iter()
            .any(|path| is_inside(path, &entry.path, is_windows))
        {
            continue;
        }
        if !rollback_attempted_worktree(entry, branch, Some(container), is_windows) {
            kept.push(&entry.path);
        }
    }
    if remove_container && kept.is_empty() {
        let _ = remove_container_safely_with_retry(container, DEFAULT_REMOVE_RETRY_DELAYS_MS);
    }
}

// ---------------------------------------------------------------------------
// Safe branch deletion & removal
// ---------------------------------------------------------------------------

/// Deletes `branch` safely only when it is merged and NOT checked out in the main repo or
/// any other worktree. Returns `Ok(false)` when the branch is protected (e.g. current branch
/// or unmerged), never force-deleting user work.
fn delete_branch_safely(
    repo_path: &str,
    branch: &str,
    head: Option<&str>,
    merged: bool,
    is_windows: bool,
) -> Result<bool, WorktreeOpError> {
    let Some(head_oid) = head else {
        return Ok(true);
    };
    let deleted = run_git_mut(
        Path::new(repo_path),
        &["branch", "-d", "--", branch],
        COMMAND_TIMEOUT,
        None,
    )
    .map_err(|_| WorktreeOpError::Failed)?;
    if deleted.ok() {
        return Ok(true);
    }
    if !merged {
        return Ok(false);
    }
    let key = fold_ref(branch);
    let listed = list_worktrees(repo_path, is_windows).map_err(|_| WorktreeOpError::Failed)?;
    if listed
        .iter()
        .any(|entry| entry.branch.as_deref().is_some_and(|b| fold_ref(b) == key))
    {
        return Ok(false);
    }
    let ref_name = format!("refs/heads/{branch}");
    let ref_res = run_git_mut(
        Path::new(repo_path),
        &["update-ref", "-d", &ref_name, head_oid],
        COMMAND_TIMEOUT,
        None,
    )
    .map_err(|_| WorktreeOpError::Failed)?;
    if !ref_res.ok() {
        return Err(WorktreeOpError::Conflict);
    }
    Ok(true)
}

fn is_gitlink_in_repo(parent_repo_path: &str, child_path: &str, is_windows: bool) -> bool {
    let rel = relative_path(parent_repo_path, child_path, is_windows)
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    if rel.is_empty() || rel.starts_with("..") || is_node_absolute(&rel, is_windows) {
        return false;
    }
    run_git_mut(
        Path::new(parent_repo_path),
        &["ls-files", "--stage", "--", &rel],
        COMMAND_TIMEOUT,
        None,
    )
    .ok()
    .is_some_and(|r| r.ok() && r.stdout.starts_with("160000 "))
}

fn prune_repo(repo_path: &str) {
    if is_existing_dir(repo_path) {
        let _ = run_git_mut(
            Path::new(repo_path),
            &["worktree", "prune"],
            COMMAND_TIMEOUT,
            None,
        );
    }
}

fn checked_registration(
    repo: &str,
    target: &str,
    expected_checkout: Option<&str>,
    is_windows: bool,
) -> Result<bool, WorktreeOpError> {
    let listed = list_worktrees(repo, is_windows).map_err(|_| WorktreeOpError::Failed)?;
    let canon_target =
        canonicalize_clean(target, is_windows).unwrap_or_else(|| resolve_path(target, is_windows));
    let own = listed
        .iter()
        .find(|entry| same_path(&entry.path, &canon_target, is_windows));
    if own.and_then(|e| e.head.as_deref()) != expected_checkout {
        return Err(WorktreeOpError::Conflict);
    }
    if let Some(own) = own {
        if listed
            .first()
            .is_some_and(|main| same_path(&own.path, &main.path, is_windows))
        {
            return Err(WorktreeOpError::Restricted);
        }
        let canon_repo =
            canonicalize_clean(repo, is_windows).unwrap_or_else(|| resolve_path(repo, is_windows));
        if same_path(&own.path, &canon_repo, is_windows) {
            return Err(WorktreeOpError::Restricted);
        }
        return Ok(true);
    }
    Ok(false)
}

#[derive(Debug, Clone)]
pub(super) struct KeptRepo {
    #[allow(dead_code)]
    pub(super) repo: String,
    pub(super) path: String,
    pub(super) reason: String,
}

#[derive(Debug, Clone)]
pub(super) struct RemoveLocalOutput {
    pub(super) branch_deleted: bool,
    pub(super) kept: Vec<KeptRepo>,
}

fn format_kept_uncommitted(repo_name: &str, count: usize, zh: bool) -> String {
    if zh {
        format!("已保留 {repo_name}（{count} 处未提交更改）")
    } else if count == 1 {
        format!("Kept {repo_name} (1 uncommitted change)")
    } else {
        format!("Kept {repo_name} ({count} uncommitted changes)")
    }
}

fn format_kept_nested(repo_name: &str, zh: bool) -> String {
    if zh {
        format!("已保留 {repo_name}（包含未清理的子仓库）")
    } else {
        format!("Kept {repo_name} (contains kept child repository)")
    }
}

/// Executes local worktree removal (single-repo or multi-repo task folder) after verifying
/// repository safety and inspection parity. Invokes `on_before_mutate` only after all
/// pre-mutation checks pass.
#[allow(clippy::too_many_arguments)]
pub(super) fn remove_worktree_local(
    project_path: &str,
    worktree: &StoredWorktree,
    expected: &WorktreeInspection,
    delete_branch: bool,
    zh_locale: bool,
    is_windows: bool,
    on_before_mutate: impl FnOnce(),
) -> Result<RemoveLocalOutput, WorktreeOpError> {
    // Pre-mutation safety checks before any filesystem or Git mutation.
    if worktree.repositories.is_empty() {
        if is_existing_dir(project_path) {
            ensure_repo_safe(Path::new(project_path)).map_err(map_pre_err)?;
        }
    } else {
        for entry in &worktree.repositories {
            if is_existing_dir(&entry.repo) {
                ensure_repo_safe(Path::new(&entry.repo)).map_err(map_pre_err)?;
            }
        }
    }

    let live = inspect_worktree(project_path, worktree, is_windows).map_err(map_pre_err)?;
    if live.unsaved_head && !expected.unsaved_head {
        return Err(WorktreeOpError::Conflict);
    }
    if !same_inspection(&live, expected) {
        return Err(WorktreeOpError::Conflict);
    }

    if !worktree.repositories.is_empty() {
        on_before_mutate();
        return remove_task_folder_local(worktree, &live, delete_branch, zh_locale, is_windows);
    }

    // Protect main repository checkout before any mutation.
    if live.exists {
        let is_registered = checked_registration(
            project_path,
            &worktree.path,
            live.checkout.as_deref(),
            is_windows,
        )?;
        if !is_registered && !is_safe_leftover_dir(project_path, &worktree.path, None, is_windows) {
            return Err(WorktreeOpError::Restricted);
        }
    }

    on_before_mutate();

    keep_before_removal(
        project_path,
        &worktree.path,
        &worktree.branch,
        live.head.as_deref(),
        live.checkout.as_deref(),
        live.merged,
        delete_branch,
        is_windows,
    )?;

    if live.exists {
        if checked_registration(
            project_path,
            &worktree.path,
            live.checkout.as_deref(),
            is_windows,
        )? {
            remove_registered_worktree_with_retry(
                project_path,
                &worktree.path,
                live.uncommitted > 0,
                None,
                is_windows,
            )?;
        } else if is_safe_leftover_dir(project_path, &worktree.path, None, is_windows) {
            prune_repo(project_path);
            remove_container_safely_with_retry(&worktree.path, DEFAULT_REMOVE_RETRY_DELAYS_MS)
                .map_err(WorktreeOpError::GitRefused)?;
        } else {
            return Err(WorktreeOpError::Restricted);
        }
    } else if is_existing_dir(project_path) {
        prune_repo(project_path);
    }

    let branch_deleted = if delete_branch {
        delete_branch_safely(
            project_path,
            &worktree.branch,
            live.head.as_deref(),
            live.merged,
            is_windows,
        )?
    } else {
        false
    };

    Ok(RemoveLocalOutput {
        branch_deleted,
        kept: Vec::new(),
    })
}

fn remove_task_folder_local(
    worktree: &StoredWorktree,
    live: &WorktreeInspection,
    delete_branch: bool,
    zh_locale: bool,
    is_windows: bool,
) -> Result<RemoveLocalOutput, WorktreeOpError> {
    let by_key: HashMap<String, &WorktreeRepoInspection> = live
        .repositories
        .iter()
        .map(|entry| (path_key(&entry.path, is_windows), entry))
        .collect();

    let ordered = sort_deepest_first(
        &worktree.repositories,
        |entry| entry.path.as_str(),
        is_windows,
    );
    let mut kept: Vec<KeptRepo> = Vec::new();
    let mut going: Vec<(&StoredWorktreeRepo, &WorktreeRepoInspection)> = Vec::new();
    let mut all_branches_deleted = delete_branch;

    for entry in &ordered {
        let Some(rs) = by_key.get(&path_key(&entry.path, is_windows)).copied() else {
            return Err(WorktreeOpError::Conflict);
        };
        if rs.uncommitted > 0 {
            let repo_name = folder_name(&entry.repo, is_windows);
            kept.push(KeptRepo {
                repo: entry.repo.clone(),
                path: entry.path.clone(),
                reason: format_kept_uncommitted(&repo_name, rs.uncommitted, zh_locale),
            });
            all_branches_deleted = false;
            continue;
        }
        if kept
            .iter()
            .any(|item| is_inside(&item.path, &entry.path, is_windows))
        {
            let repo_name = folder_name(&entry.repo, is_windows);
            kept.push(KeptRepo {
                repo: entry.repo.clone(),
                path: entry.path.clone(),
                reason: format_kept_nested(&repo_name, zh_locale),
            });
            all_branches_deleted = false;
            continue;
        }
        going.push((entry, rs));
    }

    // Protect commits across every repository before removing the first one.
    for (entry, rs) in &going {
        keep_before_removal(
            &entry.repo,
            &entry.path,
            &worktree.branch,
            rs.head.as_deref(),
            rs.checkout.as_deref(),
            rs.merged,
            delete_branch,
            is_windows,
        )?;
    }

    let mut branches_to_delete: Vec<(String, Option<String>, bool)> = Vec::new();
    for (entry, rs) in going {
        if rs.exists {
            if checked_registration(&entry.repo, &entry.path, rs.checkout.as_deref(), is_windows)? {
                remove_registered_worktree_with_retry(
                    &entry.repo,
                    &entry.path,
                    false,
                    Some(&worktree.path),
                    is_windows,
                )?;
            } else if is_safe_leftover_dir(
                &entry.repo,
                &entry.path,
                Some(&worktree.path),
                is_windows,
            ) {
                prune_repo(&entry.repo);
                remove_container_safely_with_retry(&entry.path, DEFAULT_REMOVE_RETRY_DELAYS_MS)
                    .map_err(WorktreeOpError::GitRefused)?;
            } else {
                return Err(WorktreeOpError::Restricted);
            }

            // Restore empty gitlink mountpoint if an enclosing superproject remains in the folder.
            let enclosing_parent = ordered.iter().find(|other| {
                !same_path(&other.path, &entry.path, is_windows)
                    && is_inside(&entry.path, &other.path, is_windows)
            });
            if let Some(parent) = enclosing_parent
                && is_existing_dir(&parent.path)
                && is_gitlink_in_repo(&parent.path, &entry.path, is_windows)
            {
                let _ = fs::create_dir_all(&entry.path);
            }
        } else if is_existing_dir(&entry.repo) {
            prune_repo(&entry.repo);
        }

        if delete_branch {
            branches_to_delete.push((entry.repo.clone(), rs.head.clone(), rs.merged));
        }
    }

    // Remove the container BEFORE deleting branches when all repos were removed.
    if kept.is_empty() {
        remove_container_safely_with_retry(&worktree.path, DEFAULT_REMOVE_RETRY_DELAYS_MS)
            .map_err(WorktreeOpError::GitRefused)?;
    }

    for (repo, head, merged) in branches_to_delete {
        let deleted =
            delete_branch_safely(&repo, &worktree.branch, head.as_deref(), merged, is_windows)?;
        if !deleted {
            all_branches_deleted = false;
        }
    }

    Ok(RemoveLocalOutput {
        branch_deleted: kept.is_empty() && all_branches_deleted,
        kept,
    })
}

// ---------------------------------------------------------------------------
// addRepository (multi-repo task folder)
// ---------------------------------------------------------------------------

pub(super) struct AddedRepoResult {
    pub(super) entry: StoredWorktreeRepo,
    pub(super) attempt: RollbackWorktreeTarget,
    pub(super) container_root: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn add_repository_local(
    session_cwd: &str,
    worktree: &StoredWorktree,
    repository_path: &str,
    requested_base: Option<&str>,
    copy_entries: &[String],
    cancel: Option<&AtomicBool>,
    is_windows: bool,
) -> Result<AddedRepoResult, WorktreeOpError> {
    if worktree.repositories.is_empty() {
        return Err(WorktreeOpError::InvalidRequest);
    }
    if branch_problem(&worktree.branch).is_some() {
        return Err(WorktreeOpError::InvalidRequest);
    }
    let repo = canonicalize_clean(repository_path, is_windows).ok_or(WorktreeOpError::NotFound)?;
    ensure_repo_safe(Path::new(&repo)).map_err(map_pre_err)?;

    let (base, base_oid) = match requested_base {
        Some(raw) => {
            let explicit =
                resolve_explicit_base(&repo, raw)?.ok_or(WorktreeOpError::InvalidRequest)?;
            (explicit.base, explicit.base_oid)
        }
        None => {
            let resolved = resolve_repo_base(&repo, Some(&worktree.base))?;
            (resolved.base, resolved.base_oid)
        }
    };

    let container_root =
        canonicalize_clean(&worktree.path, is_windows).ok_or(WorktreeOpError::Conflict)?;
    let existing_mappings: Vec<RepoPathMapping> = worktree
        .repositories
        .iter()
        .map(|entry| RepoPathMapping {
            repo: entry.repo.clone(),
            path: entry.path.clone(),
        })
        .collect();
    let existing_cwd = worktree.cwd.as_deref().unwrap_or(&container_root);
    let target_path = resolve_added_repository_path(
        &container_root,
        session_cwd,
        existing_cwd,
        &existing_mappings,
        &repo,
        is_windows,
    );
    if !is_inside(&target_path, &container_root, is_windows) {
        return Err(WorktreeOpError::InvalidRequest);
    }

    let prep = prepare_add_target(&target_path, is_windows).map_err(map_pre_err)?;
    if prep == PrepareTargetStatus::Conflict {
        return Err(WorktreeOpError::Conflict);
    }
    let had_empty_dir = prep == PrepareTargetStatus::EmptyDir;

    let mut attempt = capture_pre_add_state(
        &repo,
        &worktree.branch,
        &target_path,
        &base_oid,
        had_empty_dir,
        is_windows,
    );

    let existing_paths: Vec<&str> = worktree
        .repositories
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    let mut add_args: Vec<&str> = Vec::new();
    if has_nested_child(&target_path, &existing_paths, is_windows) {
        add_args.extend(["-c", "submodule.recurse=false"]);
    }
    add_args.extend([
        "worktree",
        "add",
        "-b",
        worktree.branch.as_str(),
        "--",
        target_path.as_str(),
        base_oid.as_str(),
    ]);

    let res = run_worktree_add(
        &repo,
        &target_path,
        &add_args,
        Some((&attempt, &worktree.branch)),
        cancel,
        is_windows,
    );
    match res {
        Ok(out) if out.ok() => {}
        Ok(out) => {
            rollback_attempted_worktree(
                &attempt,
                &worktree.branch,
                Some(&container_root),
                is_windows,
            );
            return Err(WorktreeOpError::GitRefused(git_failure_message(
                "git worktree add",
                &out,
            )));
        }
        Err(err) => {
            rollback_attempted_worktree(
                &attempt,
                &worktree.branch,
                Some(&container_root),
                is_windows,
            );
            return Err(err);
        }
    }
    attempt.worktree_add_succeeded = true;

    let finalized: Result<StoredWorktreeRepo, WorktreeOpError> = (|| {
        check_cancelled(cancel)?;
        let canonical_target =
            canonicalize_clean(&target_path, is_windows).ok_or(WorktreeOpError::Failed)?;
        attempt.path = canonical_target.clone();
        verify_dot_git(&canonical_target, is_windows).map_err(WorktreeOpError::GitRefused)?;
        Ok(StoredWorktreeRepo {
            repo: repo.clone(),
            path: canonical_target,
            base: base.clone(),
            base_oid: base_oid.clone(),
        })
    })();

    let entry = match finalized {
        Ok(entry) => entry,
        Err(err) => {
            rollback_attempted_worktree(
                &attempt,
                &worktree.branch,
                Some(&container_root),
                is_windows,
            );
            return Err(err);
        }
    };

    // Copy local files best-effort (non-fatal warnings only, matching WorktreeManager::addRepository).
    let _ = copy_local_files(&entry.repo, &entry.path, copy_entries, is_windows);

    Ok(AddedRepoResult {
        entry,
        attempt,
        container_root,
    })
}

// ---------------------------------------------------------------------------
// Creation (single-repo + multi-repo task folder)
// ---------------------------------------------------------------------------

struct TakenNames {
    local: HashSet<String>,
    remote: HashSet<String>,
}

impl TakenNames {
    fn is_taken(&self, branch: &str) -> bool {
        let key = fold_ref(branch);
        self.local.contains(&key) || self.remote.contains(&key)
    }
}

fn taken_names(repo: &str) -> Result<TakenNames, WorktreeOpError> {
    let res = run_git_mut(
        Path::new(repo),
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
        COMMAND_TIMEOUT,
        None,
    )
    .map_err(map_pre_err)?;
    if !res.ok() {
        return Err(WorktreeOpError::Failed);
    }
    let mut local = HashSet::new();
    let mut remote = HashSet::new();
    for line in res.stdout.lines() {
        let trimmed = line.trim();
        if let Some(name) = trimmed.strip_prefix("refs/heads/") {
            local.insert(fold_ref(name));
        } else if let Some(rest) = trimmed.strip_prefix("refs/remotes/")
            && let Some((_, branch)) = rest.split_once('/')
            && branch != "HEAD"
        {
            remote.insert(fold_ref(branch));
        }
    }
    Ok(TakenNames { local, remote })
}

fn branch_candidates(wanted: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(MAX_SUFFIX + RANDOM_SUFFIXES);
    out.push(wanted.to_owned());
    for n in 2..=MAX_SUFFIX {
        out.push(name_with_suffix(wanted, &n.to_string()));
    }
    for i in 0..RANDOM_SUFFIXES {
        let seq = FALLBACK_SUFFIX_SEQ.fetch_add(1, Ordering::Relaxed);
        let hash = sha256_hex_prefix8(&format!("{wanted}:{seq}:{i}"));
        let suffix: String = hash.chars().take(6).collect();
        out.push(name_with_suffix(wanted, &suffix));
    }
    out
}

fn claim_folder(folder: &str) -> Result<bool, WorktreeOpError> {
    match fs::create_dir(folder) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => Err(WorktreeOpError::Failed),
    }
}

fn resolve_repo_root(project_path: &str, is_windows: bool) -> (String, String, bool) {
    let canon_proj = canonicalize_clean(project_path, is_windows)
        .unwrap_or_else(|| resolve_path(project_path, is_windows));
    let top = run_git(
        Path::new(&canon_proj),
        &["rev-parse", "--show-toplevel"],
        COMMAND_TIMEOUT,
    )
    .ok()
    .filter(GitOutput::ok)
    .map(|r| r.stdout.trim().to_owned())
    .filter(|s| !s.is_empty())
    .map(|s| resolve_git_path(&canon_proj, &s, is_windows))
    .and_then(|p| canonicalize_clean(&p, is_windows).or(Some(p)))
    .unwrap_or_else(|| canon_proj.clone());
    let is_subdir = is_inside(&canon_proj, &top, is_windows);
    (canon_proj, top, is_subdir)
}

#[derive(Debug, Clone)]
pub(super) struct CreateLocalParams {
    pub(super) project_path: String,
    pub(super) project_root: Option<String>,
    pub(super) configured_root: Option<String>,
    pub(super) base: Option<String>,
    pub(super) wanted_branch: String,
    pub(super) requested_repos: Option<Vec<String>>,
    pub(super) project_repos: Option<Vec<String>>,
    pub(super) default_repos: Option<DefaultRepositoriesSetting>,
}

#[derive(Debug, Clone)]
pub(super) struct CreateLocalOutput {
    pub(super) path: String,
    pub(super) cwd: Option<String>,
    pub(super) branch: String,
    pub(super) base: String,
    pub(super) base_oid: String,
    pub(super) repositories: Vec<StoredWorktreeRepo>,
    pub(super) agent_copies: Vec<AgentDirCopy>,
}

pub(super) fn create_worktree_local(
    params: &CreateLocalParams,
    cancel: Option<&AtomicBool>,
    is_windows: bool,
) -> Result<CreateLocalOutput, WorktreeOpError> {
    check_cancelled(cancel)?;
    if let Some(ref base) = params.base
        && base_ref_problem(base).is_some()
    {
        return Err(WorktreeOpError::InvalidRequest);
    }
    if branch_problem(&params.wanted_branch).is_some() {
        return Err(WorktreeOpError::InvalidRequest);
    }

    if params.project_repos.is_none() && params.requested_repos.is_none() {
        return create_single_local(params, cancel, is_windows);
    }

    let raw_owner = params
        .project_root
        .as_deref()
        .unwrap_or(&params.project_path);
    let owner_root = canonicalize_clean(raw_owner, is_windows)
        .unwrap_or_else(|| resolve_path(raw_owner, is_windows));

    let mut canonical_project_repos = Vec::new();
    let mut seen_proj = HashSet::new();
    for repo in params.project_repos.as_deref().unwrap_or(&[]) {
        let resolved =
            canonicalize_clean(repo, is_windows).unwrap_or_else(|| resolve_path(repo, is_windows));
        if seen_proj.insert(path_key(&resolved, is_windows)) {
            canonical_project_repos.push(resolved);
        }
    }

    let requested_canonical = match params.requested_repos.as_deref() {
        None => None,
        Some(list) => {
            if list.is_empty() {
                return Err(WorktreeOpError::InvalidRequest);
            }
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for raw in list {
                let candidate = if is_node_absolute(raw, is_windows) {
                    resolve_path(raw, is_windows)
                } else {
                    resolve_relative(&owner_root, raw, is_windows)
                };
                let canon = canonicalize_clean(&candidate, is_windows).unwrap_or(candidate);
                if !canonical_project_repos
                    .iter()
                    .any(|r| same_path(r, &canon, is_windows))
                {
                    return Err(WorktreeOpError::InvalidRequest);
                }
                if seen.insert(path_key(&canon, is_windows)) {
                    out.push(canon);
                }
            }
            Some(out)
        }
    };

    let probe_targets = requested_canonical
        .as_deref()
        .unwrap_or(&canonical_project_repos);
    for repo in probe_targets {
        ensure_repo_safe(Path::new(repo)).map_err(map_pre_err)?;
    }
    let mut valid_repos = Vec::new();
    for repo in probe_targets {
        if resolve_current_or_default_base(repo)
            .ok()
            .flatten()
            .is_some()
        {
            valid_repos.push(repo.clone());
        }
    }

    // Preserve single-repo flow when the project has a single root repository.
    if canonical_project_repos.len() == 1
        && valid_repos.len() == 1
        && same_path(&owner_root, &valid_repos[0], is_windows)
        && (same_path(&params.project_path, &valid_repos[0], is_windows)
            || is_inside(&params.project_path, &valid_repos[0], is_windows))
        && requested_canonical
            .as_ref()
            .is_none_or(|req| req.len() == 1 && same_path(&req[0], &valid_repos[0], is_windows))
    {
        return create_single_local(params, cancel, is_windows);
    }

    create_task_folder_local(
        params,
        &owner_root,
        &canonical_project_repos,
        &valid_repos,
        requested_canonical.as_deref(),
        cancel,
        is_windows,
    )
}

fn create_single_local(
    params: &CreateLocalParams,
    cancel: Option<&AtomicBool>,
    is_windows: bool,
) -> Result<CreateLocalOutput, WorktreeOpError> {
    ensure_repo_safe(Path::new(&params.project_path)).map_err(map_pre_err)?;
    let (canonical_project, canonical_repo_root, is_subdir) =
        resolve_repo_root(&params.project_path, is_windows);
    let repo_root = if is_subdir {
        canonical_repo_root.as_str()
    } else {
        params.project_path.as_str()
    };
    ensure_repo_safe(Path::new(repo_root)).map_err(map_pre_err)?;

    let resolved_base = match params.base.as_deref() {
        None => {
            resolve_current_or_default_base(repo_root)?.ok_or(WorktreeOpError::InvalidRequest)?
        }
        Some(raw) => {
            resolve_explicit_base(repo_root, raw)?.ok_or(WorktreeOpError::InvalidRequest)?
        }
    };

    let taken = taken_names(repo_root)?;
    let root = ensure_worktree_root(params.configured_root.as_deref(), repo_root, is_windows)
        .map_err(map_pre_err)?;
    let registered: Vec<String> = list_worktrees(repo_root, is_windows)
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.path)
        .collect();
    let mut lost = 0usize;

    for branch in branch_candidates(&params.wanted_branch) {
        check_cancelled(cancel)?;
        if branch_problem(&branch).is_some() || taken.is_taken(&branch) {
            continue;
        }
        let folder = join_path(&root, &folder_name_for(&branch, is_windows), is_windows);
        if !is_inside(&folder, &root, is_windows) {
            return Err(WorktreeOpError::InvalidRequest);
        }
        if registered
            .iter()
            .any(|entry| same_path(entry, &folder, is_windows))
        {
            continue;
        }
        if !claim_folder(&folder)? {
            continue;
        }
        let mut attempt = capture_pre_add_state(
            repo_root,
            &branch,
            &folder,
            &resolved_base.base_oid,
            false,
            is_windows,
        );
        attempt.dir_existed_before = false;

        let add_args = [
            "worktree",
            "add",
            "-b",
            branch.as_str(),
            "--",
            folder.as_str(),
            resolved_base.base_oid.as_str(),
        ];
        let res = run_worktree_add(
            repo_root,
            &folder,
            &add_args,
            Some((&attempt, &branch)),
            cancel,
            is_windows,
        );
        match res {
            Ok(out) if out.ok() => {}
            Ok(out) => {
                rollback_attempted_worktree(&attempt, &branch, Some(&root), is_windows);
                let _ = fs::remove_dir(&folder);
                if is_branch_made_meanwhile(&out.stderr) && lost < MAX_LOST_NAMES {
                    lost += 1;
                    continue;
                }
                return Err(WorktreeOpError::GitRefused(git_failure_message(
                    "git worktree add",
                    &out,
                )));
            }
            Err(err) => {
                rollback_attempted_worktree(&attempt, &branch, Some(&root), is_windows);
                let _ = fs::remove_dir(&folder);
                return Err(err);
            }
        }
        attempt.worktree_add_succeeded = true;

        let finalized: Result<CreateLocalOutput, WorktreeOpError> = (|| {
            check_cancelled(cancel)?;
            let canonical_folder =
                canonicalize_clean(&folder, is_windows).ok_or(WorktreeOpError::Failed)?;
            attempt.path = canonical_folder.clone();
            verify_dot_git(&canonical_folder, is_windows).map_err(WorktreeOpError::GitRefused)?;
            let cwd = if is_subdir {
                let rel = relative_path(&canonical_repo_root, &canonical_project, is_windows);
                let mapped = resolve_relative(&canonical_folder, &rel, is_windows);
                fs::create_dir_all(&mapped).map_err(|_| WorktreeOpError::Failed)?;
                Some(canonicalize_clean(&mapped, is_windows).unwrap_or(mapped))
            } else {
                None
            };
            Ok(CreateLocalOutput {
                path: canonical_folder,
                cwd,
                branch: branch.clone(),
                base: resolved_base.base.clone(),
                base_oid: resolved_base.base_oid.clone(),
                repositories: Vec::new(),
                agent_copies: Vec::new(),
            })
        })();

        match finalized {
            Ok(out) => return Ok(out),
            Err(err) => {
                rollback_attempted_worktree(&attempt, &branch, Some(&root), is_windows);
                return Err(err);
            }
        }
    }

    Err(WorktreeOpError::Conflict)
}

fn create_task_folder_local(
    params: &CreateLocalParams,
    owner_root: &str,
    all_project_repos: &[String],
    valid_repos: &[String],
    requested_canonical: Option<&[String]>,
    cancel: Option<&AtomicBool>,
    is_windows: bool,
) -> Result<CreateLocalOutput, WorktreeOpError> {
    let selected = match select_worktree_repositories(
        valid_repos,
        requested_canonical,
        params.default_repos.as_ref(),
        is_windows,
        WORKTREE_DEFAULT_REPO_LIMIT,
    ) {
        SelectRepositoriesResult::Ok(list) => list,
        SelectRepositoriesResult::TooMany
        | SelectRepositoriesResult::Invalid(_)
        | SelectRepositoriesResult::Empty => return Err(WorktreeOpError::InvalidRequest),
    };

    let mut resolved_bases = Vec::with_capacity(selected.len());
    for repo in &selected {
        check_cancelled(cancel)?;
        resolved_bases.push(resolve_repo_base(repo, params.base.as_deref())?);
    }
    if params.base.is_some() && !resolved_bases.iter().any(|r| r.matched_preferred) {
        return Err(WorktreeOpError::InvalidRequest);
    }
    let base_by_key: HashMap<String, RepoBaseResolution> = resolved_bases
        .into_iter()
        .map(|entry| (path_key(&entry.repo, is_windows), entry))
        .collect();

    let root = ensure_worktree_root(params.configured_root.as_deref(), owner_root, is_windows)
        .map_err(map_pre_err)?;
    let project_name = folder_name(owner_root, is_windows);

    for lost in 0..=MAX_LOST_NAMES {
        check_cancelled(cancel)?;
        let mut taken_list = Vec::with_capacity(selected.len());
        let mut registered = Vec::new();
        for repo in &selected {
            taken_list.push(taken_names(repo)?);
            if let Ok(list) = list_worktrees(repo, is_windows) {
                registered.extend(list.into_iter().map(|e| e.path));
            }
        }

        let mut chosen: Option<(String, String)> = None;
        for branch in branch_candidates(&params.wanted_branch) {
            check_cancelled(cancel)?;
            if branch_problem(&branch).is_some() || taken_list.iter().any(|t| t.is_taken(&branch)) {
                continue;
            }
            let candidate = join_path(
                &root,
                &task_folder_name_for(&project_name, &branch, is_windows),
                is_windows,
            );
            if !is_inside(&candidate, &root, is_windows) {
                return Err(WorktreeOpError::InvalidRequest);
            }
            if registered.iter().any(|entry| {
                same_path(entry, &candidate, is_windows) || is_inside(entry, &candidate, is_windows)
            }) {
                continue;
            }
            if !claim_folder(&candidate)? {
                continue;
            }
            chosen = Some((branch, candidate));
            break;
        }

        let Some((chosen_branch, container)) = chosen else {
            return Err(WorktreeOpError::Conflict);
        };
        let canonical_container =
            canonicalize_clean(&container, is_windows).ok_or(WorktreeOpError::Failed)?;
        let layout = compute_task_folder_layout(
            &canonical_container,
            owner_root,
            &params.project_path,
            &selected,
            is_windows,
        )
        .map_err(map_pre_err)?;

        let all_layout_paths: Vec<String> = layout
            .repositories
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        let all_path_refs: Vec<&str> = all_layout_paths.iter().map(String::as_str).collect();
        let layers = group_by_nesting_layers(
            &layout.repositories,
            |entry| entry.path.as_str(),
            is_windows,
        );

        let mut created: Vec<StoredWorktreeRepo> = Vec::new();
        let mut attempted: Vec<RollbackWorktreeTarget> = Vec::new();
        let mut made_meanwhile = false;

        let outcome: Result<CreateLocalOutput, WorktreeOpError> = (|| {
            for layer in layers {
                for entry in layer {
                    check_cancelled(cancel)?;
                    let info = base_by_key
                        .get(&path_key(&entry.repo, is_windows))
                        .ok_or(WorktreeOpError::Failed)?;
                    let parent_dir = dirname_for_platform(&entry.path, is_windows);
                    if !parent_dir.is_empty() {
                        fs::create_dir_all(&parent_dir).map_err(|_| WorktreeOpError::Failed)?;
                    }
                    let attempt = capture_pre_add_state(
                        &entry.repo,
                        &chosen_branch,
                        &entry.path,
                        &info.base_oid,
                        false,
                        is_windows,
                    );
                    let attempt_idx = attempted.len();
                    attempted.push(attempt);

                    let mut add_args: Vec<&str> = Vec::new();
                    if has_nested_child(&entry.path, &all_path_refs, is_windows) {
                        add_args.extend(["-c", "submodule.recurse=false"]);
                    }
                    add_args.extend([
                        "worktree",
                        "add",
                        "-b",
                        chosen_branch.as_str(),
                        "--",
                        entry.path.as_str(),
                        info.base_oid.as_str(),
                    ]);

                    let res = run_worktree_add(
                        &entry.repo,
                        &entry.path,
                        &add_args,
                        Some((&attempted[attempt_idx], &chosen_branch)),
                        cancel,
                        is_windows,
                    )?;
                    if !res.ok() {
                        if is_branch_made_meanwhile(&res.stderr) {
                            made_meanwhile = true;
                        }
                        return Err(WorktreeOpError::GitRefused(git_failure_message(
                            "git worktree add",
                            &res,
                        )));
                    }
                    attempted[attempt_idx].worktree_add_succeeded = true;
                    let canonical_entry_path = canonicalize_clean(&entry.path, is_windows)
                        .ok_or(WorktreeOpError::Failed)?;
                    attempted[attempt_idx].path = canonical_entry_path.clone();
                    verify_dot_git(&canonical_entry_path, is_windows)
                        .map_err(WorktreeOpError::GitRefused)?;
                    created.push(StoredWorktreeRepo {
                        repo: entry.repo.clone(),
                        path: canonical_entry_path,
                        base: info.base.clone(),
                        base_oid: info.base_oid.clone(),
                    });
                }
            }

            check_cancelled(cancel)?;
            let created_by_key: HashMap<String, StoredWorktreeRepo> = created
                .into_iter()
                .map(|item| (path_key(&item.repo, is_windows), item))
                .collect();
            let mut ordered_repos = Vec::with_capacity(selected.len());
            for repo in &selected {
                let item = created_by_key
                    .get(&path_key(repo, is_windows))
                    .cloned()
                    .ok_or(WorktreeOpError::Failed)?;
                ordered_repos.push(item);
            }

            let owner_is_repo = all_project_repos.iter().any(|repo| {
                same_path(owner_root, repo, is_windows) || is_inside(owner_root, repo, is_windows)
            });
            let agent_copies = if !owner_is_repo {
                share_plain_entries(
                    owner_root,
                    &layout.project_root,
                    all_project_repos,
                    is_windows,
                )
                .map_err(|_| WorktreeOpError::Failed)?
            } else {
                Vec::new()
            };

            fs::create_dir_all(&layout.cwd).map_err(|_| WorktreeOpError::Failed)?;
            let canonical_cwd =
                canonicalize_clean(&layout.cwd, is_windows).unwrap_or_else(|| layout.cwd.clone());
            let primary = ordered_repos
                .iter()
                .find(|item| {
                    same_path(&params.project_path, &item.repo, is_windows)
                        || is_inside(&params.project_path, &item.repo, is_windows)
                })
                .or_else(|| {
                    params.base.as_ref().and_then(|_| {
                        ordered_repos.iter().find(|item| {
                            base_by_key
                                .get(&path_key(&item.repo, is_windows))
                                .is_some_and(|info| info.matched_preferred)
                        })
                    })
                })
                .unwrap_or(&ordered_repos[0]);

            let cwd = (!same_path(&canonical_cwd, &canonical_container, is_windows))
                .then_some(canonical_cwd);
            check_cancelled(cancel)?;
            Ok(CreateLocalOutput {
                path: canonical_container.clone(),
                cwd,
                branch: chosen_branch.clone(),
                base: primary.base.clone(),
                base_oid: primary.base_oid.clone(),
                repositories: ordered_repos,
                agent_copies,
            })
        })();

        match outcome {
            Ok(out) => return Ok(out),
            Err(err) => {
                rollback_task_folder(
                    &canonical_container,
                    &chosen_branch,
                    &attempted,
                    true,
                    is_windows,
                );
                if made_meanwhile && lost < MAX_LOST_NAMES {
                    continue;
                }
                return Err(err);
            }
        }
    }

    Err(WorktreeOpError::Conflict)
}

// ---------------------------------------------------------------------------
// Recovery: recreate missing worktree from existing branch & prune
// ---------------------------------------------------------------------------

enum RecreateTargetState {
    Intact,
    Ready { restore_empty_dir: bool },
}

fn prepare_target_for_recreate(
    repo: &str,
    target_path: &str,
    container_root: Option<&str>,
    is_windows: bool,
) -> Result<RecreateTargetState, WorktreeOpError> {
    let listed = list_worktrees(repo, is_windows).map_err(|_| WorktreeOpError::Failed)?;
    let canonical = canonicalize_clean(target_path, is_windows)
        .unwrap_or_else(|| resolve_path(target_path, is_windows));
    let registered = listed
        .iter()
        .position(|entry| same_path(&entry.path, &canonical, is_windows));
    let exists = fs::symlink_metadata(target_path).is_ok();
    if exists && verify_dot_git(target_path, is_windows).is_ok() {
        if registered.is_some_and(|i| i > 0 && !listed[i].prunable) {
            return Ok(RecreateTargetState::Intact);
        }
        return Err(WorktreeOpError::Conflict);
    }
    if listed.is_empty() || registered.is_some() {
        return Err(WorktreeOpError::Conflict);
    }
    if !exists {
        return Ok(RecreateTargetState::Ready {
            restore_empty_dir: false,
        });
    }

    let path = Path::new(target_path);
    let meta = fs::symlink_metadata(path).map_err(|_| WorktreeOpError::Failed)?;
    let empty = if meta.is_dir() && !is_symlink_or_junction(path, &meta) {
        fs::read_dir(path)
            .map_err(|_| WorktreeOpError::Failed)?
            .next()
            .is_none()
    } else {
        false
    };

    if !empty {
        if !is_safe_leftover_dir(repo, target_path, container_root, is_windows) {
            return Err(WorktreeOpError::Conflict);
        }
        remove_container_safely_with_retry(target_path, DEFAULT_REMOVE_RETRY_DELAYS_MS)
            .map_err(WorktreeOpError::GitRefused)?;
    }
    Ok(RecreateTargetState::Ready {
        restore_empty_dir: empty,
    })
}

/// Recreates a missing/removed worktree checkout from its existing Git branch (single-repo
/// or multi-repo task folder), re-shares plain entries, and copies local files.
pub(super) fn recreate_worktree_local(
    project_path: &str,
    worktree: &StoredWorktree,
    owner_project_root: Option<&str>,
    project_repos: &[String],
    copy_entries: &[String],
    cancel: Option<&AtomicBool>,
    is_windows: bool,
) -> Result<Vec<AgentDirCopy>, WorktreeOpError> {
    check_cancelled(cancel)?;
    if branch_problem(&worktree.branch).is_some() {
        return Err(WorktreeOpError::InvalidRequest);
    }

    let multi_repo = !worktree.repositories.is_empty();
    let single = [StoredWorktreeRepo {
        repo: project_path.to_owned(),
        path: worktree.path.clone(),
        base: worktree.base.clone(),
        base_oid: worktree.base_oid.clone(),
    }];
    let repos: &[StoredWorktreeRepo] = if multi_repo {
        &worktree.repositories
    } else {
        &single
    };

    // Pre-mutation safety check on every repository before creating directories.
    for entry in repos {
        ensure_repo_safe(Path::new(&entry.repo)).map_err(map_pre_err)?;
    }
    for entry in repos {
        if branch_head(&entry.repo, &worktree.branch)
            .map_err(map_pre_err)?
            .is_none()
        {
            return Err(WorktreeOpError::NotFound);
        }
    }

    let mut created_container = false;
    if multi_repo && fs::symlink_metadata(&worktree.path).is_err() {
        let parent = dirname_for_platform(&worktree.path, is_windows);
        if !parent.is_empty() {
            fs::create_dir_all(&parent).map_err(|_| WorktreeOpError::Failed)?;
        }
        fs::create_dir(&worktree.path).map_err(|_| WorktreeOpError::Failed)?;
        created_container = true;
    }

    let mut attempts: Vec<RollbackWorktreeTarget> = Vec::new();
    let all_paths: Vec<String> = repos.iter().map(|e| e.path.clone()).collect();
    let all_path_refs: Vec<&str> = all_paths.iter().map(String::as_str).collect();
    let layers = group_by_nesting_layers(repos, |entry| entry.path.as_str(), is_windows);

    let outcome: Result<Vec<AgentDirCopy>, WorktreeOpError> = (|| {
        for layer in layers {
            for entry in layer {
                check_cancelled(cancel)?;
                prune_repo(&entry.repo);
                let Some(oid) = branch_head(&entry.repo, &worktree.branch)
                    .map_err(|_| WorktreeOpError::Failed)?
                else {
                    return Err(WorktreeOpError::NotFound);
                };
                let container_opt = multi_repo.then_some(worktree.path.as_str());
                let RecreateTargetState::Ready { restore_empty_dir } = prepare_target_for_recreate(
                    &entry.repo,
                    &entry.path,
                    container_opt,
                    is_windows,
                )?
                else {
                    continue;
                };
                let parent = dirname_for_platform(&entry.path, is_windows);
                if !parent.is_empty() {
                    fs::create_dir_all(&parent).map_err(|_| WorktreeOpError::Failed)?;
                }
                let mut add_args: Vec<&str> = Vec::new();
                if has_nested_child(&entry.path, &all_path_refs, is_windows) {
                    add_args.extend(["-c", "submodule.recurse=false"]);
                }
                add_args.extend([
                    "worktree",
                    "add",
                    "--",
                    entry.path.as_str(),
                    worktree.branch.as_str(),
                ]);

                attempts.push(RollbackWorktreeTarget {
                    repo: entry.repo.clone(),
                    path: entry.path.clone(),
                    base_oid: oid,
                    branch_existed_before: true,
                    worktree_registered_before: false,
                    dir_existed_before: restore_empty_dir,
                    worktree_add_succeeded: false,
                    restore_empty_dir,
                });
                let res = run_worktree_add(
                    &entry.repo,
                    &entry.path,
                    &add_args,
                    None,
                    cancel,
                    is_windows,
                )?;
                if !res.ok() {
                    return Err(WorktreeOpError::GitRefused(git_failure_message(
                        "git worktree add",
                        &res,
                    )));
                }
                if let Some(last) = attempts.last_mut() {
                    last.worktree_add_succeeded = true;
                }
                verify_dot_git(&entry.path, is_windows).map_err(WorktreeOpError::GitRefused)?;
            }
        }
        check_cancelled(cancel)?;
        let copies = if multi_repo {
            let raw_owner = owner_project_root.unwrap_or(project_path);
            let owner_root = canonicalize_clean(raw_owner, is_windows)
                .unwrap_or_else(|| resolve_path(raw_owner, is_windows));
            let mut all_proj_repos: Vec<String> = project_repos.to_vec();
            for entry in repos {
                if !all_proj_repos
                    .iter()
                    .any(|r| same_path(r, &entry.repo, is_windows))
                {
                    all_proj_repos.push(entry.repo.clone());
                }
            }
            let owner_is_repo =
                all_proj_repos.iter().any(|r| {
                    same_path(&owner_root, r, is_windows) || is_inside(&owner_root, r, is_windows)
                }) || fs::symlink_metadata(join_path(&owner_root, ".git", is_windows)).is_ok();
            if !owner_is_repo {
                let mappings: Vec<RepoPathMapping> = repos
                    .iter()
                    .map(|e| RepoPathMapping {
                        repo: e.repo.clone(),
                        path: e.path.clone(),
                    })
                    .collect();
                let target_root = infer_task_folder_project_root(
                    &worktree.path,
                    &owner_root,
                    project_path,
                    worktree.cwd.as_deref().unwrap_or(&worktree.path),
                    &mappings,
                    is_windows,
                );
                share_plain_entries(&owner_root, &target_root, &all_proj_repos, is_windows)
                    .map_err(|_| WorktreeOpError::Failed)?
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if let Some(ref cwd) = worktree.cwd {
            fs::create_dir_all(cwd).map_err(|_| WorktreeOpError::Failed)?;
        }
        for entry in repos {
            let target = if multi_repo {
                entry.path.as_str()
            } else {
                worktree.cwd.as_deref().unwrap_or(&worktree.path)
            };
            let _ = copy_local_files(&entry.repo, target, copy_entries, is_windows);
        }
        Ok(copies)
    })();

    if outcome.is_err() {
        if multi_repo {
            rollback_task_folder(
                &worktree.path,
                &worktree.branch,
                &attempts,
                created_container,
                is_windows,
            );
        } else if let Some(target) = attempts.first() {
            rollback_attempted_worktree(target, &worktree.branch, None, is_windows);
        }
    }
    outcome
}

/// Non-destructively prunes stale worktree metadata and expired `refs/kettu/removed/*` refs
/// for a missing worktree whose repositories remain on disk.
pub(super) fn prune_missing_worktree_local(
    project_path: &str,
    worktree: &StoredWorktree,
) -> Result<bool, WorktreeOpError> {
    if is_existing_dir(&worktree.path) {
        return Ok(false);
    }
    let now_secs = OffsetDateTime::now_utc().unix_timestamp();
    if worktree.repositories.is_empty() {
        if !is_existing_dir(project_path) {
            return Ok(false);
        }
        ensure_repo_safe(Path::new(project_path)).map_err(map_pre_err)?;
        prune_repo(project_path);
        let _ = drop_saved_refs(project_path, now_secs, None);
        return Ok(true);
    }
    for entry in &worktree.repositories {
        if is_existing_dir(&entry.path) {
            return Ok(false);
        }
    }
    for entry in &worktree.repositories {
        if is_existing_dir(&entry.repo) {
            ensure_repo_safe(Path::new(&entry.repo)).map_err(map_pre_err)?;
        }
    }
    let mut pruned = false;
    for entry in &worktree.repositories {
        if is_existing_dir(&entry.repo) {
            prune_repo(&entry.repo);
            let _ = drop_saved_refs(&entry.repo, now_secs, None);
            pruned = true;
        }
    }
    Ok(pruned)
}

// ---------------------------------------------------------------------------
// External linked worktree resolution (mirrors `host-kernel/src/worktrees/ops.rs`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(super) struct LinkedWorktreeInfo {
    pub(super) main_repo_path: String,
    pub(super) worktree_path: String,
    pub(super) branch: Option<String>,
    pub(super) head_oid: Option<String>,
    pub(super) base: String,
    pub(super) base_oid: Option<String>,
    pub(super) bare_main: bool,
}

#[derive(Debug, Clone)]
pub(super) enum LinkedWorktreeResolution {
    NotLinkedWorktree,
    Invalid,
    Linked(LinkedWorktreeInfo),
}

fn is_worktree_gitdir_pointer(pointer: &str) -> bool {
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

fn stderr_mentions_broken_worktree(stderr: &str) -> bool {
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

/// Verifies via Git metadata and mutual `.git` <-> `gitdir` pointer checks whether `target_path`
/// is an active linked Git worktree and resolves its owning main repository and base metadata.
pub(super) fn resolve_linked_worktree(
    target_path: &str,
    is_windows: bool,
) -> LinkedWorktreeResolution {
    let requested_path = canonicalize_clean(target_path, is_windows)
        .unwrap_or_else(|| resolve_path(target_path, is_windows));

    let dot_git = join_path(&requested_path, ".git", is_windows);
    if let Ok(meta) = fs::symlink_metadata(&dot_git)
        && is_symlink_or_junction(Path::new(&dot_git), &meta)
    {
        return LinkedWorktreeResolution::Invalid;
    }

    let rev = match run_git(
        Path::new(&requested_path),
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
        COMMAND_TIMEOUT,
    ) {
        Ok(out) => out,
        Err("operation_restricted") => return LinkedWorktreeResolution::Invalid,
        Err(_) => {
            if let Some(pointer) = read_dot_git_pointer(&requested_path, is_windows)
                && is_worktree_gitdir_pointer(&pointer)
            {
                return LinkedWorktreeResolution::Invalid;
            }
            return LinkedWorktreeResolution::NotLinkedWorktree;
        }
    };

    if !rev.ok() {
        if let Some(pointer) = read_dot_git_pointer(&requested_path, is_windows)
            && is_worktree_gitdir_pointer(&pointer)
        {
            return LinkedWorktreeResolution::Invalid;
        }
        if stderr_mentions_broken_worktree(&rev.stderr) {
            return LinkedWorktreeResolution::Invalid;
        }
        return LinkedWorktreeResolution::NotLinkedWorktree;
    }

    let lines: Vec<&str> = rev
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 3 {
        return LinkedWorktreeResolution::NotLinkedWorktree;
    }

    let resolved_top = resolve_git_path(&requested_path, lines[0], is_windows);
    let resolved_git = resolve_git_path(&requested_path, lines[1], is_windows);
    let resolved_common = resolve_git_path(&requested_path, lines[2], is_windows);
    let toplevel = canonicalize_clean(&resolved_top, is_windows).unwrap_or(resolved_top);
    let git_dir = canonicalize_clean(&resolved_git, is_windows).unwrap_or(resolved_git);
    let common_dir = canonicalize_clean(&resolved_common, is_windows).unwrap_or(resolved_common);

    if same_path(&git_dir, &common_dir, is_windows) {
        return LinkedWorktreeResolution::NotLinkedWorktree;
    }
    if !is_inside(&git_dir, &common_dir, is_windows) {
        return LinkedWorktreeResolution::Invalid;
    }

    let Ok(listed) = list_worktrees(&toplevel, is_windows) else {
        return LinkedWorktreeResolution::Invalid;
    };
    if listed.is_empty() {
        return LinkedWorktreeResolution::Invalid;
    }
    let main_entry = &listed[0];
    let Some(matched) = listed
        .get(1..)
        .unwrap_or(&[])
        .iter()
        .find(|entry| same_path(&entry.path, &toplevel, is_windows))
    else {
        if same_path(&main_entry.path, &toplevel, is_windows) {
            return LinkedWorktreeResolution::NotLinkedWorktree;
        }
        return LinkedWorktreeResolution::Invalid;
    };
    if matched.prunable {
        return LinkedWorktreeResolution::Invalid;
    }

    if verify_mutual_worktree_links(&toplevel, &git_dir, &common_dir, is_windows).is_err() {
        return LinkedWorktreeResolution::Invalid;
    }
    if !main_entry.bare {
        let main_matched = list_worktrees(&main_entry.path, is_windows)
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .skip(1)
                    .find(|entry| same_path(&entry.path, &toplevel, is_windows))
            });
        if main_matched.is_none_or(|entry| entry.prunable) {
            return LinkedWorktreeResolution::Invalid;
        }
    }

    let branch = if matched.detached {
        None
    } else {
        matched.branch.clone()
    };
    let head_oid = match matched.head.clone() {
        Some(oid) => Some(oid),
        None => resolve_commit(&toplevel, "HEAD").ok().flatten(),
    };
    let default_resolved = if main_entry.bare {
        None
    } else {
        resolve_default_base(&main_entry.path).ok().flatten()
    };

    let (base, base_oid) = if let Some(def) = default_resolved {
        let mut out_oid = def.base_oid.clone();
        if let Some(ref h_oid) = head_oid
            && let Ok(mb) = run_git(
                Path::new(&main_entry.path),
                &["merge-base", &def.base_oid, h_oid],
                COMMAND_TIMEOUT,
            )
            && mb.ok()
        {
            let trimmed = mb.stdout.trim();
            if is_commit_oid(trimmed) {
                out_oid = trimmed.to_owned();
            }
        }
        (def.base, Some(out_oid))
    } else {
        (
            branch.clone().unwrap_or_else(|| "HEAD".to_owned()),
            head_oid.clone(),
        )
    };

    LinkedWorktreeResolution::Linked(LinkedWorktreeInfo {
        main_repo_path: main_entry.path.clone(),
        worktree_path: matched.path.clone(),
        branch,
        head_oid,
        base,
        base_oid,
        bare_main: main_entry.bare,
    })
}
