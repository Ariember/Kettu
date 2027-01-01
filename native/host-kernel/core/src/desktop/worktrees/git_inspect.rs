//! Hardened Git worktree inspection and command execution mirroring
//! `native/host-kernel/src/worktrees/ops.rs` and `desktop/git/command`.
//!
//! Shares `crate::git::parse_status_snapshot` for porcelain v2 status counting.
//! Neutralizes repo-local, included, and submodule filter drivers on read and
//! inspection commands while preserving configured filters on explicit
//! `worktree add` checkouts.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::git::parse_status_snapshot;

use super::paths::{
    canonicalize_clean, dirname_for_platform, folder_name, has_parent_dir_segment,
    is_clean_local_absolute_path, is_existing_dir, is_inside, is_symlink_or_junction,
    is_symlink_or_reparse, join_path, nested_child_rel_paths, path_key, path_to_clean_str,
    relative_segments_inside, resolve_git_path, resolve_path, same_path,
};
use super::state::{AgentDirCopy, StoredWorktree};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const NOT_FOUND: &str = "not_found";
const REQUEST_FAILED: &str = "request_failed";

pub(super) const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const HEAVY_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const WORKTREE_ADD_TIMEOUT: Duration = Duration::from_secs(300);
pub(super) const WORKTREE_REMOVE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 256 * 1024;
const MAX_ANCESTOR_STEPS: usize = 64;
const MAX_GITDIR_FILE_BYTES: u64 = 4_096;
const MAX_DOT_GIT_FILE_BYTES: u64 = 64 * 1024;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_CONFIG_FILES: usize = 64;
const MAX_INCLUDE_DEPTH: usize = 10;
const MAX_MODULE_WALK_DEPTH: usize = 6;
const MAX_SUBMODULE_DIRS: usize = 128;

const MAX_CONTAINER_EXTRA_FILES: usize = 10_000;
const COMPARE_CHUNK_BYTES: usize = 64 * 1024;
pub(super) const DEFAULT_AGENT_DIR_MAX_BYTES: u64 = 10 * 1024 * 1024;
pub(super) const DEFAULT_AGENT_DIR_MAX_FILES: usize = 500;
const MAX_SHARE_DEPTH: usize = 2;

pub(super) const LIGHTWEIGHT_AGENT_CONFIG_DIRS: &[&str] = &[
    ".agents",
    ".agent",
    ".claude",
    ".opencode",
    ".codex",
    ".gemini",
    ".kilo",
    ".deveco",
    ".cursor",
    ".qwen",
    ".pi",
    ".grok",
    ".factory",
    ".kimi",
    ".qoder",
    ".codebuddy",
    ".cline",
    ".windsurf",
    ".vibe",
];

const BLOCKED_GIT_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_EXEC_PATH",
];

const REMOVED_CHILD_ENV: &[&str] = &[
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_TEMPLATE_DIR",
    "GIT_FLUSH",
    "GIT_TRACE",
    "GIT_TRACE2",
    "GIT_TRACE2_EVENT",
    "GIT_TRACE2_PERF",
    "GIT_TRACE_PACKET",
    "GIT_TRACE_PERFORMANCE",
    "GIT_TRACE_SETUP",
];

const FIXED_CHILD_ENV: &[(&str, &str)] = &[
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_PAGER", "cat"),
    ("PAGER", "cat"),
    ("GCM_INTERACTIVE", "never"),
    ("NO_PROMPT", "1"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_ALLOW_PROTOCOL", "none"),
    ("LC_ALL", "C"),
];

const BASE_CONFIG_OVERRIDES: &[&str] = &[
    "core.fsmonitor=false",
    "core.quotepath=false",
    "core.pager=cat",
    "core.hooksPath=/dev/null",
    "core.alternateRefsCommand=",
    "core.sshCommand=",
    "core.askPass=",
    "gc.auto=0",
    "maintenance.auto=false",
    "log.showSignature=false",
    "protocol.ext.allow=never",
];

#[derive(Debug, Clone, Default)]
pub(super) struct WorktreeRepoInspection {
    pub(super) repo: String,
    pub(super) path: String,
    pub(super) exists: bool,
    pub(super) branch_exists: bool,
    pub(super) head: Option<String>,
    pub(super) uncommitted: usize,
    pub(super) unpushed: usize,
    pub(super) merged: bool,
    pub(super) checkout: Option<String>,
    pub(super) unsaved_head: bool,
    pub(super) unlisted: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct WorktreeInspection {
    pub(super) exists: bool,
    pub(super) branch_exists: bool,
    pub(super) head: Option<String>,
    pub(super) uncommitted: usize,
    pub(super) unpushed: usize,
    pub(super) merged: bool,
    pub(super) checkout: Option<String>,
    pub(super) unsaved_head: bool,
    pub(super) unlisted: bool,
    pub(super) repositories: Vec<WorktreeRepoInspection>,
}

#[derive(Debug, Clone)]
pub(super) struct ListedWorktree {
    pub(super) path: String,
    pub(super) head: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) prunable: bool,
    pub(super) detached: bool,
    pub(super) bare: bool,
}

#[derive(Debug)]
pub(super) struct GitOutput {
    pub(super) code: Option<i32>,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

impl GitOutput {
    pub(super) fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

pub(super) fn inspect_worktree(
    project_path: &str,
    worktree: &StoredWorktree,
    is_windows: bool,
) -> Result<WorktreeInspection, &'static str> {
    if project_path.starts_with("kettu-host:")
        || worktree.path.starts_with("kettu-host:")
        || worktree
            .cwd
            .as_deref()
            .is_some_and(|c| c.starts_with("kettu-host:"))
        || worktree
            .repo
            .as_deref()
            .is_some_and(|r| r.starts_with("kettu-host:"))
    {
        return Err(OPERATION_RESTRICTED);
    }
    if !is_clean_local_absolute_path(project_path, is_windows)
        || !is_clean_local_absolute_path(&worktree.path, is_windows)
    {
        return Err(INVALID_REQUEST);
    }
    if let Some(cwd) = worktree.cwd.as_deref()
        && !is_clean_local_absolute_path(cwd, is_windows)
    {
        return Err(INVALID_REQUEST);
    }
    if let Some(repo) = worktree.repo.as_deref()
        && !is_clean_local_absolute_path(repo, is_windows)
    {
        return Err(INVALID_REQUEST);
    }

    if worktree.repositories.is_empty() {
        let repo_path = worktree.repo.as_deref().unwrap_or(project_path);
        return inspect_one(
            repo_path,
            &worktree.path,
            &worktree.branch,
            &worktree.base,
            &worktree.base_oid,
            None,
            &[],
            is_windows,
        );
    }

    for entry in &worktree.repositories {
        if entry.repo.starts_with("kettu-host:") || entry.path.starts_with("kettu-host:") {
            return Err(OPERATION_RESTRICTED);
        }
        if !is_clean_local_absolute_path(&entry.repo, is_windows)
            || !is_clean_local_absolute_path(&entry.path, is_windows)
        {
            return Err(INVALID_REQUEST);
        }
    }

    let container_there = is_existing_dir(&worktree.path);
    let all_paths: Vec<&str> = worktree
        .repositories
        .iter()
        .map(|r| r.path.as_str())
        .collect();
    let mut repo_states = Vec::with_capacity(worktree.repositories.len());
    for entry in &worktree.repositories {
        let managed = nested_child_rel_paths(&entry.path, &all_paths, is_windows);
        let state = inspect_one(
            &entry.repo,
            &entry.path,
            &worktree.branch,
            &entry.base,
            &entry.base_oid,
            Some(&worktree.path),
            &managed,
            is_windows,
        )?;
        repo_states.push(WorktreeRepoInspection {
            repo: entry.repo.clone(),
            path: entry.path.clone(),
            exists: state.exists,
            branch_exists: state.branch_exists,
            head: state.head,
            uncommitted: state.uncommitted,
            unpushed: state.unpushed,
            merged: state.merged,
            checkout: state.checkout,
            unsaved_head: state.unsaved_head,
            unlisted: state.unlisted,
        });
    }

    let mut extra_files = 0usize;
    if container_there {
        extra_files = count_task_folder_extra_files(project_path, worktree, is_windows);
    }

    let exists = container_there || repo_states.iter().any(|r| r.exists);
    let branch_exists = repo_states.iter().any(|r| r.branch_exists);
    let head = repo_states.iter().find_map(|r| r.head.clone());
    let uncommitted = repo_states
        .iter()
        .map(|r| r.uncommitted)
        .sum::<usize>()
        .saturating_add(extra_files);
    let unpushed = repo_states.iter().map(|r| r.unpushed).sum::<usize>();
    let with_branch: Vec<&WorktreeRepoInspection> =
        repo_states.iter().filter(|r| r.branch_exists).collect();
    let merged = !with_branch.is_empty() && with_branch.iter().all(|r| r.merged);
    let unsaved_head = repo_states.iter().any(|r| r.unsaved_head);
    let unlisted = repo_states.iter().any(|r| r.unlisted);

    Ok(WorktreeInspection {
        exists,
        branch_exists,
        head,
        uncommitted,
        unpushed,
        merged,
        checkout: None,
        unsaved_head,
        unlisted,
        repositories: repo_states,
    })
}

/// Fast existence re-check for setup action validation (`retrySetup`/`skipSetup`).
pub(super) fn worktree_exists_on_disk(
    project_path: &str,
    worktree: &StoredWorktree,
    is_windows: bool,
) -> Result<bool, &'static str> {
    let insp = inspect_worktree(project_path, worktree, is_windows)?;
    Ok(insp.exists)
}

#[allow(clippy::too_many_arguments)]
fn inspect_one(
    repo_path: &str,
    worktree_path: &str,
    branch: &str,
    base_ref_name: &str,
    base_oid: &str,
    container_root: Option<&str>,
    managed_child_paths: &[String],
    is_windows: bool,
) -> Result<WorktreeInspection, &'static str> {
    let folder_there = is_existing_dir(worktree_path);
    if !is_existing_dir(repo_path) {
        if !folder_there {
            return Ok(WorktreeInspection::default());
        }
        return Err(REQUEST_FAILED);
    }

    let own = entry_of(repo_path, worktree_path, is_windows)?;
    let there = folder_there && own.is_some();
    let leftover_there = folder_there
        && !there
        && is_safe_leftover_dir(repo_path, worktree_path, container_root, is_windows);
    let exists = there || leftover_there;
    let unlisted = folder_there && !there;

    let head = branch_head(repo_path, branch)?;
    let uncommitted = if there {
        count_entries(worktree_path, managed_child_paths, is_windows)?
    } else {
        0
    };

    let targets = merge_targets(repo_path, base_ref_name)?;
    let base = if head.is_some() {
        (!base_oid.is_empty()).then(|| base_oid.to_owned())
    } else {
        resolve_commit(repo_path, base_oid)?
    };
    let mut known = Vec::new();
    for oid in base.into_iter().chain(targets.iter().cloned()) {
        if !known.contains(&oid) {
            known.push(oid);
        }
    }

    let mut unpushed = 0usize;
    let mut merged = false;
    if let Some(head_oid) = head.as_deref() {
        let excluded: Vec<&str> = known.iter().map(String::as_str).collect();
        unpushed = revision_count(repo_path, head_oid, &excluded)?;
        let base_merged = !base_oid.is_empty() && is_ancestor(repo_path, head_oid, base_oid)?;
        merged = base_merged || merged_into(repo_path, head_oid, &targets)?;
        known.push(head_oid.to_owned());
    }

    let checkout = own.as_ref().and_then(|e| e.head.clone());
    let unsaved = if let Some(oid) = checkout.as_deref()
        && checkout != head
    {
        has_unsaved_commits(repo_path, oid, &known)?
    } else {
        false
    };

    let unsaved_head = unsaved || (there && checkout.is_none());

    Ok(WorktreeInspection {
        exists,
        branch_exists: head.is_some(),
        head,
        uncommitted,
        unpushed,
        merged,
        checkout,
        unsaved_head,
        unlisted,
        repositories: Vec::new(),
    })
}

pub(super) fn entry_of(
    repo_path: &str,
    worktree_path: &str,
    is_windows: bool,
) -> Result<Option<ListedWorktree>, &'static str> {
    let listed = list_worktrees(repo_path, is_windows)?;
    let target = canonicalize_clean(worktree_path, is_windows)
        .unwrap_or_else(|| resolve_path(worktree_path, is_windows));
    Ok(listed
        .into_iter()
        .find(|entry| same_path(&entry.path, &target, is_windows)))
}

pub(super) fn list_worktrees(
    repo_path: &str,
    is_windows: bool,
) -> Result<Vec<ListedWorktree>, &'static str> {
    let res = run_git(
        Path::new(repo_path),
        &["worktree", "list", "--porcelain", "-z"],
        COMMAND_TIMEOUT,
    )?;
    if !res.ok() {
        return Err(REQUEST_FAILED);
    }
    Ok(parse_worktree_list(&res.stdout, is_windows))
}

fn parse_worktree_list(output: &str, is_windows: bool) -> Vec<ListedWorktree> {
    let mut listed: Vec<ListedWorktree> = Vec::new();
    for field in output.split('\0') {
        if let Some(wt_path) = field.strip_prefix("worktree ") {
            let resolved = canonicalize_clean(wt_path, is_windows)
                .unwrap_or_else(|| resolve_path(wt_path, is_windows));
            listed.push(ListedWorktree {
                path: resolved,
                head: None,
                branch: None,
                prunable: false,
                detached: false,
                bare: false,
            });
        } else if let Some(current) = listed.last_mut() {
            if let Some(oid_raw) = field.strip_prefix("HEAD ") {
                let oid = oid_raw.trim();
                if is_commit_oid(oid) && !oid.bytes().all(|b| b == b'0') {
                    current.head = Some(oid.to_owned());
                }
            } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                current.branch = Some(branch.to_owned());
            } else if field == "prunable" || field.starts_with("prunable ") {
                current.prunable = true;
            } else if field == "detached" {
                current.detached = true;
            } else if field == "bare" {
                current.bare = true;
            }
        }
    }
    listed
}

pub(super) fn is_commit_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(super) fn resolve_commit(cwd: &str, rev: &str) -> Result<Option<String>, &'static str> {
    if rev.is_empty() || rev.contains('\0') {
        return Ok(None);
    }
    let rev_arg = format!("{rev}^{{commit}}");
    let res = run_git(
        Path::new(cwd),
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &rev_arg,
        ],
        COMMAND_TIMEOUT,
    )?;
    if res.code == Some(1) {
        return Ok(None);
    }
    if !res.ok() {
        return Err(REQUEST_FAILED);
    }
    let trimmed = res.stdout.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

pub(super) fn branch_head(cwd: &str, branch: &str) -> Result<Option<String>, &'static str> {
    resolve_commit(cwd, &format!("refs/heads/{branch}"))
}

fn upstream_commit(repo: &str, base: &str) -> Result<Option<String>, &'static str> {
    let reference = if base == "HEAD" {
        let res = run_git(
            Path::new(repo),
            &["symbolic-ref", "--quiet", "HEAD"],
            COMMAND_TIMEOUT,
        )?;
        if res.code == Some(1) {
            return Ok(None);
        }
        if !res.ok() {
            return Err(REQUEST_FAILED);
        }
        res.stdout.trim().to_owned()
    } else {
        format!("refs/heads/{base}")
    };
    if !reference.starts_with("refs/heads/") {
        return Ok(None);
    }
    let res = run_git(
        Path::new(repo),
        &[
            "for-each-ref",
            "--format=%(refname)%00%(upstream)",
            &reference,
        ],
        COMMAND_TIMEOUT,
    )?;
    if !res.ok() {
        return Err(REQUEST_FAILED);
    }
    for line in res.stdout.lines() {
        if let Some((name, upstream)) = line.split_once('\0')
            && name == reference
            && !upstream.is_empty()
        {
            return resolve_commit(repo, upstream);
        }
    }
    Ok(None)
}

fn merge_targets(repo_path: &str, base_ref_name: &str) -> Result<Vec<String>, &'static str> {
    let remote_origin_ref = (!base_ref_name.starts_with("refs/")
        && !base_ref_name.starts_with("origin/")
        && base_ref_name != "HEAD")
        .then(|| format!("refs/remotes/origin/{base_ref_name}"));

    let r1 = resolve_commit(repo_path, base_ref_name)?;
    let r2 = upstream_commit(repo_path, base_ref_name)?;
    let r3 = match remote_origin_ref.as_deref() {
        Some(r) => resolve_commit(repo_path, r)?,
        None => None,
    };
    let r4 = resolve_commit(repo_path, "refs/remotes/origin/HEAD")?;

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for oid in [r1, r2, r3, r4].into_iter().flatten() {
        if seen.insert(oid.clone()) {
            out.push(oid);
        }
    }
    Ok(out)
}

pub(super) fn revision_count(
    repo: &str,
    oid: &str,
    excluded: &[&str],
) -> Result<usize, &'static str> {
    let mut args = vec!["rev-list", "--count", oid, "--not", "--remotes"];
    args.extend_from_slice(excluded);
    let res = run_git(Path::new(repo), &args, HEAVY_COMMAND_TIMEOUT)?;
    if !res.ok() {
        return Err(REQUEST_FAILED);
    }
    res.stdout.trim().parse().map_err(|_| REQUEST_FAILED)
}

pub(super) fn is_ancestor(cwd: &str, a: &str, b: &str) -> Result<bool, &'static str> {
    let res = run_git(
        Path::new(cwd),
        &["merge-base", "--is-ancestor", a, b],
        COMMAND_TIMEOUT,
    )?;
    if res.code == Some(1) {
        return Ok(false);
    }
    if !res.ok() {
        return Err(REQUEST_FAILED);
    }
    Ok(true)
}

fn merges_to_nothing(cwd: &str, target: &str, head: &str) -> Result<bool, &'static str> {
    let merged = run_git(
        Path::new(cwd),
        &["merge-tree", "--write-tree", target, head],
        HEAVY_COMMAND_TIMEOUT,
    )?;
    if merged.code == Some(1) {
        return Ok(false);
    }
    if !merged.ok() {
        return Ok(false);
    }
    let tree_arg = format!("{target}^{{tree}}");
    let tree = run_git(
        Path::new(cwd),
        &["rev-parse", "--verify", "--quiet", &tree_arg],
        COMMAND_TIMEOUT,
    )?;
    if !tree.ok() {
        return Ok(false);
    }
    Ok(merged.stdout.split('\n').next().unwrap_or("").trim() == tree.stdout.trim())
}

fn cherry_picked_into(cwd: &str, target: &str, head: &str) -> Result<bool, &'static str> {
    let range = format!("{target}..{head}");
    let merges = run_git(
        Path::new(cwd),
        &["rev-list", "--merges", "--max-count=1", &range],
        HEAVY_COMMAND_TIMEOUT,
    )?;
    if !merges.ok() || !merges.stdout.trim().is_empty() {
        return Ok(false);
    }
    let res = run_git(
        Path::new(cwd),
        &["cherry", target, head],
        HEAVY_COMMAND_TIMEOUT,
    )?;
    if !res.ok() {
        return Ok(false);
    }
    let lines: Vec<&str> = res
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    Ok(!lines.is_empty() && lines.iter().all(|l| l.starts_with('-')))
}

fn merged_into(repo_path: &str, head: &str, targets: &[String]) -> Result<bool, &'static str> {
    for target in targets {
        if is_ancestor(repo_path, head, target)? {
            return Ok(true);
        }
    }
    for target in targets {
        if merges_to_nothing(repo_path, target, head)?
            || cherry_picked_into(repo_path, target, head)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_unsaved_commits(repo_path: &str, oid: &str, known: &[String]) -> Result<bool, &'static str> {
    let excluded: Vec<&str> = known.iter().map(String::as_str).collect();
    if revision_count(repo_path, oid, &excluded)? == 0 {
        return Ok(false);
    }
    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    for t in known.iter().cloned() {
        if seen.insert(t.clone()) {
            targets.push(t);
        }
    }
    for candidate in [
        "refs/remotes/origin/dev",
        "refs/remotes/origin/develop",
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
    ] {
        if let Some(resolved) = resolve_commit(repo_path, candidate)?
            && seen.insert(resolved.clone())
        {
            targets.push(resolved);
        }
    }
    Ok(!merged_into(repo_path, oid, &targets)?)
}

/// Counts uncommitted entries in `worktree_path`, sharing `crate::git::parse_status_snapshot`
/// on `--porcelain=v2 -z --untracked-files=all` and filtering managed nested child repos.
fn count_entries(
    worktree_path: &str,
    managed_child_paths: &[String],
    is_windows: bool,
) -> Result<usize, &'static str> {
    let res = run_git(
        Path::new(worktree_path),
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
        COMMAND_TIMEOUT,
    )?;
    if !res.ok() {
        return Err(REQUEST_FAILED);
    }
    let snap = parse_status_snapshot(&res.stdout, None);
    let mut count = snap.changed_count as usize;
    if !managed_child_paths.is_empty() && count > 0 {
        let managed: HashSet<String> = managed_child_paths
            .iter()
            .map(|value| {
                let normalized = value.replace('\\', "/");
                let trimmed = normalized.trim_end_matches('/');
                if is_windows {
                    trimmed.to_lowercase()
                } else {
                    trimmed.to_owned()
                }
            })
            .filter(|v| !v.is_empty())
            .collect();
        if !managed.is_empty() {
            let mut iter = res.stdout.split('\0');
            while let Some(record) = iter.next() {
                if record.starts_with("2 ") {
                    let _ = iter.next();
                    continue;
                }
                if record.starts_with("1 .M ")
                    && let Some(path) = fields_after(record, 8)
                {
                    let rel = path.replace('\\', "/");
                    let trimmed = rel.trim_end_matches('/');
                    let key = if is_windows {
                        trimmed.to_lowercase()
                    } else {
                        trimmed.to_owned()
                    };
                    if managed.contains(&key) {
                        count = count.saturating_sub(1);
                    }
                }
            }
        }
    }
    Ok(count)
}

fn fields_after(record: &str, count: usize) -> Option<&str> {
    let bytes = record.as_bytes();
    let mut at = 0usize;
    for _ in 0..count {
        let rel = bytes[at..].iter().position(|&b| b == b' ')?;
        at += rel + 1;
    }
    let tail = &record[at..];
    (!tail.is_empty()).then_some(tail)
}

pub(super) fn is_safe_leftover_dir(
    repo_path: &str,
    target_path: &str,
    container_root: Option<&str>,
    is_windows: bool,
) -> bool {
    let target = Path::new(target_path);
    let Ok(info) = fs::symlink_metadata(target) else {
        return false;
    };
    if !info.is_dir() || is_symlink_or_reparse(&info) {
        return false;
    }
    let canonical_target = canonicalize_clean(target_path, is_windows)
        .unwrap_or_else(|| resolve_path(target_path, is_windows));
    let canonical_repo = canonicalize_clean(repo_path, is_windows)
        .unwrap_or_else(|| resolve_path(repo_path, is_windows));

    let canonical_repo_root = run_git(
        Path::new(repo_path),
        &["rev-parse", "--show-toplevel"],
        COMMAND_TIMEOUT,
    )
    .ok()
    .filter(GitOutput::ok)
    .map(|r| r.stdout.trim().to_owned())
    .filter(|s| !s.is_empty())
    .map(|s| resolve_git_path(repo_path, &s, is_windows))
    .and_then(|top| canonicalize_clean(&top, is_windows).or(Some(top)))
    .unwrap_or_else(|| canonical_repo.clone());

    if same_path(&canonical_target, &canonical_repo, is_windows)
        || is_inside(&canonical_repo, &canonical_target, is_windows)
        || same_path(&canonical_target, &canonical_repo_root, is_windows)
        || is_inside(&canonical_repo_root, &canonical_target, is_windows)
    {
        return false;
    }

    if let Some(container) = container_root {
        let canon_container = canonicalize_clean(container, is_windows)
            .unwrap_or_else(|| resolve_path(container, is_windows));
        if is_inside(&canonical_target, &canon_container, is_windows) {
            return true;
        }
    }

    let repo_name = folder_name(&canonical_repo_root, is_windows);
    let parent = dirname_for_platform(&canonical_repo_root, is_windows);
    let beside_root = join_path(&parent, &format!("{repo_name}-worktrees"), is_windows);
    if is_inside(&canonical_target, &beside_root, is_windows) {
        return true;
    }

    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .and_then(|v| v.into_string().ok())
    {
        let canonical_home = canonicalize_clean(&home, is_windows)
            .unwrap_or_else(|| resolve_path(&home, is_windows));
        let home_root = join_path(
            &join_path(&canonical_home, ".kettu", is_windows),
            "worktrees",
            is_windows,
        );
        if is_inside(&canonical_target, &home_root, is_windows) {
            return true;
        }
    }

    let dot_git = join_path(&canonical_target, ".git", is_windows);
    if let Ok(Some(text)) = read_bounded_utf8(Path::new(&dot_git), MAX_DOT_GIT_FILE_BYTES)
        && text.trim_start().starts_with("gitdir:")
    {
        return true;
    }

    false
}

// ---------------------------------------------------------------------------
// Task-folder extra-file counter (mirrors `host-kernel/src/worktrees/task_folder.rs`)
// ---------------------------------------------------------------------------

fn is_copied_agent_dir(name: &str, win_share_mode: bool) -> bool {
    if !win_share_mode {
        return name == ".agents";
    }
    LIGHTWEIGHT_AGENT_CONFIG_DIRS
        .iter()
        .any(|dir| name.eq_ignore_ascii_case(dir))
}

pub(super) fn agent_digest(root: &Path) -> Option<String> {
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut remaining = DEFAULT_AGENT_DIR_MAX_BYTES;
    let mut lines = Vec::new();
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).ok()?;
            if is_symlink_or_reparse(&meta) {
                continue;
            }
            let name = format!("{prefix}{}", entry.file_name().to_str()?);
            if meta.is_dir() {
                stack.push((path, format!("{name}/")));
            } else if meta.is_file() {
                if lines.len() >= DEFAULT_AGENT_DIR_MAX_FILES || meta.len() > remaining {
                    return None;
                }
                let mut hash = Sha256::new();
                let bytes =
                    io::copy(&mut File::open(path).ok()?.take(remaining + 1), &mut hash).ok()?;
                remaining = remaining.checked_sub(bytes)?;
                lines.push(format!(
                    "{:x} {}",
                    hash.finalize(),
                    serde_json::to_string(&name).ok()?
                ));
            }
        }
    }
    lines.sort();
    Some(format!("{:x}", Sha256::digest(lines.join("\n").as_bytes())))
}

pub(super) fn same_file_content(file_a: &Path, file_b: &Path) -> bool {
    let Ok(info_a) = fs::symlink_metadata(file_a) else {
        return false;
    };
    let Ok(info_b) = fs::metadata(file_b) else {
        return false;
    };
    if is_symlink_or_reparse(&info_a)
        || !info_a.is_file()
        || !info_b.is_file()
        || info_a.len() != info_b.len()
    {
        return false;
    }
    if info_a.len() == 0 {
        return true;
    }
    let (Ok(mut fh_a), Ok(mut fh_b)) = (File::open(file_a), File::open(file_b)) else {
        return false;
    };
    let buf_len = (info_a.len() as usize).min(COMPARE_CHUNK_BYTES);
    let mut buf_a = vec![0u8; buf_len];
    let mut buf_b = vec![0u8; buf_len];
    let mut remaining = info_a.len();
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf_len);
        if fh_a.read_exact(&mut buf_a[..to_read]).is_err()
            || fh_b.read_exact(&mut buf_b[..to_read]).is_err()
            || buf_a[..to_read] != buf_b[..to_read]
        {
            return false;
        }
        remaining -= to_read as u64;
    }
    true
}

fn is_unmodified_shared_copy(
    win_share_mode: bool,
    file_path: &str,
    source_dir: &str,
    target_dir: &str,
    repository_paths: &[String],
    is_windows: bool,
) -> bool {
    let target_dir = resolve_path(target_dir, is_windows);
    let Some(parts) = relative_segments_inside(&target_dir, file_path, is_windows) else {
        return false;
    };
    let mut eligible = false;
    let mut cur = target_dir;
    for (depth, seg) in parts.iter().enumerate() {
        if (win_share_mode && depth + 1 == parts.len()) || is_copied_agent_dir(seg, win_share_mode)
        {
            eligible = true;
            break;
        }
        let next = join_path(&cur, seg, is_windows);
        let is_wrapper = depth < MAX_SHARE_DEPTH
            && repository_paths
                .iter()
                .any(|repo_path| is_inside(repo_path, &next, is_windows));
        if !is_wrapper {
            break;
        }
        cur = next;
    }
    if !eligible {
        return false;
    }
    let mut source_file = resolve_path(source_dir, is_windows);
    for seg in &parts {
        source_file = join_path(&source_file, seg, is_windows);
    }
    same_file_content(Path::new(file_path), Path::new(&source_file))
}

fn count_task_folder_extra_files(
    project_path: &str,
    worktree: &StoredWorktree,
    is_windows: bool,
) -> usize {
    let canonical_container = canonicalize_clean(&worktree.path, is_windows)
        .unwrap_or_else(|| resolve_path(&worktree.path, is_windows));
    let canonical_project = canonicalize_clean(project_path, is_windows)
        .unwrap_or_else(|| resolve_path(project_path, is_windows));
    let resolved_repos: Vec<String> = worktree
        .repositories
        .iter()
        .map(|e| {
            canonicalize_clean(&e.path, is_windows)
                .unwrap_or_else(|| resolve_path(&e.path, is_windows))
        })
        .collect();

    if resolved_repos
        .iter()
        .any(|repo| same_path(repo, &canonical_container, is_windows))
    {
        return 0;
    }

    let owner_is_repo =
        worktree.repositories.iter().any(|entry| {
            same_path(&canonical_project, &entry.repo, is_windows)
                || is_inside(&canonical_project, &entry.repo, is_windows)
        }) || fs::symlink_metadata(join_path(&canonical_project, ".git", is_windows)).is_ok();

    let shared_root: Option<(String, String)> = if owner_is_repo {
        None
    } else {
        let target_dir = match worktree.cwd.as_deref() {
            Some(cwd) => {
                canonicalize_clean(cwd, is_windows).unwrap_or_else(|| resolve_path(cwd, is_windows))
            }
            None => canonical_container.clone(),
        };
        let target_in_container = same_path(&target_dir, &canonical_container, is_windows)
            || is_inside(&target_dir, &canonical_container, is_windows);
        Some((
            canonical_project,
            if target_in_container {
                target_dir
            } else {
                canonical_container.clone()
            },
        ))
    };

    let repo_keys: HashSet<String> = resolved_repos
        .iter()
        .map(|r| path_key(r, is_windows))
        .collect();
    let copies: HashMap<String, &AgentDirCopy> = worktree
        .agent_copies
        .iter()
        .map(|copy| (path_key(&copy.path, is_windows), copy))
        .collect();

    let mut count = 0usize;
    let mut stack = vec![(canonical_container, None::<&AgentDirCopy>)];
    while let Some((dir, in_copy)) = stack.pop() {
        if count >= MAX_CONTAINER_EXTRA_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if count >= MAX_CONTAINER_EXTRA_FILES {
                break;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let target = join_path(&dir, &name, is_windows);
            if repo_keys.contains(&path_key(&target, is_windows)) {
                continue;
            }
            let target_path = Path::new(&target);
            let Ok(info) = fs::symlink_metadata(target_path) else {
                continue;
            };
            if is_symlink_or_reparse(&info) {
                continue;
            }
            if info.is_dir() {
                let copy = in_copy.or_else(|| copies.get(&path_key(&target, is_windows)).copied());
                if in_copy.is_none()
                    && let Some(copy) = copy
                    && agent_digest(target_path).as_deref() == Some(copy.digest.as_str())
                {
                    continue;
                }
                stack.push((target, copy));
                continue;
            }
            if !info.is_file() {
                continue;
            }
            if let Some(copy) = in_copy
                && let Some(parts) = relative_segments_inside(&copy.path, &target, is_windows)
            {
                let src = Path::new(&copy.source).join(parts.iter().collect::<PathBuf>());
                if same_file_content(target_path, &src) {
                    continue;
                }
            }
            if let Some((source_dir, target_dir)) = shared_root.as_ref()
                && is_unmodified_shared_copy(
                    is_windows,
                    &target,
                    source_dir,
                    target_dir,
                    &resolved_repos,
                    is_windows,
                )
            {
                continue;
            }
            count += 1;
        }
    }
    count
}

// ---------------------------------------------------------------------------
// Hardened read-only Git process runner
// ---------------------------------------------------------------------------

struct RepoDirs {
    work_tree: Option<PathBuf>,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

pub(super) fn run_git(
    root: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<GitOutput, &'static str> {
    run_git_inner(root, args, timeout, None, false)
}

/// Runs a hardened Git mutation command (without `GIT_OPTIONAL_LOCKS=0`), checking repository
/// config safety before spawning. Explicit `worktree add` checkouts preserve configured filters;
/// all other commands neutralize discovered repo-local filters.
pub(super) fn run_git_mut(
    root: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<GitOutput, &'static str> {
    run_git_inner(root, args, timeout, cancel, true)
}

/// Pre-mutation repository safety check: rejects blocked GIT_* env vars, remote paths,
/// symlinked/corrupted `.git` metadata or configs, excessive include depth, or missing git.
pub(super) fn ensure_repo_safe(root: &Path) -> Result<(), &'static str> {
    if BLOCKED_GIT_ENV
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(OPERATION_RESTRICTED);
    }
    let is_windows = cfg!(windows);
    let root_str = path_to_clean_str(root, is_windows).ok_or(INVALID_REQUEST)?;
    if root_str.starts_with("kettu-host:") {
        return Err(OPERATION_RESTRICTED);
    }
    if !is_clean_local_absolute_path(&root_str, is_windows) || has_parent_dir_segment(&root_str) {
        return Err(INVALID_REQUEST);
    }
    let effective_root = PathBuf::from(&root_str);
    if !fs::metadata(&effective_root).is_ok_and(|m| m.is_dir()) {
        return Err(NOT_FOUND);
    }
    let repo_dirs = resolve_repo_dirs(&effective_root)?;
    if let Some(dirs) = repo_dirs.as_ref() {
        let _ = discover_repo_local_filter_names(dirs)?;
    }
    let excluded = collect_excluded_keys(&effective_root, repo_dirs.as_ref(), is_windows);
    let path_env = std::env::var("PATH").map_err(|_| REQUEST_FAILED)?;
    let pathext_env = match std::env::var("PATHEXT") {
        Ok(val) => Some(val),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return Err(REQUEST_FAILED),
    };
    resolve_git_executable(&path_env, pathext_env.as_deref(), &excluded, is_windows)
        .ok_or(REQUEST_FAILED)?;
    Ok(())
}

fn is_worktree_add_args(args: &[&str]) -> bool {
    let mut i = 0usize;
    while i < args.len() {
        let arg = args[i];
        if arg == "--" {
            return false;
        }
        if matches!(arg, "-c" | "-C" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        if arg != "worktree" {
            return false;
        }
        for next in &args[i + 1..] {
            if *next == "--" {
                return false;
            }
            if next.starts_with('-') {
                continue;
            }
            return *next == "add";
        }
        return false;
    }
    false
}

fn run_git_inner(
    root: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    is_mutation: bool,
) -> Result<GitOutput, &'static str> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(REQUEST_FAILED);
    }
    if args.is_empty() || args.iter().any(|a| a.contains('\0')) {
        return Err(INVALID_REQUEST);
    }
    if BLOCKED_GIT_ENV
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(OPERATION_RESTRICTED);
    }

    let is_windows = cfg!(windows);
    let root_str = path_to_clean_str(root, is_windows).ok_or(INVALID_REQUEST)?;
    if root_str.starts_with("kettu-host:") {
        return Err(OPERATION_RESTRICTED);
    }
    if !is_clean_local_absolute_path(&root_str, is_windows) || has_parent_dir_segment(&root_str) {
        return Err(INVALID_REQUEST);
    }
    let effective_root = PathBuf::from(&root_str);
    if !fs::metadata(&effective_root).is_ok_and(|m| m.is_dir()) {
        return Err(NOT_FOUND);
    }

    let repo_dirs = resolve_repo_dirs(&effective_root)?;
    let keep_filters = is_mutation && is_worktree_add_args(args);
    let mut filter_overrides: Vec<String> = Vec::new();
    if let Some(dirs) = repo_dirs.as_ref() {
        let names = discover_repo_local_filter_names(dirs)?;
        if !keep_filters {
            filter_overrides.reserve(names.len() * 4);
            for name in names {
                filter_overrides.push(format!("filter.{name}.clean="));
                filter_overrides.push(format!("filter.{name}.smudge="));
                filter_overrides.push(format!("filter.{name}.process="));
                filter_overrides.push(format!("filter.{name}.required=false"));
            }
        }
    }

    let excluded = collect_excluded_keys(&effective_root, repo_dirs.as_ref(), is_windows);
    let path_env = std::env::var("PATH").map_err(|_| REQUEST_FAILED)?;
    let pathext_env = match std::env::var("PATHEXT") {
        Ok(val) => Some(val),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => return Err(REQUEST_FAILED),
    };
    let git_exe = resolve_git_executable(&path_env, pathext_env.as_deref(), &excluded, is_windows)
        .ok_or(REQUEST_FAILED)?;
    let safe_cwd = git_exe
        .parent()
        .filter(|dir| fs::metadata(dir).is_ok_and(|m| m.is_dir()))
        .ok_or(REQUEST_FAILED)?;
    let safe_path = sanitize_path_env(&path_env, &excluded, is_windows);

    let mut cmd = Command::new(&git_exe);
    cmd.current_dir(safe_cwd)
        .arg("-C")
        .arg(&effective_root)
        .arg("--no-pager");
    for pair in BASE_CONFIG_OVERRIDES {
        cmd.arg("-c").arg(pair);
    }
    for pair in &filter_overrides {
        cmd.arg("-c").arg(pair);
    }
    if is_windows {
        cmd.arg("-c").arg("core.longpaths=true");
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for key in REMOVED_CHILD_ENV {
        cmd.env_remove(key);
    }
    for (key, value) in FIXED_CHILD_ENV {
        if is_mutation && *key == "GIT_OPTIONAL_LOCKS" {
            continue;
        }
        cmd.env(key, value);
    }
    if !keep_filters {
        cmd.env("GIT_LFS_SKIP_SMUDGE", "1");
    }
    cmd.env("GIT_EDITOR", "true");
    cmd.env("PATH", &safe_path);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1");
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|_| REQUEST_FAILED)?;
    let stdout_pipe = child.stdout.take().ok_or(REQUEST_FAILED)?;
    let stderr_pipe = child.stderr.take().ok_or(REQUEST_FAILED)?;

    let out_handle = thread::spawn(move || read_pipe_bounded(stdout_pipe, MAX_STDOUT_BYTES));
    let err_handle = thread::spawn(move || read_pipe_bounded(stderr_pipe, MAX_STDERR_BYTES));

    let status = wait_with_timeout(&mut child, timeout, cancel, REQUEST_FAILED)?;
    let out_bytes = out_handle
        .join()
        .map_err(|_| REQUEST_FAILED)?
        .map_err(|_| REQUEST_FAILED)?;
    let err_bytes = err_handle
        .join()
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

    let stdout = String::from_utf8(out_bytes).map_err(|_| REQUEST_FAILED)?;
    let stderr = String::from_utf8_lossy(&err_bytes).into_owned();
    Ok(GitOutput {
        code: status.code(),
        stdout,
        stderr,
    })
}

fn read_pipe_bounded<R: Read>(mut reader: R, limit: usize) -> Result<Vec<u8>, ()> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return Ok(buf),
            Ok(n) => {
                if buf.len().saturating_add(n) > limit {
                    return Err(());
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(()),
        }
    }
}

fn wait_with_timeout(
    child: &mut Child,
    timeout: Duration,
    cancel: Option<&AtomicBool>,
    err_code: &'static str,
) -> Result<ExitStatus, &'static str> {
    let deadline = Instant::now() + timeout;
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(REQUEST_FAILED);
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err_code);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err_code);
            }
        }
    }
}

/// Exact parity with `same_inspection` in `native/host-kernel/src/worktrees/ops.rs`.
pub(super) fn same_inspection(now: &WorktreeInspection, shown: &WorktreeInspection) -> bool {
    if now.exists != shown.exists
        || now.head != shown.head
        || now.uncommitted != shown.uncommitted
        || now.unpushed != shown.unpushed
        || now.unsaved_head != shown.unsaved_head
        || !(now.checkout == shown.checkout || (shown.checkout.is_none() && !shown.unsaved_head))
        || !(now.merged || !shown.merged)
    {
        return false;
    }
    if shown.repositories.is_empty() {
        return now.repositories.is_empty();
    }
    if now.repositories.len() != shown.repositories.len() {
        return false;
    }
    let is_windows = cfg!(windows);
    let shown_by_key: HashMap<String, &WorktreeRepoInspection> = shown
        .repositories
        .iter()
        .map(|entry| (path_key(&entry.path, is_windows), entry))
        .collect();
    now.repositories.iter().all(|entry| {
        shown_by_key
            .get(&path_key(&entry.path, is_windows))
            .is_some_and(|before| {
                entry.exists == before.exists
                    && entry.head == before.head
                    && entry.uncommitted == before.uncommitted
                    && entry.unpushed == before.unpushed
                    && entry.unsaved_head == before.unsaved_head
                    && (entry.checkout == before.checkout
                        || (before.checkout.is_none() && !before.unsaved_head))
                    && (entry.merged || !before.merged)
            })
    })
}

/// Verifies that `worktree_path` holds a valid linked-worktree `.git` file pointing to an
/// existing non-symlink directory.
pub(super) fn verify_dot_git(worktree_path: &str, is_windows: bool) -> Result<String, String> {
    let dot_git_str = join_path(worktree_path, ".git", is_windows);
    let dot_git = Path::new(&dot_git_str);
    let meta = fs::symlink_metadata(dot_git)
        .map_err(|_| "Worktree .git file is missing or unreadable".to_owned())?;
    if is_symlink_or_junction(dot_git, &meta) || !meta.is_file() {
        return Err("Worktree .git entry is not a regular file".to_owned());
    }
    let text = read_bounded_utf8(dot_git, MAX_DOT_GIT_FILE_BYTES)
        .map_err(|_| "Worktree .git file could not be read".to_owned())?
        .ok_or_else(|| "Worktree .git file is missing".to_owned())?;
    let pointer = parse_dot_git_pointer(&text)
        .ok_or_else(|| "Worktree .git file does not contain a gitdir pointer".to_owned())?;
    let resolved_git_dir = resolve_git_path(worktree_path, &pointer, is_windows);
    let dir_meta = fs::symlink_metadata(&resolved_git_dir)
        .map_err(|_| "Worktree gitdir target does not exist".to_owned())?;
    if is_symlink_or_junction(Path::new(&resolved_git_dir), &dir_meta) || !dir_meta.is_dir() {
        return Err("Worktree gitdir target is not a real directory".to_owned());
    }
    let canon_git_dir =
        canonicalize_clean(&resolved_git_dir, is_windows).unwrap_or(resolved_git_dir);
    Ok(canon_git_dir)
}

pub(super) fn parse_dot_git_pointer(text: &str) -> Option<String> {
    let first_line = text
        .trim_start_matches('\u{feff}')
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_end_matches('\r')
        .trim();
    let pointer = first_line
        .strip_prefix("gitdir:")
        .or_else(|| {
            (first_line.len() >= 7 && first_line.as_bytes()[..7].eq_ignore_ascii_case(b"gitdir:"))
                .then(|| &first_line[7..])
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(pointer.to_owned())
}

pub(super) fn read_dot_git_pointer(dir: &str, is_windows: bool) -> Option<String> {
    let dot_git_str = join_path(dir, ".git", is_windows);
    let dot_git = Path::new(&dot_git_str);
    let meta = fs::symlink_metadata(dot_git).ok()?;
    if is_symlink_or_junction(dot_git, &meta) || !meta.is_file() {
        return None;
    }
    let text = read_bounded_utf8(dot_git, MAX_DOT_GIT_FILE_BYTES).ok()??;
    parse_dot_git_pointer(&text)
}

/// Verifies that every repository root in `worktree` exists and retains valid linked `.git` metadata.
pub(super) fn is_worktree_intact(worktree: &StoredWorktree, is_windows: bool) -> bool {
    if !is_existing_dir(&worktree.path) {
        return false;
    }
    if let Some(cwd) = worktree.cwd.as_deref()
        && !is_existing_dir(cwd)
    {
        return false;
    }
    if !worktree.repositories.is_empty() {
        for entry in &worktree.repositories {
            if !is_existing_dir(&entry.path) || verify_dot_git(&entry.path, is_windows).is_err() {
                return false;
            }
        }
        return true;
    }
    verify_dot_git(&worktree.path, is_windows).is_ok()
}

/// Verifies that `worktree_path`, `worktree_path/.git`, `git_dir`, and `git_dir/gitdir`
/// are real non-symlink entries whose pointers reference each other directly.
pub(super) fn verify_mutual_worktree_links(
    worktree_path: &str,
    git_dir: &str,
    common_dir: &str,
    is_windows: bool,
) -> Result<(), &'static str> {
    let wt_path = Path::new(worktree_path);
    let Ok(wt_info) = fs::symlink_metadata(wt_path) else {
        return Err(INVALID_REQUEST);
    };
    if !wt_info.is_dir() || is_symlink_or_junction(wt_path, &wt_info) {
        return Err(INVALID_REQUEST);
    }

    let dot_git = join_path(worktree_path, ".git", is_windows);
    let dot_git_path = Path::new(&dot_git);
    let Ok(dot_git_info) = fs::symlink_metadata(dot_git_path) else {
        return Err(INVALID_REQUEST);
    };
    if !dot_git_info.is_file() || is_symlink_or_junction(dot_git_path, &dot_git_info) {
        return Err(INVALID_REQUEST);
    }
    let forward_raw = read_bounded_utf8(dot_git_path, MAX_DOT_GIT_FILE_BYTES)
        .ok()
        .flatten()
        .ok_or(INVALID_REQUEST)?;
    let forward_pointer = parse_dot_git_pointer(&forward_raw).ok_or(INVALID_REQUEST)?;
    let forward_resolved = resolve_git_path(worktree_path, &forward_pointer, is_windows);
    let forward_path = Path::new(&forward_resolved);
    let Ok(forward_dir_info) = fs::symlink_metadata(forward_path) else {
        return Err(INVALID_REQUEST);
    };
    if !forward_dir_info.is_dir() || is_symlink_or_junction(forward_path, &forward_dir_info) {
        return Err(INVALID_REQUEST);
    }
    let forward_canonical =
        canonicalize_clean(&forward_resolved, is_windows).ok_or(INVALID_REQUEST)?;
    if !same_path(&forward_canonical, git_dir, is_windows) {
        return Err(INVALID_REQUEST);
    }
    let worktrees_dir = join_path(common_dir, "worktrees", is_windows);
    if !same_path(
        &dirname_for_platform(git_dir, is_windows),
        &worktrees_dir,
        is_windows,
    ) {
        return Err(INVALID_REQUEST);
    }

    let back_file = join_path(git_dir, "gitdir", is_windows);
    let back_file_path = Path::new(&back_file);
    let Ok(back_file_info) = fs::symlink_metadata(back_file_path) else {
        return Err(INVALID_REQUEST);
    };
    if !back_file_info.is_file() || is_symlink_or_junction(back_file_path, &back_file_info) {
        return Err(INVALID_REQUEST);
    }
    let back_text = read_bounded_utf8(back_file_path, MAX_DOT_GIT_FILE_BYTES)
        .ok()
        .flatten()
        .ok_or(INVALID_REQUEST)?;
    let back_first_line = back_text
        .trim_start_matches('\u{feff}')
        .split(['\r', '\n'])
        .next()
        .map(str::trim)
        .unwrap_or("");
    if back_first_line.is_empty() {
        return Err(INVALID_REQUEST);
    }
    let back_resolved = resolve_git_path(git_dir, back_first_line, is_windows);
    let back_target_path = Path::new(&back_resolved);
    let Ok(back_target_info) = fs::symlink_metadata(back_target_path) else {
        return Err(INVALID_REQUEST);
    };
    if !back_target_info.is_file() || is_symlink_or_junction(back_target_path, &back_target_info) {
        return Err(INVALID_REQUEST);
    }
    let back_canonical = canonicalize_clean(&back_resolved, is_windows).ok_or(INVALID_REQUEST)?;
    let dot_git_canonical = canonicalize_clean(&dot_git, is_windows).ok_or(INVALID_REQUEST)?;
    if !same_path(&back_canonical, &dot_git_canonical, is_windows) {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

/// True when Git stderr indicates a branch was created concurrently during `worktree add`.
pub(super) fn is_branch_made_meanwhile(stderr: &str) -> bool {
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

/// Extracts `<id>` from Git stderr mentioning unreadable `worktrees/<id>/commondir`.
pub(super) fn extract_unreadable_worktree_id(stderr: &str) -> Option<String> {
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

/// True when `git worktree remove` failed due to a transient lock/handle error (never `is locked`).
pub(super) fn is_retryable_worktree_remove_error(result: &GitOutput) -> bool {
    let combined = format!("{}\n{}", result.stderr, result.stdout).to_ascii_lowercase();
    if combined.contains("is locked") {
        return false;
    }
    [
        "permission denied",
        "resource busy",
        "ebusy",
        "directory not empty",
        "failed to delete",
        "unable to unlink",
        "being used by another process",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
}

fn resolve_repo_dirs(root: &Path) -> Result<Option<RepoDirs>, &'static str> {
    let mut current = Some(root);
    for _ in 0..MAX_ANCESTOR_STEPS {
        let Some(dir) = current else { break };
        let marker = dir.join(".git");
        match fs::symlink_metadata(&marker) {
            Ok(meta) => {
                let (git_dir, common_dir) = resolve_git_marker(dir, &marker, &meta)?;
                return Ok(Some(RepoDirs {
                    work_tree: Some(dir.to_path_buf()),
                    git_dir,
                    common_dir,
                }));
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return Err(REQUEST_FAILED),
        }
        current = dir.parent().filter(|p| *p != dir);
    }

    if let (Ok(head), Ok(cfg)) = (
        fs::symlink_metadata(root.join("HEAD")),
        fs::symlink_metadata(root.join("config")),
    ) && !is_symlink_or_reparse(&head)
        && head.is_file()
        && !is_symlink_or_reparse(&cfg)
        && cfg.is_file()
    {
        return Ok(Some(RepoDirs {
            work_tree: None,
            git_dir: root.to_path_buf(),
            common_dir: resolve_commondir(root)?,
        }));
    }
    Ok(None)
}

fn resolve_git_marker(
    parent_dir: &Path,
    marker: &Path,
    meta: &Metadata,
) -> Result<(PathBuf, PathBuf), &'static str> {
    if is_symlink_or_reparse(meta) {
        return Err(OPERATION_RESTRICTED);
    }
    let git_dir = if meta.is_dir() {
        marker.to_path_buf()
    } else if meta.is_file() {
        let raw = read_bounded_utf8(marker, MAX_GITDIR_FILE_BYTES)?.ok_or(REQUEST_FAILED)?;
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        if trimmed.contains(['\0', '\r', '\n']) {
            return Err(REQUEST_FAILED);
        }
        let target = trimmed
            .strip_prefix("gitdir:")
            .ok_or(REQUEST_FAILED)?
            .trim_start_matches([' ', '\t']);
        if target.is_empty() || target.chars().any(char::is_control) {
            return Err(REQUEST_FAILED);
        }
        resolve_dir_target(parent_dir, target)?
    } else {
        return Err(REQUEST_FAILED);
    };
    let common_dir = resolve_commondir(&git_dir)?;
    Ok((git_dir, common_dir))
}

fn resolve_commondir(git_dir: &Path) -> Result<PathBuf, &'static str> {
    let Some(raw) = read_bounded_utf8(&git_dir.join("commondir"), MAX_GITDIR_FILE_BYTES)? else {
        return Ok(git_dir.to_path_buf());
    };
    let rel = raw.trim();
    if rel.is_empty() || rel.chars().any(char::is_control) {
        return Err(REQUEST_FAILED);
    }
    resolve_dir_target(git_dir, rel)
}

fn is_windows_unc_or_device_path(raw: &str) -> bool {
    raw.starts_with(r"\\") || raw.starts_with("//") || raw.starts_with(r"\??\")
}

fn msys_drive_path(raw: &str) -> Option<PathBuf> {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        let rest = if bytes.len() > 3 { &raw[3..] } else { "" };
        return Some(PathBuf::from(format!(
            "{drive}:\\{}",
            rest.replace('/', "\\")
        )));
    }
    None
}

fn resolve_dir_target(base: &Path, target: &str) -> Result<PathBuf, &'static str> {
    let resolved = if cfg!(windows) {
        if is_windows_unc_or_device_path(target) {
            return Err(OPERATION_RESTRICTED);
        }
        msys_drive_path(target).unwrap_or_else(|| base.join(target))
    } else {
        base.join(target)
    };
    let meta = fs::symlink_metadata(&resolved).map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    if !meta.is_dir() {
        return Err(REQUEST_FAILED);
    }
    fs::canonicalize(&resolved).map_err(|_| REQUEST_FAILED)
}

fn read_bounded_utf8(path: &Path, max_bytes: u64) -> Result<Option<String>, &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    if is_symlink_or_reparse(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    if !meta.is_file() || meta.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let file = File::open(path).map_err(|_| REQUEST_FAILED)?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > max_bytes {
        return Err(REQUEST_FAILED);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| REQUEST_FAILED)
}

fn discover_repo_local_filter_names(dirs: &RepoDirs) -> Result<Vec<String>, &'static str> {
    let mut filter_names: BTreeSet<String> = BTreeSet::new();
    let mut visited_configs: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    let mut files_read = 0usize;

    queue.push_back((dirs.common_dir.join("config"), 0));
    queue.push_back((dirs.git_dir.join("config.worktree"), 0));

    // Also inspect submodule configs under `<common_dir>/modules` so submodule filter drivers
    // are neutralized on read/inspection commands without rejecting repos that use submodules.
    let modules_dir = dirs.common_dir.join("modules");
    match fs::symlink_metadata(&modules_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if meta.is_dir() {
                collect_module_configs(&modules_dir, &mut queue)?;
            }
        }
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
        Err(_) => return Err(REQUEST_FAILED),
    }

    while let Some((file, depth)) = queue.pop_front() {
        if depth > MAX_INCLUDE_DEPTH {
            return Err(OPERATION_RESTRICTED);
        }
        let Some(text) = read_bounded_utf8(&file, MAX_CONFIG_BYTES)? else {
            continue;
        };
        let canonical = fs::canonicalize(&file).map_err(|_| REQUEST_FAILED)?;
        if !visited_configs.insert(canonical) {
            continue;
        }
        if files_read >= MAX_CONFIG_FILES {
            return Err(OPERATION_RESTRICTED);
        }
        files_read += 1;

        let (filters, includes) = parse_git_config_filters_and_includes(&text);
        for name in filters {
            filter_names.insert(name);
        }
        for inc in includes {
            let target = resolve_include_target(&inc, &file).ok_or(OPERATION_RESTRICTED)?;
            queue.push_back((target, depth + 1));
        }
    }

    Ok(filter_names.into_iter().collect())
}

fn collect_module_configs(
    modules_root: &Path,
    queue: &mut VecDeque<(PathBuf, usize)>,
) -> Result<(), &'static str> {
    let mut stack: Vec<(PathBuf, usize)> = vec![(modules_root.to_path_buf(), 0)];
    let mut visited_dirs = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_MODULE_WALK_DEPTH {
            continue;
        }
        let entries = fs::read_dir(&dir).map_err(|_| REQUEST_FAILED)?;
        for entry in entries {
            let entry = entry.map_err(|_| REQUEST_FAILED)?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|_| REQUEST_FAILED)?;
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if !meta.is_dir() {
                continue;
            }
            visited_dirs += 1;
            if visited_dirs > MAX_SUBMODULE_DIRS {
                return Err(OPERATION_RESTRICTED);
            }
            let cfg = path.join("config");
            let mut is_module_git_dir = false;
            match fs::symlink_metadata(&cfg) {
                Ok(cfg_meta) => {
                    if is_symlink_or_reparse(&cfg_meta) {
                        return Err(OPERATION_RESTRICTED);
                    }
                    if cfg_meta.is_file() {
                        queue.push_back((cfg, 0));
                        is_module_git_dir = true;
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(_) => return Err(REQUEST_FAILED),
            }
            if is_module_git_dir {
                let nested = path.join("modules");
                if let Ok(nested_meta) = fs::symlink_metadata(&nested) {
                    if is_symlink_or_reparse(&nested_meta) {
                        return Err(OPERATION_RESTRICTED);
                    }
                    if nested_meta.is_dir() {
                        stack.push((nested, depth + 1));
                    }
                }
            } else {
                stack.push((path, depth + 1));
            }
        }
    }
    Ok(())
}

fn resolve_include_target(raw: &str, config_file: &Path) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    if cfg!(windows) {
        if is_windows_unc_or_device_path(raw) {
            return None;
        }
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix(r"~\")) {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)?;
            return Some(home.join(rest));
        }
        if let Some(mapped) = msys_drive_path(raw) {
            return Some(mapped);
        }
    } else if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)?;
        return Some(home.join(rest));
    }
    let candidate = Path::new(raw);
    if candidate.is_absolute() {
        Some(candidate.to_path_buf())
    } else {
        Some(config_file.parent()?.join(candidate))
    }
}

fn parse_git_config_filters_and_includes(content: &str) -> (Vec<String>, Vec<String>) {
    let mut filters = Vec::new();
    let mut includes = Vec::new();
    let mut seen_filters: HashSet<String> = HashSet::new();
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut section = String::new();

    let skip_hws = |idx: &mut usize| {
        while *idx < len && matches!(bytes[*idx], b' ' | b'\t') {
            *idx += 1;
        }
    };
    let skip_line = |idx: &mut usize| {
        while *idx < len && bytes[*idx] != b'\n' {
            *idx += 1;
        }
    };

    while i < len {
        skip_hws(&mut i);
        if i >= len {
            break;
        }
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            i += 1;
            continue;
        }
        if b == b'#' || b == b';' {
            skip_line(&mut i);
            continue;
        }
        if b == b'[' {
            i += 1;
            skip_hws(&mut i);
            let name_start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            section = content[name_start..i].to_ascii_lowercase();
            let mut subsection: Option<String> = None;

            if i < len && bytes[i] == b'.' {
                i += 1;
                let sub_start = i;
                while i < len && bytes[i] != b']' && bytes[i] != b'\n' {
                    i += 1;
                }
                subsection = Some(content[sub_start..i].trim().to_ascii_lowercase());
            } else {
                skip_hws(&mut i);
                if i < len && bytes[i] == b'"' {
                    i += 1;
                    let mut sub = String::new();
                    while i < len && bytes[i] != b'"' && bytes[i] != b'\n' {
                        if bytes[i] == b'\\' && i + 1 < len && bytes[i + 1] != b'\n' {
                            let rest = &content[i + 1..];
                            if let Some(ch) = rest.chars().next() {
                                sub.push(ch);
                                i += 1 + ch.len_utf8();
                                continue;
                            }
                        }
                        let rest = &content[i..];
                        if let Some(ch) = rest.chars().next() {
                            sub.push(ch);
                            i += ch.len_utf8();
                        } else {
                            break;
                        }
                    }
                    if i < len && bytes[i] == b'"' {
                        i += 1;
                    }
                    subsection = Some(sub);
                }
                while i < len && bytes[i] != b']' && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            if i < len && bytes[i] == b']' {
                i += 1;
            }
            if section == "filter"
                && let Some(sub) = subsection
                && !sub.is_empty()
                && !sub.contains(['\n', '\r', '\0', '='])
                && seen_filters.insert(sub.clone())
            {
                filters.push(sub);
            }
            continue;
        }

        let key_start = i;
        while i < len && !matches!(bytes[i], b'=' | b'\n' | b'\r' | b'#' | b';' | b' ' | b'\t') {
            i += 1;
        }
        let key = content[key_start..i].to_ascii_lowercase();
        skip_hws(&mut i);
        if i < len && bytes[i] == b'=' {
            i += 1;
            let value = read_config_value(content, &mut i);
            if key == "path"
                && !value.is_empty()
                && (section == "include" || section == "includeif")
            {
                includes.push(value);
            }
        } else {
            skip_line(&mut i);
        }
    }

    (filters, includes)
}

fn read_config_value(content: &str, i: &mut usize) -> String {
    let bytes = content.as_bytes();
    let len = bytes.len();
    while *i < len && matches!(bytes[*i], b' ' | b'\t') {
        *i += 1;
    }
    let mut raw = String::new();
    let mut in_quotes = false;
    while *i < len {
        let b = bytes[*i];
        if b == b'\n' {
            break;
        }
        if b == b'\r' {
            *i += 1;
            continue;
        }
        if !in_quotes && (b == b'#' || b == b';') {
            while *i < len && bytes[*i] != b'\n' {
                *i += 1;
            }
            break;
        }
        if b == b'"' {
            in_quotes = !in_quotes;
            *i += 1;
            continue;
        }
        if b == b'\\' {
            if *i + 1 < len && bytes[*i + 1] == b'\n' {
                *i += 2;
                continue;
            }
            if *i + 2 < len && bytes[*i + 1] == b'\r' && bytes[*i + 2] == b'\n' {
                *i += 3;
                continue;
            }
            if *i + 1 < len {
                let next = bytes[*i + 1];
                match next {
                    b'n' => {
                        raw.push('\n');
                        *i += 2;
                    }
                    b't' => {
                        raw.push('\t');
                        *i += 2;
                    }
                    b'b' => {
                        raw.push('\x08');
                        *i += 2;
                    }
                    _ => {
                        let rest = &content[*i + 1..];
                        if let Some(ch) = rest.chars().next() {
                            raw.push(ch);
                            *i += 1 + ch.len_utf8();
                        } else {
                            *i += 1;
                        }
                    }
                }
                continue;
            }
        }
        let rest = &content[*i..];
        if let Some(ch) = rest.chars().next() {
            raw.push(ch);
            *i += ch.len_utf8();
        } else {
            break;
        }
    }
    raw.trim_end_matches([' ', '\t']).to_owned()
}

fn collect_excluded_keys(
    root: &Path,
    repo_dirs: Option<&RepoDirs>,
    is_windows: bool,
) -> HashSet<String> {
    let mut keys = HashSet::new();
    let mut add = |p: &Path| {
        if let Some(s) = path_to_clean_str(p, is_windows) {
            keys.insert(path_key(&s, is_windows));
        }
        if let Ok(canon) = fs::canonicalize(p)
            && let Some(s) = path_to_clean_str(&canon, is_windows)
        {
            keys.insert(path_key(&s, is_windows));
        }
    };
    add(root);
    if let Some(dirs) = repo_dirs {
        if let Some(wt) = dirs.work_tree.as_deref() {
            add(wt);
        }
        add(&dirs.git_dir);
        add(&dirs.common_dir);
    }
    keys
}

fn key_equals_or_inside(child_key: &str, parent_key: &str) -> bool {
    if child_key == parent_key {
        return true;
    }
    if parent_key.ends_with('/') {
        child_key.starts_with(parent_key)
    } else {
        child_key.len() > parent_key.len()
            && child_key.starts_with(parent_key)
            && child_key.as_bytes()[parent_key.len()] == b'/'
    }
}

fn is_excluded_dir(dir: &Path, excluded: &HashSet<String>, is_windows: bool) -> bool {
    let Some(s) = path_to_clean_str(dir, is_windows) else {
        return true;
    };
    let key = path_key(&s, is_windows);
    if excluded.iter().any(|ex| key_equals_or_inside(&key, ex)) {
        return true;
    }
    if let Ok(canon) = fs::canonicalize(dir)
        && let Some(cs) = path_to_clean_str(&canon, is_windows)
    {
        let ckey = path_key(&cs, is_windows);
        if excluded.iter().any(|ex| key_equals_or_inside(&ckey, ex)) {
            return true;
        }
    }
    false
}

fn split_path_entries(path_env: &str, is_windows: bool) -> Vec<PathBuf> {
    let sep = if is_windows { ';' } else { ':' };
    path_env
        .split(sep)
        .filter_map(|raw| {
            let trimmed = raw.trim().trim_matches('"');
            if trimmed.is_empty() {
                return None;
            }
            let p = PathBuf::from(trimmed);
            p.is_absolute().then_some(p)
        })
        .collect()
}

fn resolve_git_executable(
    path_env: &str,
    pathext_env: Option<&str>,
    excluded: &HashSet<String>,
    is_windows: bool,
) -> Option<PathBuf> {
    let exts: Vec<String> = if is_windows {
        let raw = pathext_env.unwrap_or(".EXE;.CMD;.BAT;.COM");
        let parsed: Vec<String> = raw
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.starts_with('.') {
                    s.to_ascii_lowercase()
                } else {
                    format!(".{}", s.to_ascii_lowercase())
                }
            })
            .collect();
        if parsed.is_empty() {
            vec![".exe".to_owned(), ".cmd".to_owned()]
        } else {
            parsed
        }
    } else {
        vec![String::new()]
    };

    for dir in split_path_entries(path_env, is_windows) {
        if is_excluded_dir(&dir, excluded, is_windows) {
            continue;
        }
        for ext in &exts {
            let candidate = dir.join(format!("git{ext}"));
            if let Ok(meta) = fs::metadata(&candidate)
                && meta.is_file()
            {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if meta.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                }
                return Some(candidate);
            }
        }
    }
    None
}

fn sanitize_path_env(path_env: &str, excluded: &HashSet<String>, is_windows: bool) -> String {
    let sep = if is_windows { ";" } else { ":" };
    let kept: Vec<String> = split_path_entries(path_env, is_windows)
        .into_iter()
        .filter(|dir| !is_excluded_dir(dir, excluded, is_windows))
        .filter_map(|dir| dir.into_os_string().into_string().ok())
        .collect();
    kept.join(sep)
}
