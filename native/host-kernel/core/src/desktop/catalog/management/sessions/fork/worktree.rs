use super::*;
use crate::desktop::worktrees::{CreateWorktreeRequest, CreatedWorktree, Worktrees};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WorktreeChoice {
    DefaultNew,
    New,
    Same,
}

#[derive(Debug, Clone)]
pub(super) enum WorktreePlan {
    None,
    ShareExisting,
    CreateNew(CreateWorktreeRequest),
}

pub(super) fn parse_worktree_choice(value: Option<&Value>) -> ResultOf<WorktreeChoice> {
    match value {
        None => Ok(WorktreeChoice::DefaultNew),
        Some(v) => match v.as_str() {
            Some("new") => Ok(WorktreeChoice::New),
            Some("same") => Ok(WorktreeChoice::Same),
            _ => Err(INVALID),
        },
    }
}

pub(super) fn has_live_worktree(record: &SessionRecord) -> bool {
    record
        .worktree
        .as_ref()
        .is_some_and(|wt| !wt.path.is_empty() && !wt.branch.is_empty() && wt.removed.is_none())
}

fn is_remote_path(path: &str) -> bool {
    path.starts_with("kettu-host:")
}

// Checkout writes must not depend on config outside the repository. Read-only
// inspection can neutralize filters without granting permission to fork.
fn reject_checkout_includes(project: &Path) -> ResultOf<()> {
    const LIMIT: u64 = 1024 * 1024;
    for root in project.ancestors() {
        let Some((_, git)) = probe_rel_entry(root, &[".git"]).map_err(|_| RESTRICTED)? else {
            continue;
        };
        if !git.is_dir() {
            return Err(RESTRICTED);
        }
        for name in ["config", "config.worktree"] {
            let Some((path, meta)) =
                probe_rel_entry(root, &[".git", name]).map_err(|_| RESTRICTED)?
            else {
                continue;
            };
            let mut text = String::new();
            open_safe_regular_file(&path, &meta)
                .map_err(|_| RESTRICTED)?
                .take(LIMIT + 1)
                .read_to_string(&mut text)
                .map_err(|_| RESTRICTED)?;
            if text.len() as u64 > LIMIT
                || text.trim_start_matches('\u{feff}').lines().any(|line| {
                    line.trim_start().strip_prefix('[').is_some_and(|header| {
                        let section = header
                            .trim_start()
                            .split([' ', '\t', ']', '.'])
                            .next()
                            .unwrap_or("");
                        section.eq_ignore_ascii_case("include")
                            || section.eq_ignore_ascii_case("includeif")
                    })
                })
            {
                return Err(RESTRICTED);
            }
        }
        break;
    }
    Ok(())
}

/// Validates and builds the worktree plan for a fork before any side effects occur,
/// matching `SessionWorktrees.forkWorktree` in `src/agent-host/sessions/session-worktrees.ts`.
pub(super) fn plan_fork_worktree(
    record: &SessionRecord,
    raw: &Value,
    choice: WorktreeChoice,
    source_title: Option<&str>,
) -> ResultOf<WorktreePlan> {
    if choice == WorktreeChoice::Same && !has_live_worktree(record) {
        return Err(RESTRICTED);
    }
    if is_remote_path(&record.project_path)
        || record.project_owner.as_deref().is_some_and(is_remote_path)
    {
        return Err(RESTRICTED);
    }

    let Some(wt) = record.worktree.as_ref() else {
        return Ok(WorktreePlan::None);
    };
    if wt.pending {
        return Err("session_busy");
    }
    if wt.path.is_empty() || wt.branch.is_empty() {
        return Err(FAILED);
    }
    if is_remote_path(&wt.path) || wt.cwd.as_deref().is_some_and(is_remote_path) {
        return Err(RESTRICTED);
    }
    let raw_wt = raw
        .get("worktree")
        .and_then(Value::as_object)
        .ok_or(FAILED)?;

    if choice == WorktreeChoice::Same {
        return Ok(WorktreePlan::ShareExisting);
    }

    if wt.removed.as_deref() == Some("branch") {
        return Err(RESTRICTED);
    }
    // External worktrees linked to a nested sub-repository rather than `projectPath`
    // are restricted from local worktree cutting.
    if raw_wt.get("repo").is_some_and(|v| !v.is_null()) {
        return Err(RESTRICTED);
    }

    let base = Some(format!("refs/heads/{}", wt.branch));
    let text = source_title.unwrap_or_default().to_owned();

    if let Some(repos_val) = raw_wt.get("repositories") {
        let repos_arr = repos_val.as_array().ok_or(FAILED)?;
        if repos_arr.is_empty() {
            return Err(FAILED);
        }
        let mut repos = Vec::with_capacity(repos_arr.len());
        for entry in repos_arr {
            let repo = entry
                .get("repo")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && !is_remote_path(s))
                .ok_or(FAILED)?;
            repos.push(repo.to_owned());
        }
        return Ok(WorktreePlan::CreateNew(CreateWorktreeRequest {
            project_path: record.project_path.clone(),
            project_root: record.project_owner.clone(),
            base,
            branch: None,
            repositories: Some(repos),
            single_repository: false,
            text,
            branch_type: None,
            issue: None,
        }));
    }

    Ok(WorktreePlan::CreateNew(CreateWorktreeRequest {
        project_path: record.project_path.clone(),
        project_root: None,
        base,
        branch: None,
        repositories: None,
        single_repository: true,
        text,
        branch_type: None,
        issue: None,
    }))
}

/// Applies the newly created worktree record onto the forked `sessions.json` row, flagging
/// `pending: true` so the broker starts trusted copy/setup initialization post-commit.
pub(super) fn apply_fork_worktree_row(fork_row: &mut Value, created: Option<&CreatedWorktree>) {
    if let Some(wt) = created {
        fork_row["worktree"] = wt.to_session_value(true);
        forget(fork_row, "folders");
        forget(fork_row, "externalWorktree");
    }
}

/// Normalizes post-side-effect errors into terminal domain failures.
pub(super) fn post_side_effect_err(err: &'static str) -> &'static str {
    err
}

/// Owns a freshly created linked worktree checkout until session persistence commits.
/// Drops automatically roll back untouched checkouts and branches on any failure path.
pub(super) struct CheckoutRollbackGuard<'a> {
    worktrees: &'a Worktrees,
    project_path: &'a str,
    created: Option<CreatedWorktree>,
}

impl<'a> CheckoutRollbackGuard<'a> {
    pub(super) fn create(
        worktrees: &'a Worktrees,
        profile: &Path,
        project_path: &'a str,
        request: &CreateWorktreeRequest,
    ) -> ResultOf<Self> {
        if let Some(repos) = &request.repositories {
            for repo in repos {
                reject_checkout_includes(Path::new(repo))?;
            }
        } else {
            reject_checkout_includes(Path::new(project_path))?;
        }
        let created = worktrees.create_worktree(profile, request, None)?;
        Ok(Self {
            worktrees,
            project_path,
            created: Some(created),
        })
    }

    pub(super) fn created(&self) -> &CreatedWorktree {
        self.created
            .as_ref()
            .expect("guard holds checkout until committed or rolled back")
    }

    pub(super) fn commit(mut self) -> CreatedWorktree {
        self.created
            .take()
            .expect("guard holds checkout until committed or rolled back")
    }

    #[cfg(test)]
    pub(super) fn rollback_now(&mut self) -> ResultOf<()> {
        if let Some(created) = self.created.take() {
            self.worktrees
                .rollback_creation(self.project_path, &created)?;
        }
        Ok(())
    }
}

impl Drop for CheckoutRollbackGuard<'_> {
    fn drop(&mut self) {
        if let Some(created) = self.created.take() {
            let _ = self
                .worktrees
                .rollback_creation(self.project_path, &created);
        }
    }
}
