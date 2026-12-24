//! Prune missing worktree entries only after protecting any detached checkouts.
//! A missing parent can be a disconnected drive, so leave those entries registered.

use super::git_exec::{GitExecResult, HostBridge, WORKTREE_REMOVE_TIMEOUT_MS, WorktreeOpError};
use super::saved_commits::LeavingCommit;
use crate::host_paths::{dirname_for_platform, is_inside, resolve_path};

impl HostBridge {
    pub(super) async fn prune_repo(
        &self,
        repo: &str,
        gone: Option<&str>,
    ) -> Result<(), WorktreeOpError> {
        let real = match gone {
            Some(path) => Some(self.canonical_or_resolved(path).await),
            None => None,
        };
        let asked = |target: &str| {
            gone.into_iter()
                .chain(real.as_deref())
                .any(|dir| self.same_path(target, dir) || is_inside(target, dir, self.is_windows()))
        };
        let mut going = Vec::new();
        let mut all = true;
        for mut entry in self
            .list_worktrees(repo)
            .await?
            .into_iter()
            .skip(1)
            .filter(|entry| entry.prunable)
        {
            // A missing path has no realpath. Normalize Git's forward slashes for
            // Windows callers and for precise path matching on individual removals.
            entry.path = resolve_path(&entry.path, "", self.is_windows());
            let parent = dirname_for_platform(&entry.path, self.is_windows());
            if asked(&entry.path) || self.is_directory(&parent).await {
                going.push(entry);
            } else {
                all = false;
            }
        }
        let leaving: Vec<_> = going
            .iter()
            .filter_map(|entry| {
                Some(LeavingCommit {
                    oid: entry.head.as_deref()?,
                    branch: entry.branch.as_deref().unwrap_or("detached"),
                    goes: false,
                    tell: false,
                })
            })
            .collect();
        self.keep_commits(repo, &leaving).await?;

        let mut own = None;
        let mut failed = |target: &str, label: &str, result: &GitExecResult| {
            if asked(target) {
                own.get_or_insert_with(|| WorktreeOpError::git_error(label, result.clone()));
            } else {
                self.push_warnings(vec![format!(
                    "Could not drop the worktree entry {target}: {label}: {}",
                    result.stderr.trim()
                )]);
            }
        };
        if all {
            let result = self.git_default(repo, &["worktree", "prune"]).await?;
            // Git sometimes exits successfully despite failing to remove an entry.
            if !result.ok() || !result.stderr.trim().is_empty() {
                let left = self.list_worktrees(repo).await?;
                let mut any_failed = false;
                for entry in &going {
                    if left
                        .iter()
                        .any(|item| self.same_path(&item.path, &entry.path))
                    {
                        failed(&entry.path, "git worktree prune", &result);
                        any_failed = true;
                    }
                }
                if !result.ok() && !any_failed {
                    self.push_warnings(vec![format!(
                        "git worktree prune: {}",
                        result.stderr.trim()
                    )]);
                }
            }
        } else {
            for entry in &going {
                let mut args: Vec<_> = self.long_paths().iter().map(|s| (*s).to_owned()).collect();
                args.extend(
                    ["worktree", "remove", "--force", "--", &entry.path].map(str::to_owned),
                );
                let result = self.git(repo, &args, WORKTREE_REMOVE_TIMEOUT_MS).await?;
                if !result.ok() {
                    failed(&entry.path, "git worktree remove", &result);
                }
            }
        }
        match own {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}
