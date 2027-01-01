//! Native desktop `worktrees` service mirroring `native/desktop/preview/live-worktrees.ts`.
//!
//! Executes session worktree inspection (`inspect`), live redacted setup log streaming
//! (`setupLog`), local setup supervision (`retrySetup`, `skipSetup`), safe worktree removal
//! (`remove`), multi-repo checkout (`addRepository`), creation (`create_worktree`),
//! existing and external linked worktree selection (`select_existing_worktree`), rollback
//! (`rollback_creation`), and recovery (`recreate_worktree`, `prune_missing_worktree`)
//! directly against persisted profile state and hardened local Git commands.
//! Validates envelopes, session bindings, snapshot versions, target drift, path boundaries,
//! caller scope and permissions, repository safety, and log redaction before every operation.

mod copy;
mod git_inspect;
mod layout;
mod ops;
mod paths;
mod resume;
mod sanitize;
mod setup;
mod state;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::{Map, Value, json};

use git_inspect::WorktreeInspection;
use ops::{CreateLocalParams, KeptRepo, LinkedWorktreeResolution, WorktreeOpError};
use paths::{
    HOST_IS_WINDOWS, base_ref_problem, branch_problem, canonicalize_clean, display_repo_name,
    fill_branch_template, has_control_char, has_parent_dir_segment, is_absolute_for_platform,
    is_clean_local_absolute_path, is_existing_dir, is_inside, is_symlink_or_junction, path_key,
    relative_repo_location, resolve_path, same_path, slug_of, utf16_len,
};
use sanitize::{safe_oid, sanitize_label, sanitize_worktree_text};
use setup::{SetupManager, SetupStatus};
use state::{BotWorkVisibility, ProfileState, SessionOrigin, SessionRecord, StoredWorktree};

const MAX_BRANCH_CHARS: usize = 240;
const MAX_PATH_DISPLAY_CHARS: usize = 320;
const MAX_FAILURE_MESSAGE_CHARS: usize = 2_000;
const MAX_FAILURE_MESSAGE_LINES: usize = 24;
const MAX_SETUP_LOG_CHARS: usize = 16_000;
const MAX_SETUP_LOG_LINES: usize = 300;
const MAX_SETUP_LOG_OFFSET: u32 = 100_000_000;
const MAX_REPOSITORY_PATH_U16: usize = 4_096;
const MAX_REPOSITORIES: usize = 24;
const MAX_OTHER_TITLES: usize = 20;
const MAX_KEPT_REASONS: usize = 12;

const INSPECT_KEYS: &[&str] = &["action"];
const SETUP_LOG_KEYS: &[&str] = &["action", "version", "from"];
const SETUP_ACTION_KEYS: &[&str] = &["action", "version", "confirmed"];
const REMOVE_KEYS: &[&str] = &["action", "version", "branch", "stopOthers"];
const ADD_REPO_KEYS: &[&str] = &["action", "version", "repoHandle", "repositoryPath", "base"];

const INTERRUPTED_EN: &str =
    "The worktree's preparation was interrupted. Run it again or go on without it.";
const INTERRUPTED_ZH: &str = "工作树的准备被中断了。可以重新运行，或者跳过直接继续。";

#[derive(Debug, Clone)]
struct AddableRepoTarget {
    handle: String,
    name: String,
    location: Option<String>,
}

#[derive(Debug, Clone)]
struct BoundView {
    session_id: String,
    project_path: String,
    version: u32,
    branch: String,
    path: String,
    base: String,
    base_oid: Option<String>,
    state: &'static str,
    others: Vec<String>,
    inspection: WorktreeInspection,
    addable_repos: HashMap<String, String>,
    #[allow(dead_code)]
    restored: bool,
}

#[derive(Debug)]
enum RepoTargetInput {
    Handle(String),
    Path(String),
}

#[derive(Debug)]
enum ParsedRequest {
    Inspect,
    SetupLog {
        version: u32,
        from: Option<u32>,
    },
    RetrySetup {
        version: u32,
    },
    SkipSetup {
        version: u32,
    },
    Remove {
        version: u32,
        delete_branch: bool,
        stop_others: bool,
    },
    AddRepository {
        version: u32,
        target: RepoTargetInput,
        base: Option<String>,
    },
}

/// Input parameters for creating a new local Git worktree (single-repo or multi-repo task folder).
#[derive(Debug, Clone)]
pub struct CreateWorktreeRequest {
    pub project_path: String,
    pub project_root: Option<String>,
    pub base: Option<String>,
    pub branch: Option<String>,
    pub repositories: Option<Vec<String>>,
    pub single_repository: bool,
    pub text: String,
    pub branch_type: Option<String>,
    pub issue: Option<String>,
}

/// Created repository entry inside a multi-repo task-folder worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktreeRepo {
    pub repo: String,
    pub path: String,
    pub base: String,
    pub base_oid: String,
}

/// Copied lightweight agent config directory digest inside a task-folder worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedAgentCopy {
    pub path: String,
    pub source: String,
    pub digest: String,
}

/// Result of creating a local Git worktree, ready to persist in `state/sessions.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedWorktree {
    pub path: String,
    pub cwd: Option<String>,
    pub branch: String,
    pub base: String,
    pub base_oid: String,
    pub repositories: Vec<CreatedWorktreeRepo>,
    pub agent_copies: Vec<CreatedAgentCopy>,
}

impl CreatedWorktree {
    /// Serializes this worktree in the exact persisted `state/sessions.json` `worktree` schema.
    pub fn to_session_value(&self, pending: bool) -> Value {
        let mut obj = Map::new();
        obj.insert("path".to_owned(), json!(self.path));
        if let Some(ref cwd) = self.cwd {
            obj.insert("cwd".to_owned(), json!(cwd));
        }
        obj.insert("branch".to_owned(), json!(self.branch));
        obj.insert("base".to_owned(), json!(self.base));
        obj.insert("baseOid".to_owned(), json!(self.base_oid));
        if !self.repositories.is_empty() {
            let repos: Vec<Value> = self
                .repositories
                .iter()
                .map(|r| {
                    json!({
                        "repo": r.repo,
                        "path": r.path,
                        "base": r.base,
                        "baseOid": r.base_oid,
                    })
                })
                .collect();
            obj.insert("repositories".to_owned(), Value::Array(repos));
        }
        if !self.agent_copies.is_empty() {
            let copies: Vec<Value> = self
                .agent_copies
                .iter()
                .map(|c| {
                    json!({
                        "path": c.path,
                        "source": c.source,
                        "digest": c.digest,
                    })
                })
                .collect();
            obj.insert("agentCopies".to_owned(), Value::Array(copies));
        }
        if pending {
            obj.insert("pending".to_owned(), Value::Bool(true));
        }
        Value::Object(obj)
    }
}

/// Caller scope and permission context for attaching a new session to an existing
/// Kettu-managed or external linked Git worktree (`sessions.create({ worktree: { path } })`).
#[derive(Debug, Clone, Default)]
pub struct ExistingWorktreeRequest {
    pub project_path: String,
    pub worktree_path: String,
    pub is_scratch: bool,
    pub is_bot: bool,
    pub has_parent: bool,
    pub mode: Option<String>,
    pub collaboration_mode: Option<String>,
    pub has_scope: bool,
    pub has_authorized_roots: bool,
    pub has_step_allowed_paths: bool,
    pub is_delegated_or_remote: bool,
    pub register_project: Option<bool>,
    pub is_paired_device: bool,
    pub project_registered: Option<bool>,
}

/// Validated existing worktree (Kettu-managed or external linked Git worktree) ready to
/// attach to a new session record without running `prepare_worktree` or `rollback_creation`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedWorktree {
    pub path: String,
    pub cwd: Option<String>,
    pub repo: Option<String>,
    pub branch: String,
    pub base: String,
    pub base_oid: String,
    pub repositories: Vec<CreatedWorktreeRepo>,
    pub agent_copies: Vec<CreatedAgentCopy>,
    pub pending: bool,
    pub external_worktree: bool,
}

impl SelectedWorktree {
    /// Serializes this selection in the persisted `state/sessions.json` `worktree` schema.
    pub fn to_session_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("path".to_owned(), json!(self.path));
        if let Some(ref cwd) = self.cwd {
            obj.insert("cwd".to_owned(), json!(cwd));
        }
        if let Some(ref repo) = self.repo {
            obj.insert("repo".to_owned(), json!(repo));
        }
        obj.insert("branch".to_owned(), json!(self.branch));
        obj.insert("base".to_owned(), json!(self.base));
        obj.insert("baseOid".to_owned(), json!(self.base_oid));
        if !self.repositories.is_empty() {
            let repos: Vec<Value> = self
                .repositories
                .iter()
                .map(|r| {
                    json!({
                        "repo": r.repo,
                        "path": r.path,
                        "base": r.base,
                        "baseOid": r.base_oid,
                    })
                })
                .collect();
            obj.insert("repositories".to_owned(), Value::Array(repos));
        }
        if !self.agent_copies.is_empty() {
            let copies: Vec<Value> = self
                .agent_copies
                .iter()
                .map(|c| {
                    json!({
                        "path": c.path,
                        "source": c.source,
                        "digest": c.digest,
                    })
                })
                .collect();
            obj.insert("agentCopies".to_owned(), Value::Array(copies));
        }
        if self.external_worktree {
            obj.insert("externalWorktree".to_owned(), Value::Bool(true));
        }
        if self.pending {
            obj.insert("pending".to_owned(), Value::Bool(true));
        }
        Value::Object(obj)
    }

    pub fn state(&self) -> &'static str {
        if self.pending { "setup" } else { "ready" }
    }

    pub fn effective_cwd(&self) -> &str {
        self.cwd.as_deref().unwrap_or(&self.path)
    }
}

/// Stateful per-row desktop `worktrees` service handler.
#[derive(Default)]
pub struct Worktrees {
    views: HashMap<usize, BoundView>,
    next_version: u32,
    setup: SetupManager,
    kept: HashMap<String, Vec<KeptRepo>>,
    #[cfg(test)]
    test_logs: HashMap<String, (String, u32)>,
}

impl Drop for Worktrees {
    fn drop(&mut self) {
        self.setup.stop_all();
    }
}

impl Worktrees {
    /// Drops any inspected view bound to GPUI row `id`.
    pub fn detach(&mut self, id: usize) {
        self.views.remove(&id);
    }

    /// Clears all cached row views while preserving the monotonic version counter.
    pub fn clear_views(&mut self) {
        self.views.clear();
    }

    /// Returns the authoritative local worktree path currently bound to GPUI row `id`, if any.
    pub fn bound_path(&self, id: usize) -> Option<&str> {
        self.views.get(&id).map(|view| view.path.as_str())
    }

    /// Registers a callback invoked with the worktree path once a local setup run reaches
    /// a final status (`ready` or `setup-failed`) after `state/sessions.json` persistence.
    pub fn on_setup_changed(&mut self, callback: impl Fn(String) + Send + Sync + 'static) {
        self.setup.set_on_changed(callback);
    }

    /// Returns true while any local worktree setup command is actively running.
    pub fn has_active_setup(&self) -> bool {
        self.setup.has_active()
    }

    pub fn setup_running(&self, path: &str) -> bool {
        self.setup.is_running(path)
    }

    /// Joins all currently running local setup supervisor threads without cancelling them,
    /// ensuring persistence and completion callbacks settle cleanly on normal handoff.
    pub fn wait_for_setup_idle(&self) -> Result<(), &'static str> {
        self.setup.wait_for_idle()
    }

    /// Cancels any running local setup command for `worktree_path` and waits for its
    /// process tree to exit cleanly.
    pub fn stop_setup(&self, worktree_path: &str) {
        self.setup.stop_and_wait(worktree_path);
    }

    /// Exports bounded confirmation metadata and opaque addable-repository handles for
    /// cold->hot handoff to Node.js `WorktreesService`. Preserves `nextVersion` even when
    /// no row currently holds a bound view so versions are never reused.
    pub fn resume(&self) -> Option<Value> {
        resume::export_resume(&self.views, self.next_version)
    }

    /// Restores bounded state exported by Node.js `WorktreesService::sleepWorktrees` (or an
    /// earlier Rust `Worktrees::resume`). Atomic on error: invalid payloads leave `self`
    /// untouched. Restored views are lazily verified on next use.
    pub fn restore(&mut self, value: Value) -> Result<(), &'static str> {
        let parsed = resume::parse_resume(&value)?;
        self.next_version = self.next_version.max(parsed.next_version.saturating_sub(1));
        self.views = parsed.views;
        Ok(())
    }

    /// Creates a new local Git worktree (single-repo or multi-repo task folder) using the
    /// project's persisted worktree settings and `settings.json` `git.worktreeRoot`.
    /// Rejects remote `kettu-host:` paths before any side effect and rolls back atomically on
    /// failure or cancellation.
    pub fn create_worktree(
        &self,
        profile: &Path,
        request: &CreateWorktreeRequest,
        cancel: Option<&AtomicBool>,
    ) -> Result<CreatedWorktree, &'static str> {
        if request.project_path.starts_with("kettu-host:") {
            return Err("operation_restricted");
        }
        if !is_clean_local_absolute_path(&request.project_path, HOST_IS_WINDOWS)
            || has_parent_dir_segment(&request.project_path)
        {
            return Err("invalid_request");
        }
        if let Some(ref root) = request.project_root {
            if root.starts_with("kettu-host:") {
                return Err("operation_restricted");
            }
            if !is_clean_local_absolute_path(root, HOST_IS_WINDOWS) || has_parent_dir_segment(root)
            {
                return Err("invalid_request");
            }
        }
        if let Some(ref base) = request.base
            && base_ref_problem(base).is_some()
        {
            return Err("invalid_request");
        }

        let profile_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let owner_project = request
            .project_root
            .as_deref()
            .and_then(|root| profile_state.find_project(root, HOST_IS_WINDOWS))
            .or_else(|| profile_state.find_project(&request.project_path, HOST_IS_WINDOWS));
        let settings = owner_project
            .map(|p| p.worktree.clone())
            .unwrap_or_default();

        let wanted_branch = if let Some(explicit) = request.branch.as_deref() {
            let trimmed = explicit.trim();
            if trimmed.is_empty() || branch_problem(trimmed).is_some() {
                return Err("invalid_request");
            }
            trimmed.to_owned()
        } else {
            let raw_slug = slug_of(&request.text);
            let slug = if raw_slug.is_empty() {
                "work"
            } else {
                raw_slug.as_str()
            };
            let filled = fill_branch_template(
                &settings.branch_template,
                slug,
                request.branch_type.as_deref(),
                request.issue.as_deref(),
            )
            .ok_or("invalid_request")?;
            if branch_problem(&filled).is_some() {
                return Err("invalid_request");
            }
            filled
        };

        let (project_root, project_repos) = if request.single_repository {
            (request.project_root.clone(), None)
        } else if let Some(proj) = owner_project {
            let discovered: Vec<String> =
                state::discover_project_repositories(proj, HOST_IS_WINDOWS)
                    .into_iter()
                    .map(|r| r.path)
                    .collect();
            if discovered.is_empty() {
                (request.project_root.clone(), None)
            } else {
                (
                    Some(
                        request
                            .project_root
                            .clone()
                            .unwrap_or_else(|| proj.path.clone()),
                    ),
                    Some(discovered),
                )
            }
        } else {
            (request.project_root.clone(), None)
        };

        let params = CreateLocalParams {
            project_path: request.project_path.clone(),
            project_root,
            configured_root: profile_state.worktree_root.clone(),
            base: request.base.clone(),
            wanted_branch,
            requested_repos: if request.single_repository {
                None
            } else {
                request.repositories.clone()
            },
            project_repos,
            default_repos: settings.repositories.clone(),
        };

        let created = ops::create_worktree_local(&params, cancel, HOST_IS_WINDOWS)
            .map_err(WorktreeOpError::into_code)?;

        Ok(CreatedWorktree {
            path: created.path,
            cwd: created.cwd,
            branch: created.branch,
            base: created.base,
            base_oid: created.base_oid,
            repositories: created
                .repositories
                .into_iter()
                .map(|r| CreatedWorktreeRepo {
                    repo: r.repo,
                    path: r.path,
                    base: r.base,
                    base_oid: r.base_oid,
                })
                .collect(),
            agent_copies: created
                .agent_copies
                .into_iter()
                .map(|c| CreatedAgentCopy {
                    path: c.path,
                    source: c.source,
                    digest: c.digest,
                })
                .collect(),
        })
    }

    /// Validates and selects an existing Kettu-managed worktree or (when caller scope and
    /// permissions allow) an external mutually-linked Git worktree of `request.project_path`.
    ///
    /// Never creates or modifies files on disk; callers attaching the returned
    /// `SelectedWorktree` must NOT invoke `prepare_worktree` or `rollback_creation` on it.
    pub fn select_existing_worktree(
        &self,
        profile: &Path,
        request: &ExistingWorktreeRequest,
    ) -> Result<SelectedWorktree, &'static str> {
        if request.project_path.starts_with("kettu-host:")
            || request.worktree_path.starts_with("kettu-host:")
        {
            return Err("operation_restricted");
        }
        if request.worktree_path.trim().is_empty()
            || has_parent_dir_segment(&request.worktree_path)
            || !is_clean_local_absolute_path(&request.worktree_path, HOST_IS_WINDOWS)
        {
            return Err("invalid_request");
        }
        if !request.is_scratch
            && (!is_clean_local_absolute_path(&request.project_path, HOST_IS_WINDOWS)
                || has_parent_dir_segment(&request.project_path))
        {
            return Err("invalid_request");
        }

        let profile_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let project_registered = request.project_registered.unwrap_or_else(|| {
            !request.is_scratch
                && profile_state
                    .find_project(&request.project_path, HOST_IS_WINDOWS)
                    .is_some_and(|p| !p.archived)
        });
        let allow_external = evaluate_existing_worktree_access(request, project_registered)?;

        let mut users = profile_state.worktree_users(&request.worktree_path, HOST_IS_WINDOWS);
        if users.is_empty()
            && let Some(canonical) = canonicalize_clean(&request.worktree_path, HOST_IS_WINDOWS)
            && !same_path(&canonical, &request.worktree_path, HOST_IS_WINDOWS)
        {
            users = profile_state.worktree_users(&canonical, HOST_IS_WINDOWS);
        }

        if users.is_empty() {
            if !allow_external {
                return Err("operation_restricted");
            }
            return resolve_external_linked_worktree(&request.project_path, &request.worktree_path);
        }

        let target_owner = profile_state
            .find_project(&request.project_path, HOST_IS_WINDOWS)
            .map(|p| p.path.as_str())
            .unwrap_or(request.project_path.as_str());
        let matching_project: Vec<&SessionRecord> = users
            .into_iter()
            .filter(|user| {
                if same_path(&user.project_path, &request.project_path, HOST_IS_WINDOWS) {
                    return true;
                }
                let user_owner = user
                    .project_owner
                    .as_deref()
                    .or_else(|| {
                        profile_state
                            .find_project(&user.project_path, HOST_IS_WINDOWS)
                            .map(|p| p.path.as_str())
                    })
                    .unwrap_or(user.project_path.as_str());
                same_path(user_owner, target_owner, HOST_IS_WINDOWS)
            })
            .collect();
        if matching_project.is_empty() {
            return Err("invalid_request");
        }

        let chosen = matching_project
            .iter()
            .copied()
            .find(|u| {
                !profile_state.is_archived(u)
                    && same_path(&u.project_path, &request.project_path, HOST_IS_WINDOWS)
            })
            .or_else(|| {
                matching_project
                    .iter()
                    .copied()
                    .find(|u| !profile_state.is_archived(u))
            })
            .or_else(|| {
                matching_project
                    .iter()
                    .copied()
                    .find(|u| same_path(&u.project_path, &request.project_path, HOST_IS_WINDOWS))
            })
            .unwrap_or(matching_project[0]);

        let source = chosen.worktree.as_ref().ok_or("not_found")?;
        let wt_state = self.effective_worktree_state(source);
        if wt_state == "removed" || wt_state == "gone" {
            return Err("operation_restricted");
        }
        if wt_state == "setup-failed" {
            return Err("conflict");
        }
        if wt_state == "missing" || !git_inspect::is_worktree_intact(source, HOST_IS_WINDOWS) {
            return Err("not_found");
        }

        Ok(SelectedWorktree {
            path: source.path.clone(),
            cwd: source.cwd.clone(),
            repo: source.repo.clone(),
            branch: source.branch.clone(),
            base: source.base.clone(),
            base_oid: source.base_oid.clone(),
            repositories: source
                .repositories
                .iter()
                .map(|r| CreatedWorktreeRepo {
                    repo: r.repo.clone(),
                    path: r.path.clone(),
                    base: r.base.clone(),
                    base_oid: r.base_oid.clone(),
                })
                .collect(),
            agent_copies: source
                .agent_copies
                .iter()
                .map(|c| CreatedAgentCopy {
                    path: c.path.clone(),
                    source: c.source.clone(),
                    digest: c.digest.clone(),
                })
                .collect(),
            pending: wt_state == "setup",
            external_worktree: chosen.is_external_worktree(),
        })
    }

    /// Safely rolls back a newly-created, untouched local worktree and its branch when
    /// subsequent session creation fails. Refuses with `Err("conflict")` without modifying
    /// disk if any files, commits, detached HEAD, branch switches, symlinks, or unregistered
    /// paths are detected.
    pub fn rollback_creation(
        &self,
        project: &str,
        created: &CreatedWorktree,
    ) -> Result<(), &'static str> {
        if project.starts_with("kettu-host:")
            || created.path.starts_with("kettu-host:")
            || !is_clean_local_absolute_path(project, HOST_IS_WINDOWS)
            || has_parent_dir_segment(project)
            || !is_clean_local_absolute_path(&created.path, HOST_IS_WINDOWS)
            || has_parent_dir_segment(&created.path)
            || created.branch.is_empty()
            || branch_problem(&created.branch).is_some()
            || !git_inspect::is_commit_oid(&created.base_oid)
        {
            return Err("invalid_request");
        }
        if let Ok(meta) = std::fs::symlink_metadata(&created.path)
            && is_symlink_or_junction(Path::new(&created.path), &meta)
        {
            return Err("conflict");
        }
        if let Some(ref cwd) = created.cwd
            && (cwd.starts_with("kettu-host:")
                || !is_clean_local_absolute_path(cwd, HOST_IS_WINDOWS)
                || has_parent_dir_segment(cwd)
                || (!same_path(cwd, &created.path, HOST_IS_WINDOWS)
                    && !is_inside(cwd, &created.path, HOST_IS_WINDOWS)))
        {
            return Err("invalid_request");
        }
        if same_path(&created.path, project, HOST_IS_WINDOWS)
            || is_inside(project, &created.path, HOST_IS_WINDOWS)
        {
            return Err("operation_restricted");
        }
        for entry in &created.repositories {
            if entry.repo.starts_with("kettu-host:")
                || entry.path.starts_with("kettu-host:")
                || !is_clean_local_absolute_path(&entry.repo, HOST_IS_WINDOWS)
                || has_parent_dir_segment(&entry.repo)
                || !is_clean_local_absolute_path(&entry.path, HOST_IS_WINDOWS)
                || has_parent_dir_segment(&entry.path)
                || !git_inspect::is_commit_oid(&entry.base_oid)
                || (!same_path(&entry.path, &created.path, HOST_IS_WINDOWS)
                    && !is_inside(&entry.path, &created.path, HOST_IS_WINDOWS))
            {
                return Err("invalid_request");
            }
            if let Ok(meta) = std::fs::symlink_metadata(&entry.path)
                && is_symlink_or_junction(Path::new(&entry.path), &meta)
            {
                return Err("conflict");
            }
            if same_path(&entry.path, &entry.repo, HOST_IS_WINDOWS)
                || is_inside(&entry.repo, &entry.path, HOST_IS_WINDOWS)
            {
                return Err("operation_restricted");
            }
        }
        for copy in &created.agent_copies {
            if !is_clean_local_absolute_path(&copy.path, HOST_IS_WINDOWS)
                || has_parent_dir_segment(&copy.path)
                || !is_clean_local_absolute_path(&copy.source, HOST_IS_WINDOWS)
                || has_parent_dir_segment(&copy.source)
                || copy.digest.is_empty()
            {
                return Err("invalid_request");
            }
        }

        let wt = StoredWorktree {
            path: created.path.clone(),
            cwd: created.cwd.clone(),
            repo: None,
            branch: created.branch.clone(),
            base: created.base.clone(),
            base_oid: created.base_oid.clone(),
            repositories: created
                .repositories
                .iter()
                .map(|r| state::StoredWorktreeRepo {
                    repo: r.repo.clone(),
                    path: r.path.clone(),
                    base: r.base.clone(),
                    base_oid: r.base_oid.clone(),
                })
                .collect(),
            agent_copies: created
                .agent_copies
                .iter()
                .map(|c| state::AgentDirCopy {
                    path: c.path.clone(),
                    source: c.source.clone(),
                    digest: c.digest.clone(),
                })
                .collect(),
            removed: None,
            pending: false,
            external_worktree: false,
            unreadable: false,
        };

        self.setup.stop_and_wait(&wt.path);
        ensure_worktree_repos_safe(project, &wt)?;
        let live = git_inspect::inspect_worktree(project, &wt, HOST_IS_WINDOWS)?;

        if !live.exists && !live.branch_exists {
            // Git cannot distinguish a removed checkout from an unrelated
            // directory now occupying its path. Only absence is idempotent.
            match std::fs::symlink_metadata(&created.path) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => return Err("conflict"),
                Err(_) => return Err("request_failed"),
            }
            self.setup.clear_status(&wt.path);
            self.setup.clear_log(&wt.path);
            return Ok(());
        }

        if is_worktree_held(&live) {
            return Err("conflict");
        }

        if created.repositories.is_empty() {
            if live.head.as_deref() != Some(created.base_oid.as_str()) {
                return Err("conflict");
            }
            if live.exists {
                if live.checkout.as_deref() != Some(created.base_oid.as_str()) {
                    return Err("conflict");
                }
                verify_untouched_linked_checkout(
                    project,
                    &created.path,
                    &created.branch,
                    &created.base_oid,
                )?;
            }
        } else {
            if live.repositories.len() != created.repositories.len() {
                return Err("conflict");
            }
            let by_key: HashMap<String, &git_inspect::WorktreeRepoInspection> = live
                .repositories
                .iter()
                .map(|entry| (path_key(&entry.path, HOST_IS_WINDOWS), entry))
                .collect();
            if by_key.len() != created.repositories.len() {
                return Err("conflict");
            }
            let mut any_registered = false;
            for entry in &created.repositories {
                let Some(rs) = by_key.get(&path_key(&entry.path, HOST_IS_WINDOWS)).copied() else {
                    return Err("conflict");
                };
                if rs.uncommitted > 0
                    || rs.unlisted
                    || rs.unsaved_head
                    || (rs.unpushed > 0 && !rs.merged)
                    || rs.head.as_deref() != Some(entry.base_oid.as_str())
                {
                    return Err("conflict");
                }
                if rs.exists {
                    if rs.checkout.as_deref() != Some(entry.base_oid.as_str()) {
                        return Err("conflict");
                    }
                    verify_untouched_linked_checkout(
                        &entry.repo,
                        &entry.path,
                        &created.branch,
                        &entry.base_oid,
                    )?;
                    any_registered = true;
                }
            }
            if is_existing_dir(&created.path) && !any_registered {
                return Err("conflict");
            }
        }

        let outcome =
            ops::remove_worktree_local(project, &wt, &live, true, false, HOST_IS_WINDOWS, || {})
                .map_err(WorktreeOpError::into_code)?;

        if !outcome.kept.is_empty() || !outcome.branch_deleted {
            return Err("conflict");
        }

        self.setup.clear_status(&wt.path);
        self.setup.clear_log(&wt.path);
        Ok(())
    }

    /// Starts local file copy and configured setup command supervision for `session_id`'s
    /// worktree. Returns `Ok(true)` if preparation completed immediately to `"ready"`, or
    /// `Ok(false)` if setup is now running asynchronously or failed during copy.
    pub fn prepare_worktree(&self, profile: &Path, session_id: &str) -> Result<bool, &'static str> {
        if session_id.is_empty() {
            return Err("session_not_started");
        }
        let profile_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let record = profile_state
            .find_session(session_id)
            .filter(|r| !profile_state.is_archived(r))
            .ok_or("session_closed")?;
        let wt = record
            .worktree
            .as_ref()
            .filter(|w| !w.is_unreadable() && w.removed.is_none())
            .ok_or("not_found")?;
        check_user_writable_and_managed(profile, record)?;
        ensure_worktree_repos_safe(&record.project_path, wt)?;
        if !git_inspect::worktree_exists_on_disk(&record.project_path, wt, HOST_IS_WINDOWS)? {
            return Err("not_found");
        }
        let settings = trusted_worktree_settings(&profile_state, record);
        if settings.setup.is_some() {
            update_sessions_with_retry(profile, &wt.path, |wt_obj| {
                wt_obj.insert("pending".to_owned(), Value::Bool(true));
                Ok(())
            })?;
        }
        self.setup
            .start_prepare(profile, &record.project_path, wt, &settings)
    }

    /// Recreates a missing or removed (`removed == "worktree"`) local worktree checkout from
    /// its existing Git branch, re-shares plain entries and copies local files, updates all
    /// sessions sharing the worktree in `state/sessions.json`, and invalidates stale views.
    pub fn recreate_worktree(
        &mut self,
        profile: &Path,
        session_id: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        if session_id.is_empty() {
            return Err("session_not_started");
        }
        let profile_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let record = profile_state
            .find_session(session_id)
            .filter(|r| !profile_state.is_archived(r))
            .ok_or("session_closed")?;
        let wt = record
            .worktree
            .as_ref()
            .filter(|w| !w.is_unreadable())
            .ok_or("not_found")?;
        if wt.removed.as_deref() == Some("branch") {
            return Err("operation_restricted");
        }
        check_user_writable_and_managed(profile, record)?;
        if profile_state.has_running_worktree_session(record, &wt.path, HOST_IS_WINDOWS) {
            return Err("session_busy");
        }

        let owner_project = find_owner_project(&profile_state, record);
        let owner_root = owner_project.map(|p| p.path.as_str());
        let project_repos: Vec<String> = owner_project
            .map(|p| {
                state::discover_project_repositories(p, HOST_IS_WINDOWS)
                    .into_iter()
                    .map(|r| r.path)
                    .collect()
            })
            .unwrap_or_default();
        let copy_entries = owner_project
            .map(|p| p.worktree.copy.clone())
            .unwrap_or_default();

        let copies = ops::recreate_worktree_local(
            &record.project_path,
            wt,
            owner_root,
            &project_repos,
            &copy_entries,
            cancel,
            HOST_IS_WINDOWS,
        )
        .map_err(WorktreeOpError::into_code)?;

        update_sessions_with_retry(profile, &wt.path, |wt_obj| {
            wt_obj.remove("removed");
            if !copies.is_empty() {
                let new_keys: HashSet<String> = copies
                    .iter()
                    .map(|c| path_key(&c.path, HOST_IS_WINDOWS))
                    .collect();
                let mut merged: Vec<Value> = wt_obj
                    .get("agentCopies")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|item| {
                        item.get("path")
                            .and_then(Value::as_str)
                            .is_none_or(|p| !new_keys.contains(&path_key(p, HOST_IS_WINDOWS)))
                    })
                    .collect();
                for copy in &copies {
                    merged.push(json!({
                        "path": copy.path,
                        "source": copy.source,
                        "digest": copy.digest,
                    }));
                }
                wt_obj.insert("agentCopies".to_owned(), Value::Array(merged));
            }
            Ok(())
        })?;

        let wt_key = path_key(&wt.path, HOST_IS_WINDOWS);
        self.kept.remove(&wt_key);
        self.invalidate_path_views(&wt.path);

        Ok(json!({
            "recovered": true,
            "path": wt.path,
            "branch": wt.branch,
        }))
    }

    /// Non-destructively prunes stale Git worktree metadata and expired `refs/kettu/removed/*`
    /// refs for a missing local worktree whose repository still exists on disk.
    pub fn prune_missing_worktree(
        &self,
        profile: &Path,
        session_id: &str,
    ) -> Result<bool, &'static str> {
        if session_id.is_empty() {
            return Err("session_not_started");
        }
        let profile_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let record = profile_state
            .find_session(session_id)
            .filter(|r| !profile_state.is_archived(r))
            .ok_or("session_closed")?;
        let wt = record
            .worktree
            .as_ref()
            .filter(|w| !w.is_unreadable())
            .ok_or("not_found")?;
        if record.is_external_worktree() {
            return Ok(false);
        }
        ops::prune_missing_worktree_local(&record.project_path, wt)
            .map_err(WorktreeOpError::into_code)
    }

    /// Handles a `"worktrees"` desktop service request for GPUI row `id` and its
    /// authoritative bound `session` id.
    pub fn service(
        &mut self,
        profile: &Path,
        id: usize,
        session: Option<&str>,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let req = parse_request(data)?;
        let session_id = session
            .filter(|s| !s.is_empty())
            .ok_or("session_not_started")?;

        let profile_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let record = profile_state
            .find_session(session_id)
            .filter(|r| !profile_state.is_archived(r))
            .ok_or("session_closed")?;

        match req {
            ParsedRequest::Inspect => {
                self.inspect_loaded(profile, id, session_id, &profile_state, record)
            }
            ParsedRequest::SetupLog { version, from } => {
                self.setup_log(id, session_id, version, from, record)
            }
            ParsedRequest::RetrySetup { version } => {
                self.retry_setup(profile, id, session_id, version, &profile_state, record)
            }
            ParsedRequest::SkipSetup { version } => {
                self.skip_setup(profile, id, session_id, version, &profile_state, record)
            }
            ParsedRequest::Remove {
                version,
                delete_branch,
                stop_others,
            } => self.remove_worktree(
                profile,
                id,
                session_id,
                version,
                delete_branch,
                stop_others,
                &profile_state,
                record,
            ),
            ParsedRequest::AddRepository {
                version,
                target,
                base,
            } => self.add_repository(
                profile,
                id,
                session_id,
                version,
                target,
                base.as_deref(),
                &profile_state,
                record,
            ),
        }
    }

    #[cfg(test)]
    fn set_test_setup_log(&mut self, worktree_path: &str, log: String, written: u32) {
        self.test_logs.insert(
            paths::path_key(worktree_path, HOST_IS_WINDOWS),
            (log, written),
        );
    }

    #[cfg(test)]
    fn set_test_setup_timeout(&mut self, timeout: std::time::Duration) {
        self.setup.set_test_timeout(timeout);
    }

    #[cfg(test)]
    fn wait_for_setup(&self, worktree_path: &str, max_wait: std::time::Duration) -> bool {
        self.setup.wait_for_completion(worktree_path, max_wait);
        !self.setup.is_running(worktree_path)
    }

    fn effective_worktree_state(&self, wt: &StoredWorktree) -> &'static str {
        if wt.removed.is_none() && wt.pending && self.setup.is_running(&wt.path) {
            "setup"
        } else {
            wt.effective_state()
        }
    }

    fn effective_worktree_state_for_inspect(
        &self,
        profile: &Path,
        session_id: &str,
        wt: &StoredWorktree,
    ) -> Result<&'static str, &'static str> {
        if wt.removed.is_none()
            && wt.pending
            && matches!(self.setup.status(&wt.path), Some(SetupStatus::Ready))
        {
            // Re-check persisted state if setup completed and cleared `pending` during git inspect.
            let fresh = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
            if let Some(fresh_wt) = fresh
                .find_session(session_id)
                .and_then(|r| r.worktree.as_ref())
                .filter(|w| !w.is_unreadable())
            {
                return Ok(self.effective_worktree_state(fresh_wt));
            }
        }
        Ok(self.effective_worktree_state(wt))
    }

    fn invalidate_path_views(&mut self, wt_path: &str) {
        self.views
            .retain(|_, view| !same_path(&view.path, wt_path, HOST_IS_WINDOWS));
    }

    fn reload_and_inspect_after_mutation(
        &mut self,
        profile: &Path,
        id: usize,
        session_id: &str,
    ) -> Result<Value, &'static str> {
        let next_state = state::load_profile_state(profile, HOST_IS_WINDOWS)?;
        let next_record = next_state
            .find_session(session_id)
            .filter(|r| !next_state.is_archived(r))
            .ok_or("session_closed")?;
        self.inspect_loaded(profile, id, session_id, &next_state, next_record)
    }

    fn allocate_version(&mut self) -> u32 {
        self.next_version = if self.next_version < u32::MAX - 1 {
            self.next_version + 1
        } else {
            u32::MAX - 1
        };
        self.next_version
    }

    fn require_view<'a>(
        &mut self,
        id: usize,
        session_id: &str,
        version: u32,
        record: &'a SessionRecord,
    ) -> Result<(BoundView, &'a StoredWorktree), &'static str> {
        let Some(view) = self.views.get(&id).cloned() else {
            return Err("conflict");
        };
        if view.session_id != session_id || view.version != version {
            if view.session_id != session_id {
                self.views.remove(&id);
            }
            return Err("conflict");
        }
        let Some(wt) = record.worktree.as_ref().filter(|w| !w.is_unreadable()) else {
            self.views.remove(&id);
            return Err("conflict");
        };
        let same_project = record.project_path == view.project_path
            || (is_absolute_for_platform(&record.project_path, HOST_IS_WINDOWS)
                && is_absolute_for_platform(&view.project_path, HOST_IS_WINDOWS)
                && same_path(&record.project_path, &view.project_path, HOST_IS_WINDOWS));
        if !same_project
            || wt.path != view.path
            || wt.branch != view.branch
            || wt.base != view.base
            || safe_oid(Some(&wt.base_oid)) != view.base_oid
            || !worktree_repos_match(wt, &view.inspection)
        {
            self.views.remove(&id);
            return Err("conflict");
        }
        Ok((view, wt))
    }

    fn inspect_loaded(
        &mut self,
        profile: &Path,
        id: usize,
        session_id: &str,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let Some(wt) = record.worktree.as_ref().filter(|w| !w.is_unreadable()) else {
            self.views.remove(&id);
            return Ok(json!({ "kind": "none" }));
        };

        let inspection = git_inspect::inspect_worktree(&record.project_path, wt, HOST_IS_WINDOWS)?;
        let other_records =
            profile_state.other_worktree_sessions(record, &wt.path, HOST_IS_WINDOWS);
        let mut others: Vec<String> = other_records.iter().map(|r| r.id.clone()).collect();
        others.sort();
        others.dedup();
        let other_titles: Vec<String> = other_records
            .iter()
            .take(MAX_OTHER_TITLES)
            .map(|other| {
                let label = sanitize_label(other.effective_title(), 120);
                if !label.is_empty() && label != other.id {
                    label
                } else {
                    "Session".to_owned()
                }
            })
            .collect();

        let (addable_list, addable_map) = resolve_addable_repositories(profile_state, record, wt)?;
        let wt_state = self.effective_worktree_state_for_inspect(profile, session_id, wt)?;

        let failure = if wt_state == "setup-failed" {
            match self.setup.status(&wt.path) {
                Some(SetupStatus::Failed(fail)) => {
                    let (text, truncated) = sanitize_worktree_text(
                        &fail.message,
                        MAX_FAILURE_MESSAGE_CHARS,
                        MAX_FAILURE_MESSAGE_LINES,
                        true,
                    );
                    Some(json!({
                        "stage": fail.stage,
                        "exitCode": fail.exit_code,
                        "message": text.trim_end(),
                        "truncated": truncated,
                    }))
                }
                _ => {
                    let msg = if profile_state.zh_locale {
                        INTERRUPTED_ZH
                    } else {
                        INTERRUPTED_EN
                    };
                    let (text, truncated) = sanitize_worktree_text(
                        msg,
                        MAX_FAILURE_MESSAGE_CHARS,
                        MAX_FAILURE_MESSAGE_LINES,
                        true,
                    );
                    Some(json!({
                        "stage": "setup",
                        "exitCode": Value::Null,
                        "message": text.trim_end(),
                        "truncated": truncated,
                    }))
                }
            }
        } else {
            None
        };

        let wt_key = path_key(&wt.path, HOST_IS_WINDOWS);
        let kept_count = if wt.removed.is_some() || !inspection.exists {
            self.kept.remove(&wt_key);
            0
        } else {
            self.kept.get(&wt_key).map_or(0, Vec::len)
        };

        let total_repos = inspection.repositories.len();
        let repositories: Vec<Value> = inspection
            .repositories
            .iter()
            .take(MAX_REPOSITORIES)
            .map(|entry| {
                json!({
                    "name": display_repo_name(&entry.repo),
                    "exists": entry.exists,
                    "branchExists": entry.branch_exists,
                    "head": safe_oid(entry.head.as_deref()),
                    "uncommitted": entry.uncommitted,
                    "unpushed": entry.unpushed,
                    "merged": entry.merged,
                })
            })
            .collect();
        let repositories_omitted = total_repos.saturating_sub(repositories.len());

        let addable_wire: Vec<Value> = addable_list
            .iter()
            .map(|entry| {
                json!({
                    "handle": entry.handle,
                    "name": entry.name,
                    "location": entry.location,
                })
            })
            .collect();

        let removal_choice = compute_removal_choice(
            inspection.branch_exists,
            inspection.uncommitted,
            inspection.unpushed,
            inspection.merged,
            inspection.unsaved_head,
            inspection.unlisted,
        );

        let snapshot = json!({
            "branch": sanitize_label(&wt.branch, MAX_BRANCH_CHARS),
            "base": sanitize_label(&wt.base, MAX_BRANCH_CHARS),
            "baseOid": safe_oid(Some(&wt.base_oid)),
            "pathDisplay": sanitize_label(&wt.path, MAX_PATH_DISPLAY_CHARS),
            "state": wt_state,
            "exists": inspection.exists,
            "branchExists": inspection.branch_exists,
            "head": safe_oid(inspection.head.as_deref()),
            "uncommitted": inspection.uncommitted,
            "unpushed": inspection.unpushed,
            "merged": inspection.merged,
            "unsavedHead": inspection.unsaved_head,
            "unlisted": inspection.unlisted,
            "otherSessions": others.len(),
            "otherSessionTitles": other_titles,
            "canRetrySetup": wt_state == "setup-failed" && inspection.exists,
            "canSkipSetup": matches!(wt_state, "setup" | "setup-failed") && inspection.exists,
            "canViewSetupLog": matches!(wt_state, "setup" | "setup-failed" | "ready"),
            "canRemove": can_remove_state(wt_state),
            "removalChoice": removal_choice,
            "failure": failure,
            "repositories": repositories,
            "repositoriesOmitted": repositories_omitted,
            "addableRepositories": addable_wire,
            "keptCount": kept_count,
        });

        let version = self.allocate_version();
        self.views.insert(
            id,
            BoundView {
                session_id: session_id.to_owned(),
                project_path: record.project_path.clone(),
                version,
                branch: wt.branch.clone(),
                path: wt.path.clone(),
                base: wt.base.clone(),
                base_oid: safe_oid(Some(&wt.base_oid)),
                state: wt_state,
                others,
                inspection,
                addable_repos: addable_map,
                restored: false,
            },
        );

        Ok(json!({
            "kind": "worktree",
            "version": version,
            "worktree": snapshot,
        }))
    }

    fn setup_log(
        &mut self,
        id: usize,
        session_id: &str,
        version: u32,
        from: Option<u32>,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        if !matches!(view.state, "setup" | "setup-failed" | "ready") {
            return Err("conflict");
        }
        let current_state = self.effective_worktree_state(wt);
        let allowed_transition = view.state == "setup"
            && matches!(current_state, "setup" | "ready" | "setup-failed")
            && self.setup.read_log(&wt.path).is_some();
        if current_state != view.state && !allowed_transition {
            self.views.remove(&id);
            return Err("conflict");
        }

        let (raw_log, total_written) = self.stored_setup_log(&wt.path);
        let log_u16_len = utf16_len(&raw_log) as u32;
        let end = total_written.max(log_u16_len);
        let buf_start = end.saturating_sub(log_u16_len);

        let (slice_text, start) = match from {
            Some(offset) if offset >= buf_start && offset <= end => {
                let skip_u16 = (offset - buf_start) as usize;
                (slice_from_u16(&raw_log, skip_u16), offset)
            }
            _ => (raw_log.as_str(), buf_start),
        };
        let reset = from.is_none() || from != Some(start);
        let (clean, truncated) =
            sanitize_worktree_text(slice_text, MAX_SETUP_LOG_CHARS, MAX_SETUP_LOG_LINES, true);

        Ok(json!({
            "version": view.version,
            "log": clean,
            "start": start,
            "end": end,
            "reset": reset,
            "truncated": truncated,
        }))
    }

    fn stored_setup_log(&self, worktree_path: &str) -> (String, u32) {
        #[cfg(test)]
        {
            if let Some((text, written)) = self
                .test_logs
                .get(&paths::path_key(worktree_path, HOST_IS_WINDOWS))
            {
                return (text.clone(), *written);
            }
        }
        self.setup
            .read_log(worktree_path)
            .unwrap_or_else(|| (String::new(), 0))
    }

    fn retry_setup(
        &mut self,
        profile: &Path,
        id: usize,
        session_id: &str,
        version: u32,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        let current_state = self.effective_worktree_state(wt);
        if current_state != view.state || current_state != "setup-failed" {
            self.views.remove(&id);
            return Err("conflict");
        }
        let exists =
            git_inspect::worktree_exists_on_disk(&record.project_path, wt, HOST_IS_WINDOWS)?;
        if !exists {
            self.views.remove(&id);
            return Err("conflict");
        }
        check_user_writable_and_managed(profile, record)?;
        if profile_state.has_running_worktree_session(record, &wt.path, HOST_IS_WINDOWS) {
            return Err("session_busy");
        }
        ensure_worktree_repos_safe(&record.project_path, wt)?;

        let settings = trusted_worktree_settings(profile_state, record);

        let wt_path = wt.path.clone();
        self.setup
            .start_prepare(profile, &record.project_path, wt, &settings)?;
        self.invalidate_path_views(&wt_path);
        self.reload_and_inspect_after_mutation(profile, id, session_id)
    }

    fn skip_setup(
        &mut self,
        profile: &Path,
        id: usize,
        session_id: &str,
        version: u32,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        let current_state = self.effective_worktree_state(wt);
        if current_state != view.state || !matches!(current_state, "setup" | "setup-failed") {
            self.views.remove(&id);
            return Err("conflict");
        }
        let exists =
            git_inspect::worktree_exists_on_disk(&record.project_path, wt, HOST_IS_WINDOWS)?;
        if !exists {
            self.views.remove(&id);
            return Err("conflict");
        }
        check_user_writable_and_managed(profile, record)?;
        if profile_state.has_running_worktree_session(record, &wt.path, HOST_IS_WINDOWS) {
            return Err("session_busy");
        }

        let wt_path = wt.path.clone();
        self.setup.stop_and_wait(&wt_path);
        self.setup.clear_status(&wt_path);
        update_sessions_with_retry(profile, &wt_path, |wt_obj| {
            wt_obj.remove("pending");
            Ok(())
        })?;
        self.invalidate_path_views(&wt_path);
        self.reload_and_inspect_after_mutation(profile, id, session_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn remove_worktree(
        &mut self,
        profile: &Path,
        id: usize,
        session_id: &str,
        version: u32,
        delete_branch: bool,
        stop_others: bool,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        if !can_remove_state(view.state) {
            self.views.remove(&id);
            return Err("conflict");
        }
        if !view.others.is_empty() && !stop_others {
            return Err("invalid_request");
        }
        let current_state = self.effective_worktree_state(wt);
        if wt.removed.is_some() || !can_remove_state(current_state) || current_state != view.state {
            self.views.remove(&id);
            return Err("conflict");
        }
        check_user_writable_and_managed(profile, record)?;
        if profile_state.has_running_worktree_session(record, &wt.path, HOST_IS_WINDOWS) {
            return Err("session_busy");
        }
        let mut current_others: Vec<String> = profile_state
            .other_worktree_sessions(record, &wt.path, HOST_IS_WINDOWS)
            .into_iter()
            .map(|r| r.id.clone())
            .collect();
        current_others.sort();
        current_others.dedup();
        if current_others != view.others {
            self.views.remove(&id);
            return Err("conflict");
        }

        // Pre-mutation safety check before stopping setup or running Git mutations.
        ensure_worktree_repos_safe(&record.project_path, wt)?;

        let outcome = match ops::remove_worktree_local(
            &record.project_path,
            wt,
            &view.inspection,
            delete_branch,
            profile_state.zh_locale,
            HOST_IS_WINDOWS,
            || self.setup.stop_and_wait(&wt.path),
        ) {
            Ok(out) => out,
            Err(WorktreeOpError::Conflict) => {
                self.views.remove(&id);
                return Err("conflict");
            }
            Err(WorktreeOpError::GitRefused(msg)) => {
                let (text, truncated) = sanitize_worktree_text(
                    &msg,
                    MAX_FAILURE_MESSAGE_CHARS,
                    MAX_FAILURE_MESSAGE_LINES,
                    true,
                );
                return Ok(json!({
                    "kind": "gitRefused",
                    "message": text,
                    "truncated": truncated,
                }));
            }
            Err(other) => return Err(other.into_code()),
        };

        // Side effects have occurred: settle sessions.json atomically.
        let wt_path = wt.path.clone();
        let wt_branch = wt.branch.clone();
        let wt_key = path_key(&wt_path, HOST_IS_WINDOWS);
        self.setup.clear_status(&wt_path);

        let next_state = if !outcome.kept.is_empty() {
            let kept_keys: HashSet<String> = outcome
                .kept
                .iter()
                .map(|item| path_key(&item.path, HOST_IS_WINDOWS))
                .collect();
            update_sessions_with_retry(profile, &wt_path, |wt_obj| {
                if let Some(arr) = wt_obj.get_mut("repositories").and_then(Value::as_array_mut) {
                    arr.retain(|item| {
                        item.get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|p| kept_keys.contains(&path_key(p, HOST_IS_WINDOWS)))
                    });
                }
                wt_obj.remove("pending");
                Ok(())
            })?;
            self.kept.insert(wt_key, outcome.kept.clone());
            if is_existing_dir(&wt_path) {
                "ready"
            } else {
                "missing"
            }
        } else {
            let removed_marker = if outcome.branch_deleted {
                "branch"
            } else {
                "worktree"
            };
            update_sessions_with_retry(profile, &wt_path, |wt_obj| {
                wt_obj.insert(
                    "removed".to_owned(),
                    Value::String(removed_marker.to_owned()),
                );
                wt_obj.remove("pending");
                Ok(())
            })?;
            self.setup.clear_log(&wt_path);
            self.kept.remove(&wt_key);
            if outcome.branch_deleted {
                "gone"
            } else {
                "removed"
            }
        };

        self.invalidate_path_views(&wt_path);

        let kept_reasons: Vec<String> = outcome
            .kept
            .iter()
            .take(MAX_KEPT_REASONS)
            .map(|item| sanitize_label(&item.reason, 240))
            .filter(|text| !text.is_empty())
            .collect();

        Ok(json!({
            "kind": "removed",
            "branch": sanitize_label(&wt_branch, MAX_BRANCH_CHARS),
            "state": next_state,
            "deletedBranch": next_state == "gone",
            "keptReasons": kept_reasons,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn add_repository(
        &mut self,
        profile: &Path,
        id: usize,
        session_id: &str,
        version: u32,
        target: RepoTargetInput,
        base: Option<&str>,
        profile_state: &ProfileState,
        record: &SessionRecord,
    ) -> Result<Value, &'static str> {
        let (view, wt) = self.require_view(id, session_id, version, record)?;
        if wt.removed.is_some() || self.effective_worktree_state(wt) != view.state {
            self.views.remove(&id);
            return Err("conflict");
        }
        if let Some(b) = base
            && base_ref_problem(b).is_some()
        {
            return Err("invalid_request");
        }

        let target_repo_path = match target {
            RepoTargetInput::Handle(handle) => {
                let stored_path = view.addable_repos.get(&handle).ok_or("conflict")?;
                if !is_existing_dir(stored_path) {
                    self.views.remove(&id);
                    return Err("conflict");
                }
                let Some(project) = find_owner_project(profile_state, record) else {
                    self.views.remove(&id);
                    return Err("conflict");
                };
                let repos = state::discover_project_repositories(project, HOST_IS_WINDOWS);
                let canon_stored = canonicalize_clean(stored_path, HOST_IS_WINDOWS);
                let matched = repos.into_iter().find(|repo| {
                    same_path(&repo.path, stored_path, HOST_IS_WINDOWS)
                        || canon_stored.as_deref().is_some_and(|cs| {
                            canonicalize_clean(&repo.path, HOST_IS_WINDOWS)
                                .is_some_and(|cp| same_path(&cp, cs, HOST_IS_WINDOWS))
                        })
                });
                let Some(found) = matched else {
                    self.views.remove(&id);
                    return Err("conflict");
                };
                found.path
            }
            RepoTargetInput::Path(raw_path) => {
                if raw_path.starts_with("kettu-host:") {
                    return Err("operation_restricted");
                }
                if !is_clean_local_absolute_path(&raw_path, HOST_IS_WINDOWS)
                    || has_parent_dir_segment(&raw_path)
                {
                    return Err("invalid_request");
                }
                let project =
                    find_owner_project(profile_state, record).ok_or("operation_restricted")?;
                let repos = state::discover_project_repositories(project, HOST_IS_WINDOWS);
                let canon_raw = canonicalize_clean(&raw_path, HOST_IS_WINDOWS);
                let allowed = repos.into_iter().find(|repo| {
                    same_path(&repo.path, &raw_path, HOST_IS_WINDOWS)
                        || canon_raw.as_deref().is_some_and(|cr| {
                            canonicalize_clean(&repo.path, HOST_IS_WINDOWS)
                                .is_some_and(|cp| same_path(&cp, cr, HOST_IS_WINDOWS))
                        })
                });
                let Some(found) = allowed else {
                    return Err("operation_restricted");
                };
                found.path
            }
        };

        check_user_writable_and_managed(profile, record)?;
        if wt.repositories.is_empty() {
            return Err("invalid_request");
        }

        let canon_target = canonicalize_clean(&target_repo_path, HOST_IS_WINDOWS)
            .unwrap_or_else(|| target_repo_path.clone());
        let already_present = wt.repositories.iter().any(|entry| {
            same_path(&entry.repo, &target_repo_path, HOST_IS_WINDOWS)
                || canonicalize_clean(&entry.repo, HOST_IS_WINDOWS)
                    .is_some_and(|ce| same_path(&ce, &canon_target, HOST_IS_WINDOWS))
        });
        if already_present {
            // Avoid duplicate execution: refresh the authoritative snapshot instead.
            return self.inspect_loaded(profile, id, session_id, profile_state, record);
        }

        let copy_entries = find_owner_project(profile_state, record)
            .map(|p| p.worktree.copy.clone())
            .unwrap_or_default();

        let added = match ops::add_repository_local(
            &record.project_path,
            wt,
            &target_repo_path,
            base,
            &copy_entries,
            None,
            HOST_IS_WINDOWS,
        ) {
            Ok(res) => res,
            Err(WorktreeOpError::Conflict) => {
                self.views.remove(&id);
                return Err("conflict");
            }
            Err(other) => return Err(other.into_code()),
        };

        // Side effects occurred on disk: persist atomically, rolling back checkout on error.
        let wt_path = wt.path.clone();
        let wt_branch = wt.branch.clone();
        let entry_clone = added.entry.clone();
        let persist_res = update_sessions_with_retry(profile, &wt_path, |wt_obj| {
            let repos = wt_obj
                .entry("repositories")
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(arr) = repos.as_array_mut() else {
                return Err("request_failed");
            };
            let exists = arr.iter().any(|item| {
                item.get("repo")
                    .and_then(Value::as_str)
                    .is_some_and(|r| same_path(r, &entry_clone.repo, HOST_IS_WINDOWS))
            });
            if !exists {
                arr.push(json!({
                    "repo": entry_clone.repo,
                    "path": entry_clone.path,
                    "base": entry_clone.base,
                    "baseOid": entry_clone.base_oid,
                }));
            }
            Ok(())
        });
        if let Err(err) = persist_res {
            ops::rollback_attempted_worktree(
                &added.attempt,
                &wt_branch,
                Some(&added.container_root),
                HOST_IS_WINDOWS,
            );
            return Err(err);
        }

        self.kept.remove(&path_key(&wt_path, HOST_IS_WINDOWS));
        self.invalidate_path_views(&wt_path);
        self.reload_and_inspect_after_mutation(profile, id, session_id)
    }
}

fn is_read_only_mode(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "read-only" | "read_only" | "readonly" | "plan"
    )
}

fn evaluate_existing_worktree_access(
    request: &ExistingWorktreeRequest,
    project_registered: bool,
) -> Result<bool, &'static str> {
    if request.is_bot || request.has_parent || request.is_scratch {
        return Err("invalid_request");
    }
    if request.has_authorized_roots || request.has_step_allowed_paths {
        return Err("operation_restricted");
    }
    let is_read_only_create = request.mode.as_deref().is_some_and(is_read_only_mode)
        || request.collaboration_mode.as_deref() == Some("plan");
    if request.has_scope
        || is_read_only_create
        || request.is_delegated_or_remote
        || request.register_project == Some(false)
        || (request.is_paired_device && !project_registered)
    {
        return Ok(false);
    }
    Ok(true)
}

fn resolve_external_linked_worktree(
    project_path: &str,
    raw_path: &str,
) -> Result<SelectedWorktree, &'static str> {
    if has_parent_dir_segment(raw_path) {
        return Err("invalid_request");
    }
    let target = Path::new(raw_path);
    let meta = match std::fs::symlink_metadata(target) {
        Ok(m) => m,
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Err("not_found");
        }
        Err(_) => return Err("invalid_request"),
    };
    if is_symlink_or_junction(target, &meta) || !meta.is_dir() {
        return Err("invalid_request");
    }

    let normalized_raw = resolve_path(raw_path, HOST_IS_WINDOWS);
    let real = canonicalize_clean(raw_path, HOST_IS_WINDOWS).ok_or("not_found")?;
    if !same_path(&real, &normalized_raw, HOST_IS_WINDOWS) {
        return Err("invalid_request");
    }

    let resolved = match ops::resolve_linked_worktree(&real, HOST_IS_WINDOWS) {
        LinkedWorktreeResolution::NotLinkedWorktree => return Err("not_found"),
        LinkedWorktreeResolution::Invalid => return Err("invalid_request"),
        LinkedWorktreeResolution::Linked(info) => info,
    };
    if resolved.bare_main || !same_path(&real, &resolved.worktree_path, HOST_IS_WINDOWS) {
        return Err("invalid_request");
    }

    let canonical_project = canonicalize_clean(project_path, HOST_IS_WINDOWS)
        .unwrap_or_else(|| resolve_path(project_path, HOST_IS_WINDOWS));
    let belongs_to_project = same_path(
        &resolved.main_repo_path,
        &canonical_project,
        HOST_IS_WINDOWS,
    ) || is_inside(
        &resolved.main_repo_path,
        &canonical_project,
        HOST_IS_WINDOWS,
    );
    if !belongs_to_project {
        return Err("invalid_request");
    }

    let base_oid = resolved
        .base_oid
        .or_else(|| resolved.head_oid.clone())
        .unwrap_or_default();
    let branch = resolved
        .branch
        .or_else(|| {
            resolved
                .head_oid
                .as_deref()
                .map(|h| h[..h.len().min(8)].to_owned())
        })
        .unwrap_or_default();
    if branch.is_empty() || !git_inspect::is_commit_oid(&base_oid) {
        return Err("invalid_request");
    }

    let repo = (!same_path(
        &resolved.main_repo_path,
        &canonical_project,
        HOST_IS_WINDOWS,
    ))
    .then_some(resolved.main_repo_path);

    Ok(SelectedWorktree {
        path: resolved.worktree_path,
        cwd: None,
        repo,
        branch,
        base: resolved.base,
        base_oid,
        repositories: Vec::new(),
        agent_copies: Vec::new(),
        pending: false,
        external_worktree: true,
    })
}

fn ensure_worktree_repos_safe(project_path: &str, wt: &StoredWorktree) -> Result<(), &'static str> {
    if project_path.starts_with("kettu-host:")
        || wt.path.starts_with("kettu-host:")
        || wt
            .repo
            .as_deref()
            .is_some_and(|r| r.starts_with("kettu-host:"))
    {
        return Err("operation_restricted");
    }
    if !is_clean_local_absolute_path(project_path, HOST_IS_WINDOWS)
        || !is_clean_local_absolute_path(&wt.path, HOST_IS_WINDOWS)
        || wt
            .repo
            .as_deref()
            .is_some_and(|r| !is_clean_local_absolute_path(r, HOST_IS_WINDOWS))
    {
        return Err("invalid_request");
    }
    if wt.repositories.is_empty() {
        let repo_path = wt.repo.as_deref().unwrap_or(project_path);
        if is_existing_dir(repo_path) {
            git_inspect::ensure_repo_safe(Path::new(repo_path))?;
        }
    } else {
        for entry in &wt.repositories {
            if entry.repo.starts_with("kettu-host:") || entry.path.starts_with("kettu-host:") {
                return Err("operation_restricted");
            }
            if !is_clean_local_absolute_path(&entry.repo, HOST_IS_WINDOWS)
                || !is_clean_local_absolute_path(&entry.path, HOST_IS_WINDOWS)
            {
                return Err("invalid_request");
            }
            if is_existing_dir(&entry.repo) {
                git_inspect::ensure_repo_safe(Path::new(&entry.repo))?;
            }
        }
    }
    Ok(())
}

fn update_sessions_with_retry<F>(
    profile: &Path,
    worktree_path: &str,
    mut mutate: F,
) -> Result<usize, &'static str>
where
    F: FnMut(&mut Map<String, Value>) -> Result<(), &'static str>,
{
    for attempt in 0..2 {
        match state::update_worktree_sessions(
            profile,
            worktree_path,
            HOST_IS_WINDOWS,
            None,
            &mut mutate,
        ) {
            Ok(n) => return Ok(n),
            Err("conflict") if attempt == 0 => {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            Err(err) => return Err(err),
        }
    }
    Err("conflict")
}

fn is_worktree_held(insp: &WorktreeInspection) -> bool {
    if insp.uncommitted > 0
        || insp.unlisted
        || insp.unsaved_head
        || (insp.unpushed > 0 && !insp.merged)
    {
        return true;
    }
    insp.repositories.iter().any(|repo| {
        repo.uncommitted > 0
            || repo.unlisted
            || repo.unsaved_head
            || (repo.unpushed > 0 && !repo.merged)
    })
}

fn verify_untouched_linked_checkout(
    repo_path: &str,
    wt_path: &str,
    expected_branch: &str,
    expected_oid: &str,
) -> Result<(), &'static str> {
    let listed = git_inspect::list_worktrees(repo_path, HOST_IS_WINDOWS)?;
    let canon_wt = canonicalize_clean(wt_path, HOST_IS_WINDOWS)
        .unwrap_or_else(|| paths::resolve_path(wt_path, HOST_IS_WINDOWS));
    let Some(main) = listed.first() else {
        return Err("conflict");
    };
    if same_path(&main.path, &canon_wt, HOST_IS_WINDOWS)
        || is_inside(&main.path, &canon_wt, HOST_IS_WINDOWS)
    {
        return Err("operation_restricted");
    }
    let Some(own) = listed[1..]
        .iter()
        .find(|entry| same_path(&entry.path, &canon_wt, HOST_IS_WINDOWS))
    else {
        return Err("conflict");
    };
    if own.prunable
        || own.branch.as_deref() != Some(expected_branch)
        || own.head.as_deref() != Some(expected_oid)
    {
        return Err("conflict");
    }
    Ok(())
}

fn trusted_worktree_settings(
    profile_state: &ProfileState,
    record: &SessionRecord,
) -> state::ProjectWorktreeSettings {
    find_owner_project(profile_state, record)
        .filter(|p| !p.archived)
        .map(|p| p.worktree.clone())
        .unwrap_or_default()
}

fn check_user_writable_and_managed(
    profile: &Path,
    record: &SessionRecord,
) -> Result<(), &'static str> {
    if record.is_external_worktree() {
        return Err("operation_restricted");
    }
    if record.origin == SessionOrigin::BotWork {
        match record.bot_visibility {
            Some(BotWorkVisibility::Project) => {}
            Some(BotWorkVisibility::BotPrivate) => return Err("operation_restricted"),
            Some(BotWorkVisibility::Default) | None => {
                let allowed = match record.bot_id.as_deref() {
                    Some(bot_id) => state::bot_shows_work_in_projects(profile, bot_id)?,
                    None => false,
                };
                if !allowed {
                    return Err("operation_restricted");
                }
            }
        }
    }
    Ok(())
}

fn find_owner_project<'a>(
    profile_state: &'a ProfileState,
    record: &SessionRecord,
) -> Option<&'a state::ProjectRecord> {
    profile_state
        .find_project(&record.project_path, HOST_IS_WINDOWS)
        .or_else(|| {
            record
                .project_owner
                .as_deref()
                .and_then(|owner| profile_state.find_project(owner, HOST_IS_WINDOWS))
        })
}

fn worktree_repos_match(wt: &StoredWorktree, inspection: &WorktreeInspection) -> bool {
    if wt.repositories.len() != inspection.repositories.len() {
        return false;
    }
    if wt.repositories.is_empty() {
        return true;
    }
    wt.repositories.iter().all(|stored| {
        inspection.repositories.iter().any(|insp| {
            let same_wt_path = stored.path == insp.path
                || (is_absolute_for_platform(&stored.path, HOST_IS_WINDOWS)
                    && is_absolute_for_platform(&insp.path, HOST_IS_WINDOWS)
                    && same_path(&stored.path, &insp.path, HOST_IS_WINDOWS));
            let same_repo = stored.repo == insp.repo
                || (is_absolute_for_platform(&stored.repo, HOST_IS_WINDOWS)
                    && is_absolute_for_platform(&insp.repo, HOST_IS_WINDOWS)
                    && same_path(&stored.repo, &insp.repo, HOST_IS_WINDOWS));
            same_wt_path && same_repo
        })
    })
}

fn resolve_addable_repositories(
    profile_state: &ProfileState,
    record: &SessionRecord,
    wt: &StoredWorktree,
) -> Result<(Vec<AddableRepoTarget>, HashMap<String, String>), &'static str> {
    let mut list = Vec::new();
    let mut map = HashMap::new();
    if wt.repositories.is_empty() {
        return Ok((list, map));
    }
    let Some(project) = find_owner_project(profile_state, record) else {
        return Ok((list, map));
    };

    let discovered = state::discover_project_repositories(project, HOST_IS_WINDOWS);
    for repo in discovered {
        if list.len() >= MAX_REPOSITORIES {
            break;
        }
        if !is_absolute_for_platform(&repo.path, HOST_IS_WINDOWS) {
            continue;
        }
        let canon_repo = canonicalize_clean(&repo.path, HOST_IS_WINDOWS);
        let already_in_wt = wt.repositories.iter().any(|entry| {
            same_path(&entry.repo, &repo.path, HOST_IS_WINDOWS)
                || canon_repo.as_deref().is_some_and(|cr| {
                    canonicalize_clean(&entry.repo, HOST_IS_WINDOWS)
                        .is_some_and(|ce| same_path(&ce, cr, HOST_IS_WINDOWS))
                })
        });
        if already_in_wt {
            continue;
        }
        let handle = mint_repo_handle()?;
        let name = sanitize_label(&repo.name, 120);
        let name = if name.is_empty() {
            display_repo_name(&repo.path)
        } else {
            name
        };
        let location = relative_repo_location(&project.path, &repo.path, HOST_IS_WINDOWS);
        let target = AddableRepoTarget {
            handle: handle.clone(),
            name,
            location,
        };
        list.push(target);
        map.insert(handle, repo.path);
    }

    Ok((list, map))
}

fn mint_repo_handle() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

fn can_remove_state(state: &str) -> bool {
    matches!(state, "ready" | "setup-failed" | "missing")
}

fn compute_removal_choice(
    branch_exists: bool,
    uncommitted: usize,
    unpushed: usize,
    merged: bool,
    unsaved_head: bool,
    unlisted: bool,
) -> &'static str {
    let clean = uncommitted == 0 && (unpushed == 0 || merged) && !unsaved_head && !unlisted;
    if !clean {
        return "atStake";
    }
    if merged && branch_exists {
        "branch"
    } else {
        "worktree"
    }
}

fn slice_from_u16(text: &str, skip_u16: usize) -> &str {
    if skip_u16 == 0 {
        return text;
    }
    let mut acc = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if acc >= skip_u16 {
            return &text[byte_idx..];
        }
        acc += ch.len_utf16();
    }
    ""
}

// ---------------------------------------------------------------------------
// Request envelope validation (exact parity with `live-worktrees.ts`)
// ---------------------------------------------------------------------------

fn assert_keys(raw: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in raw.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_u32(value: &Value) -> Option<u32> {
    let num = value.as_number()?;
    if let Some(u) = num.as_u64() {
        return u32::try_from(u).ok();
    }
    if let Some(i) = num.as_i64() {
        return u32::try_from(i).ok();
    }
    let f = num.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= u32::MAX as f64 {
        Some(f as u32)
    } else {
        None
    }
}

fn parse_version(raw: &Map<String, Value>) -> Result<u32, &'static str> {
    let v = raw
        .get("version")
        .and_then(parse_u32)
        .ok_or("invalid_request")?;
    if v == 0 {
        return Err("invalid_request");
    }
    Ok(v)
}

fn parse_optional_branch_name(raw: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    let Some(val) = raw.get("base") else {
        return Ok(None);
    };
    let s = val.as_str().ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_BRANCH_CHARS || has_control_char(trimmed) {
        return Err("invalid_request");
    }
    Ok(Some(trimmed.to_owned()))
}

fn is_valid_repo_handle(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let raw = data.as_object().ok_or("invalid_request")?;
    let action = raw
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "inspect" => {
            assert_keys(raw, INSPECT_KEYS)?;
            Ok(ParsedRequest::Inspect)
        }
        "setupLog" => {
            assert_keys(raw, SETUP_LOG_KEYS)?;
            let version = parse_version(raw)?;
            let from = match raw.get("from") {
                None => None,
                Some(val) => {
                    let offset = parse_u32(val).ok_or("invalid_request")?;
                    if offset > MAX_SETUP_LOG_OFFSET {
                        return Err("invalid_request");
                    }
                    Some(offset)
                }
            };
            Ok(ParsedRequest::SetupLog { version, from })
        }
        "retrySetup" | "skipSetup" => {
            assert_keys(raw, SETUP_ACTION_KEYS)?;
            let version = parse_version(raw)?;
            if let Some(val) = raw.get("confirmed") {
                let confirmed = val.as_bool().ok_or("invalid_request")?;
                if !confirmed {
                    return Err("invalid_request");
                }
            }
            if action == "retrySetup" {
                Ok(ParsedRequest::RetrySetup { version })
            } else {
                Ok(ParsedRequest::SkipSetup { version })
            }
        }
        "remove" => {
            assert_keys(raw, REMOVE_KEYS)?;
            let version = parse_version(raw)?;
            let delete_branch = match raw.get("branch").and_then(Value::as_str) {
                Some("keep") => false,
                Some("delete") => true,
                _ => return Err("invalid_request"),
            };
            let stop_others = match raw.get("stopOthers") {
                None => false,
                Some(val) => val.as_bool().ok_or("invalid_request")?,
            };
            Ok(ParsedRequest::Remove {
                version,
                delete_branch,
                stop_others,
            })
        }
        "addRepository" => {
            assert_keys(raw, ADD_REPO_KEYS)?;
            let version = parse_version(raw)?;
            let has_handle = raw.contains_key("repoHandle");
            let has_path = raw.contains_key("repositoryPath");
            if has_handle == has_path {
                return Err("invalid_request");
            }
            let target = if has_handle {
                let handle = raw
                    .get("repoHandle")
                    .and_then(Value::as_str)
                    .filter(|s| is_valid_repo_handle(s))
                    .ok_or("invalid_request")?;
                RepoTargetInput::Handle(handle.to_owned())
            } else {
                let repo_path = raw
                    .get("repositoryPath")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                if repo_path.trim().is_empty()
                    || utf16_len(repo_path) > MAX_REPOSITORY_PATH_U16
                    || has_control_char(repo_path)
                {
                    return Err("invalid_request");
                }
                RepoTargetInput::Path(repo_path.trim().to_owned())
            };
            let base = parse_optional_branch_name(raw)?;
            Ok(ParsedRequest::AddRepository {
                version,
                target,
                base,
            })
        }
        _ => Err("invalid_request"),
    }
}
