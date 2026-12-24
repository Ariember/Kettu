//! Atomic worktree rollback, EBUSY-retried container cleanup, and registered worktree removal.
//!
//! Ensures failed `create` / `addRepository` attempts never delete pre-existing or concurrently
//! created branches or unrelated worktrees, and retries transient Windows handle locks cleanly.

use crate::worktrees::git_exec::{
    GitExecResult, HostBridge, WORKTREE_REMOVE_TIMEOUT_MS, WorktreeOpError,
};
use crate::worktrees::layout::{fold_ref, sort_deepest_first};
use crate::worktrees::task_folder::{self, RemoveContainerSafelyInput};
use std::time::Duration;

const RETRYABLE_RM_CODES: &[&str] = &["EBUSY", "EPERM", "ENOTEMPTY", "EACCES"];

#[derive(Debug, Clone)]
pub(crate) struct WorktreePreAddState {
    pub(crate) branch_existed_before: bool,
    pub(crate) worktree_registered_before: bool,
    pub(crate) dir_existed_before: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct RollbackWorktreeTarget {
    pub(crate) repo: String,
    pub(crate) path: String,
    pub(crate) base_oid: String,
    pub(crate) branch_existed_before: bool,
    pub(crate) worktree_registered_before: bool,
    pub(crate) dir_existed_before: bool,
    pub(crate) worktree_add_succeeded: bool,
    pub(crate) restore_empty_dir: bool,
}

impl RollbackWorktreeTarget {
    pub(crate) fn from_pre_add(
        repo: String,
        path: String,
        base_oid: String,
        pre_add: WorktreePreAddState,
        restore_empty_dir: bool,
    ) -> Self {
        Self {
            repo,
            path,
            base_oid,
            branch_existed_before: pre_add.branch_existed_before,
            worktree_registered_before: pre_add.worktree_registered_before,
            dir_existed_before: pre_add.dir_existed_before,
            worktree_add_succeeded: false,
            restore_empty_dir,
        }
    }
}

pub(crate) fn is_retryable_worktree_remove_error(result: &GitExecResult) -> bool {
    let combined = format!("{}\n{}", result.stderr, result.stdout).to_ascii_lowercase();
    // Never retry or bypass a worktree explicitly locked with `git worktree lock`.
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

async fn sleep_ms(ms: u64) {
    if ms > 0 {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

/// Removes a worktree container safely without traversing symlinks or junctions, retrying
/// transient Windows handle locks (`EBUSY`/`EPERM`/`ENOTEMPTY`/`EACCES`) on the Tokio timer.
pub(crate) async fn remove_container_safely_with_retry(
    bridge: &HostBridge,
    container_root: &str,
) -> Result<(), WorktreeOpError> {
    let delays = &bridge.remove_retry_delays_ms;
    let platform = bridge.platform.as_str().to_owned();

    for attempt in 0usize.. {
        let req = RemoveContainerSafelyInput {
            container_root: container_root.to_owned(),
            platform: platform.clone(),
        };
        let out = tokio::task::spawn_blocking(move || task_folder::remove_container_safely(&req))
            .await
            .map_err(|_| WorktreeOpError::RawGitError {
                message: "Container removal worker failed".to_owned(),
            })?;
        if out.ok {
            return Ok(());
        }
        let code = out.error_code.unwrap_or_else(|| "EIO".to_owned());
        let retryable = RETRYABLE_RM_CODES.contains(&code.as_str());
        if !retryable || attempt >= delays.len() {
            return Err(WorktreeOpError::Errno {
                code,
                message: out
                    .error_message
                    .unwrap_or_else(|| "Could not remove worktree container".to_owned()),
            });
        }
        sleep_ms(delays[attempt]).await;
    }
    unreachable!()
}

/// Captures pre-add branch, registration, and directory state fail-closed before `git worktree add`.
pub(crate) async fn capture_worktree_pre_add_state(
    bridge: &HostBridge,
    repo_path: &str,
    branch: &str,
    target_path: &str,
) -> WorktreePreAddState {
    let canonical_target = bridge.canonical_or_resolved(target_path).await;
    let (branch_existed_before, listed_before, dir_existed_before) = tokio::join!(
        bridge.has_local_branch(repo_path, branch),
        bridge.list_worktrees(repo_path),
        bridge.path_exists(target_path),
    );
    let dir_existed_before = dir_existed_before.unwrap_or(true);
    let worktree_registered_before = match listed_before {
        Err(_) => true,
        Ok(entries) => entries.get(1..).unwrap_or(&[]).iter().any(|entry| {
            bridge.same_path(&entry.path, &canonical_target)
                || bridge.same_path(&entry.path, target_path)
        }),
    };
    WorktreePreAddState {
        branch_existed_before,
        worktree_registered_before,
        dir_existed_before,
    }
}

/// Remove only a registration and branch proven to belong to this attempt.
/// The caller must keep ancestor worktrees if any descendant cannot be removed.
pub(crate) async fn rollback_attempted_worktree(
    bridge: &HostBridge,
    target: &RollbackWorktreeTarget,
    branch: &str,
    owned_root: Option<&str>,
) -> bool {
    let (cleanup, _guard) = bridge.for_rollback();
    if let Err(reason) = rollback_one(&cleanup, target, branch, owned_root).await {
        bridge.push_warnings(vec![format!(
            "Worktree rollback incomplete for {}: {reason}",
            target.path
        )]);
        return false;
    }
    true
}

async fn rollback_one(
    bridge: &HostBridge,
    target: &RollbackWorktreeTarget,
    branch: &str,
    owned_root: Option<&str>,
) -> Result<(), &'static str> {
    let canonical_target = bridge.canonical_or_resolved(&target.path).await;
    let listed = bridge
        .list_worktrees(&target.repo)
        .await
        .map_err(|_| "could not verify registrations")?;
    if target.worktree_registered_before
        || listed.is_empty()
        || bridge.same_path(&listed[0].path, &canonical_target)
    {
        return Err("could not prove worktree ownership");
    }
    let own = listed[1..].iter().find(|entry| {
        bridge.same_path(&entry.path, &canonical_target)
            || bridge.same_path(&entry.path, &target.path)
    });
    if let Some(wt) = own {
        if wt.branch.as_deref().is_some_and(|b| b != branch)
            || wt
                .head
                .as_deref()
                .is_some_and(|head| head != target.base_oid)
            || (wt.branch.is_none() && wt.head.is_none())
        {
            return Err("worktree changed after checkout");
        }
        // Honor Git locks even if the worktree is inside our container.
        remove_registered_worktree_with_retry(bridge, &target.repo, &wt.path, true, owned_root)
            .await
            .map_err(|_| "Git refused to remove the registered worktree")?;
    } else if (!target.dir_existed_before || target.restore_empty_dir)
        && bridge
            .path_exists(&target.path)
            .await
            .map_err(|_| "could not inspect checkout")?
    {
        if !bridge
            .is_safe_leftover_dir(&target.repo, &target.path, owned_root)
            .await
        {
            return Err("leftover directory is outside the owned root");
        }
        // Without a Git registration we cannot prove who populated the directory.
        tokio::fs::remove_dir(&target.path)
            .await
            .map_err(|_| "kept an unverified checkout directory")?;
    }

    if target.restore_empty_dir {
        bridge
            .mkdir_all(&target.path)
            .await
            .map_err(|_| "could not restore the empty mount point")?;
    }
    let created_branch = !target.branch_existed_before
        && (target.worktree_add_succeeded
            || own.is_some_and(|wt| wt.branch.as_deref() == Some(branch)));
    if created_branch {
        // A hook or concurrent process may have moved the branch or checked it out.
        let key = fold_ref(branch, bridge.platform);
        let live = bridge
            .list_worktrees(&target.repo)
            .await
            .map_err(|_| "could not recheck branch ownership")?;
        if live.is_empty()
            || live.iter().any(|entry| {
                entry
                    .branch
                    .as_deref()
                    .is_some_and(|name| fold_ref(name, bridge.platform) == key)
            })
        {
            return Err("branch is still in use");
        }
        let name = format!("refs/heads/{branch}");
        let result = bridge
            .git_default(&target.repo, &["update-ref", "-d", &name, &target.base_oid])
            .await;
        if !result.is_ok_and(|res| res.ok()) {
            return Err("branch changed or could not be removed");
        }
    }
    Ok(())
}

/// Roll back all attempts deepest first. Never recursively delete a parent
/// after a child registration was retained. Unrelated siblings can proceed.
pub(crate) async fn rollback_task_folder(
    bridge: &HostBridge,
    container: &str,
    branch: &str,
    attempted: &[RollbackWorktreeTarget],
    remove_container: bool,
) {
    let ordered = sort_deepest_first(attempted, |entry| entry.path.as_str(), bridge.is_windows());
    let mut kept: Vec<&str> = Vec::new();
    for entry in &ordered {
        if kept
            .iter()
            .any(|path| crate::host_paths::is_inside(path, &entry.path, bridge.is_windows()))
        {
            continue;
        }
        if !rollback_attempted_worktree(bridge, entry, branch, Some(container)).await {
            kept.push(&entry.path);
        }
    }
    if remove_container
        && kept.is_empty()
        && remove_container_safely_with_retry(bridge, container)
            .await
            .is_err()
    {
        bridge.push_warnings(vec![format!(
            "Could not remove worktree container during rollback: {container}"
        )]);
    }
}

// Git for Windows can unregister a moved checkout without deleting either the
// junction or its target. Point Git at the verified checkout before removing it.
async fn repair_moved_checkout(
    bridge: &HostBridge,
    repo: &str,
    path: &str,
    real: &str,
) -> Result<Option<std::path::PathBuf>, WorktreeOpError> {
    use super::verify::VerifyDotGitOutput;
    use crate::host_paths::{dirname_for_platform, join_path};

    if bridge.same_path(path, real) {
        return Ok(None);
    }
    let Ok(link) = tokio::fs::read_link(path).await else {
        // Only a parent directory was linked.
        return Ok(None);
    };
    let VerifyDotGitOutput::Ok { git_dir, .. } = bridge.verify_dot_git(real).await else {
        return Err(WorktreeOpError::NotOfProject);
    };
    let Some(common) = bridge.common_git_dir(repo).await? else {
        return Err(WorktreeOpError::NotOfProject);
    };
    let windows = bridge.is_windows();
    let registry = join_path(&common, "worktrees", windows);
    let git_dir = bridge.canonical(&git_dir).await?;
    if !bridge.same_path(&dirname_for_platform(&git_dir, windows), &registry)
        || bridge.same_path(real, &bridge.canonical_or_resolved(repo).await)
    {
        return Err(WorktreeOpError::NotOfProject);
    }
    bridge
        .checked_git(
            repo,
            "git worktree repair",
            &["worktree", "repair", "--", real],
        )
        .await?;
    if bridge.entry_of(repo, real).await?.is_none() {
        return Err(WorktreeOpError::NotOfProject);
    }
    Ok(Some(link))
}

async fn drop_checkout_link(path: &str, original: &std::path::Path) -> Result<(), WorktreeOpError> {
    match tokio::fs::read_link(path).await {
        Ok(target) if target == original => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        _ => return Err(WorktreeOpError::ChangedSinceInspected),
    }
    #[cfg(windows)]
    let result = tokio::fs::remove_dir(path).await;
    #[cfg(not(windows))]
    let result = tokio::fs::remove_file(path).await;
    result.map_err(|err| WorktreeOpError::errno_from_io(&err, "Could not remove worktree link"))
}

/// Removes a registered worktree with EBUSY backoff retries and partial-unregistration recovery.
pub(crate) async fn remove_registered_worktree_with_retry(
    bridge: &HostBridge,
    repo_path: &str,
    worktree_path: &str,
    force: bool,
    container_root: Option<&str>,
) -> Result<(), WorktreeOpError> {
    let delays = &bridge.remove_retry_delays_ms;
    let mut args: Vec<String> = bridge
        .long_paths()
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    args.push("worktree".to_owned());
    args.push("remove".to_owned());
    if force {
        args.push("--force".to_owned());
    }
    args.push("--".to_owned());
    let real = bridge.canonical_or_resolved(worktree_path).await;
    let link = repair_moved_checkout(bridge, repo_path, worktree_path, &real).await?;
    let original = worktree_path;
    let worktree_path = if link.is_some() {
        real.as_str()
    } else {
        worktree_path
    };
    args.push(worktree_path.to_owned());

    for attempt in 0usize.. {
        let result = bridge
            .git(repo_path, &args, WORKTREE_REMOVE_TIMEOUT_MS)
            .await?;
        if result.ok() {
            if let Some(ref link) = link {
                drop_checkout_link(original, link).await?;
            }
            return Ok(());
        }
        if !is_retryable_worktree_remove_error(&result) {
            return Err(WorktreeOpError::git_error("git worktree remove", result));
        }
        // On Windows, `git worktree remove` can unregister metadata before failing `rmdir` due to
        // a busy handle; if unregistered and still on disk, finish safely via leftover cleanup.
        if bridge.entry_of(repo_path, worktree_path).await?.is_none() {
            if bridge
                .is_safe_leftover_dir(repo_path, worktree_path, container_root)
                .await
            {
                remove_container_safely_with_retry(bridge, worktree_path).await?;
            } else if bridge.is_directory(worktree_path).await {
                return Err(WorktreeOpError::git_error("git worktree remove", result));
            }
            if let Some(ref link) = link {
                drop_checkout_link(original, link).await?;
            }
            return Ok(());
        }
        if attempt >= delays.len() {
            return Err(WorktreeOpError::git_error("git worktree remove", result));
        }
        sleep_ms(delays[attempt]).await;
    }
    unreachable!()
}
