//! Read-only native desktop implementation of `workspace` and `workspaceBranches` Git actions.
//!
//! Mirrors `workspaceStatus` and `workspaceBranches` in `native/desktop/preview/live-git.ts`
//! for an authorized local project root, running synchronously on a dedicated non-UI host thread.

use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::git::parse_status_snapshot;

const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";
pub(super) const DEFAULT_BRANCH_TEMPLATE: &str = "kettu/{slug}";
const FINGERPRINT_FILES: usize = 1_000;
const LIST_BUDGET: isize = 512 * 1024;

const HEADS_PREFIX: &str = "refs/heads/";
const REMOTES_PREFIX: &str = "refs/remotes/";

const PROJECTS_VERSION: u64 = 1;
const SESSIONS_VERSION: u64 = 1;
const MAX_PROJECTS: usize = 4_096;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_BRANCH_TEMPLATE_U16: usize = 200;
const MAX_PATH_U16: usize = 32_768;
const MAX_GIT_ANCESTOR_DEPTH: usize = 64;

const HOST_IS_WINDOWS: bool = cfg!(windows);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Returns the wire `DATA` for the `workspace` action (single-repo and multi-repo).
///
/// Supports non-Git folders and unborn Git repositories (`{ "kind": "empty" }`), reads
/// actual per-project worktree preferences from `<profile>/state/projects.json` when present,
/// and redacts display text.
pub fn workspace(root: &Path, profile: &Path) -> Result<Value, &'static str> {
    workspace_with_redactor(
        root,
        profile,
        HOST_IS_WINDOWS,
        super::run,
        super::safe_text,
        Some(&super::redact),
    )
}

/// Returns the wire `DATA` for the `workspaceBranches` action.
///
/// Supports normal, detached-HEAD, unborn, and linked-worktree Git repositories.
#[allow(dead_code)]
pub fn branches(root: &Path) -> Result<Value, &'static str> {
    branches_for_profile(root, None)
}

pub(super) fn branches_for_profile(
    root: &Path,
    profile: Option<&Path>,
) -> Result<Value, &'static str> {
    branches_with_redactor(
        root,
        profile,
        HOST_IS_WINDOWS,
        super::run,
        super::safe_text,
        Some(&super::redact),
    )
}

/// Reads raw unredacted local and remote branches for internal callers (such as
/// `switch::branches`) that need to check whether redaction changes a ref name.
pub(super) fn read_raw_branches(
    root: &Path,
) -> Result<(Vec<LocalBranch>, Vec<RemoteBranch>), &'static str> {
    read_raw_branches_with(root, HOST_IS_WINDOWS, &super::run)
}

struct WorktreePrefs {
    branch_template: String,
    default_workspace: &'static str,
    default_repositories: Option<Value>,
    template_failed: bool,
}

struct RootRepoInfo {
    branch: Option<String>,
    oid: String,
    detached: bool,
    default_branch: Option<String>,
    uncommitted: u64,
}

pub(super) struct LocalBranch {
    pub(super) name: String,
    pub(super) current: bool,
    pub(super) oid: Option<String>,
    pub(super) committed_at: Option<i64>,
    pub(super) worktree: Option<String>,
}

pub(super) struct RemoteBranch {
    pub(super) name: String,
    pub(super) oid: String,
    pub(super) committed_at: Option<i64>,
}

fn display_text<S: Fn(&str) -> bool>(
    text: &str,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<String, &'static str> {
    if let Some(redact) = redact {
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(REQUEST_FAILED);
        }
        Ok(redact(text))
    } else if safe(text) {
        Ok(text.to_owned())
    } else {
        Err(REQUEST_FAILED)
    }
}

fn same_worktree_folder(a: &str, b: &str) -> bool {
    let win = a.contains('\\')
        || b.contains('\\')
        || (a.len() >= 2 && a.as_bytes()[0].is_ascii_alphabetic() && a.as_bytes()[1] == b':')
        || (b.len() >= 2 && b.as_bytes()[0].is_ascii_alphabetic() && b.as_bytes()[1] == b':');
    let norm = |folder: &str| {
        let s = folder.replace('\\', "/");
        let trimmed = s.trim_end_matches('/');
        if win {
            trimmed.to_lowercase()
        } else {
            trimmed.to_owned()
        }
    };
    norm(a) == norm(b)
}

fn is_usable_session_worktree(wt: &Map<String, Value>) -> bool {
    let path = wt.get("path").and_then(Value::as_str).unwrap_or("");
    if path.is_empty() || wt.get("removed").is_some_and(|v| !v.is_null()) {
        return false;
    }
    !matches!(
        wt.get("state").and_then(Value::as_str),
        Some("removed" | "gone" | "missing" | "setup-failed")
    )
}

fn session_matches_worktree_folder(session: &Map<String, Value>, folder: &str) -> bool {
    if let Some(wt) = session.get("worktree").and_then(Value::as_object) {
        let primary = wt
            .get("cwd")
            .and_then(Value::as_str)
            .or_else(|| wt.get("path").and_then(Value::as_str))
            .unwrap_or("");
        if !primary.is_empty() && same_worktree_folder(primary, folder) {
            return true;
        }
        if let Some(wt_path) = wt.get("path").and_then(Value::as_str)
            && !wt_path.is_empty()
            && same_worktree_folder(wt_path, folder)
        {
            return true;
        }
        if let Some(repos) = wt.get("repositories").and_then(Value::as_array)
            && repos.iter().any(|repo| {
                repo.get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|p| !p.is_empty() && same_worktree_folder(p, folder))
            })
        {
            return true;
        }
        return false;
    }
    session
        .get("projectPath")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.is_empty() && same_worktree_folder(p, folder))
}

/// Resolves `worktreeAction` descriptors for branches checked out in linked worktrees
/// against `<profile>/state/sessions.json`, matching `resolveWorktreeBranchActions`.
pub(super) fn resolve_branch_worktree_actions(
    profile: Option<&Path>,
    branches: &[LocalBranch],
    redact: &dyn Fn(&str) -> String,
) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    let Some(profile) = profile else {
        return out;
    };
    if !branches.iter().any(|b| b.worktree.is_some()) {
        return out;
    }
    let state_dir = profile.join("state");
    let Ok(Some(raw)) = read_safe_json(&state_dir.join("sessions.json"), MAX_SESSIONS_JSON_BYTES)
    else {
        return out;
    };
    if raw.get("version").and_then(Value::as_u64) != Some(SESSIONS_VERSION) {
        return out;
    }
    let Some(sessions) = raw.get("sessions").and_then(Value::as_array) else {
        return out;
    };

    for branch in branches {
        let Some(wt_folder) = branch.worktree.as_deref() else {
            continue;
        };
        let mut matching: Vec<&Map<String, Value>> = sessions
            .iter()
            .filter_map(Value::as_object)
            .filter(|s| {
                s.get("origin").and_then(Value::as_str) != Some("subagent")
                    && s.get("prepared").and_then(Value::as_bool) != Some(true)
                    && session_matches_worktree_folder(s, wt_folder)
            })
            .collect();
        matching.sort_by(|a, b| {
            let ua = a.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
            let ub = b.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
            ub.total_cmp(&ua)
        });

        let open_session = matching
            .iter()
            .copied()
            .find(|s| s.get("archivedAt").is_none_or(Value::is_null));
        let open_session_id = open_session
            .and_then(|s| s.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let open_session_title = open_session
            .and_then(|s| s.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(redact);

        let usable_owners: Vec<&Map<String, Value>> = matching
            .iter()
            .copied()
            .filter(|s| {
                s.get("scratch").and_then(Value::as_bool) != Some(true)
                    && s.get("worktree")
                        .and_then(Value::as_object)
                        .is_some_and(is_usable_session_worktree)
            })
            .collect();
        let owner = usable_owners
            .iter()
            .copied()
            .find(|s| {
                s.get("archivedAt").is_none_or(Value::is_null)
                    && s.get("parentId").is_none_or(Value::is_null)
            })
            .or_else(|| {
                usable_owners
                    .iter()
                    .copied()
                    .find(|s| s.get("archivedAt").is_none_or(Value::is_null))
            })
            .or_else(|| usable_owners.first().copied());

        if let Some(owner) = owner
            && let Some(wt) = owner.get("worktree").and_then(Value::as_object)
            && let Some(wt_path) = wt.get("path").and_then(Value::as_str)
            && let Some(project_path) = owner.get("projectPath").and_then(Value::as_str)
        {
            let target_branch = if branch.name.is_empty() {
                wt.get("branch").and_then(Value::as_str).unwrap_or("")
            } else {
                branch.name.as_str()
            };
            out.insert(
                branch.name.clone(),
                json!({
                    "mode": "actions",
                    "openSessionId": open_session_id,
                    "openSessionTitle": open_session_title,
                    "projectPath": project_path,
                    "worktreePath": wt_path,
                    "branch": redact(target_branch),
                }),
            );
        } else if open_session_id.is_some() {
            out.insert(
                branch.name.clone(),
                json!({
                    "mode": "jump",
                    "openSessionId": open_session_id,
                    "openSessionTitle": open_session_title,
                }),
            );
        }
    }
    out
}

fn probe_root_repo_info<R, S>(
    root: &Path,
    run: &R,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Option<RootRepoInfo>, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let Some(toplevel) = probe_repo_toplevel(root, run)? else {
        return Ok(None);
    };

    let status_out = run(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=normal",
        ],
    )?;
    if !has_required_status_headers(&status_out) {
        return Err(REQUEST_FAILED);
    }

    let snapshot = parse_status_snapshot(&status_out, Some(FINGERPRINT_FILES));
    let parsed = &snapshot.status;
    let Some(oid) = parsed.oid.as_deref() else {
        return Ok(None);
    };
    if !is_valid_oid(oid) {
        return Err(REQUEST_FAILED);
    }
    let shown_branch = parsed
        .branch
        .as_deref()
        .map(|b| display_text(b, safe, redact))
        .transpose()?;

    let untracked = if snapshot.folders.is_empty() {
        u64::from(parsed.untracked)
    } else {
        // `git status` is repo-wide while `ls-files` is scoped to cwd; run it at `toplevel`.
        let listed = run(
            Path::new(&toplevel),
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        let expanded = listed.split('\0').filter(|s| !s.is_empty()).count();
        if expanded > 0 {
            expanded as u64
        } else {
            (snapshot.untracked_paths.len() + snapshot.folders.len()) as u64
        }
    };

    let uncommitted = u64::from(parsed.staged)
        .saturating_add(u64::from(parsed.unstaged))
        .saturating_add(untracked)
        .saturating_add(u64::from(parsed.conflicted));

    let config_out = run(root, &["config", "-z", "--list"])?;
    let remote = pick_remote(&config_out, parsed.branch.as_deref());
    if remote.as_deref().is_some_and(|r| !is_safe_remote_name(r)) {
        return Err(REQUEST_FAILED);
    }

    let base_ref = resolve_base_ref(root, remote.as_deref(), run)?;
    let default_branch = base_ref
        .as_deref()
        .map(|base| branch_of_ref(base, remote.as_deref()))
        .filter(|name| !name.is_empty())
        .map(|name| display_text(name, safe, redact))
        .transpose()?;

    Ok(Some(RootRepoInfo {
        branch: shown_branch,
        oid: oid.to_owned(),
        detached: parsed.detached,
        default_branch,
        uncommitted,
    }))
}

#[cfg(test)]
fn workspace_with<R, S>(
    root: &Path,
    profile: &Path,
    is_windows: bool,
    run: R,
    safe: S,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    workspace_with_redactor(root, profile, is_windows, run, safe, None)
}

fn workspace_with_redactor<R, S>(
    root: &Path,
    profile: &Path,
    is_windows: bool,
    run: R,
    safe: S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let root_info = probe_root_repo_info(root, &run, &safe, redact)?;
    let raw_repos = super::repositories::workspace_multi_repo_info(
        profile,
        root,
        root_info.is_some(),
        is_windows,
        &run,
    )?;
    let is_single_root = match raw_repos.as_deref() {
        None => true,
        Some([only]) => only.source == "root" && !only.missing,
        Some(_) => false,
    };

    if is_single_root {
        let Some(info) = root_info else {
            return Ok(json!({ "kind": "empty" }));
        };
        let prefs = load_worktree_prefs(root, profile, is_windows)?;
        let branch_template = display_text(&prefs.branch_template, &safe, redact)?;
        return Ok(json!({
            "kind": "repo",
            "branch": info.branch,
            "oid": info.oid,
            "detached": info.detached,
            "defaultBranch": info.default_branch,
            "uncommitted": info.uncommitted,
            "branchTemplate": branch_template,
            "defaultWorkspace": prefs.default_workspace,
            "templateFailed": prefs.template_failed,
        }));
    }

    let git_repos = raw_repos.unwrap_or_default();
    let root_key = root
        .to_str()
        .map(|s| path_key(s, is_windows))
        .unwrap_or_default();
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut any_probe_failed = false;

    for repo in &git_repos {
        if repo.missing || !has_clean_workspace_abs_path(&repo.path) {
            continue;
        }
        let key = path_key(&repo.path, is_windows);
        if !seen.insert(key.clone()) {
            continue;
        }
        let is_root = !root_key.is_empty() && key == root_key;
        let raw_branch = if is_root {
            let Some(ref info) = root_info else {
                continue;
            };
            info.branch
                .clone()
                .or_else(|| Some(info.oid[..7.min(info.oid.len())].to_owned()))
        } else {
            let summary = super::repositories::summarize_workspace_repo(
                &repo.path,
                &repo.name,
                repo.source,
                is_windows,
                &run,
            );
            if summary.failed {
                any_probe_failed = true;
                continue;
            }
            if summary.unborn {
                continue;
            }
            summary.branch
        };

        let fallback_name = repo
            .path
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&repo.path);
        let raw_name = if repo.name.trim().is_empty() {
            fallback_name
        } else {
            repo.name.as_str()
        };
        let shown_name = super::redact(raw_name);
        let shown_branch = raw_branch.as_deref().map(super::redact);
        candidates.push(json!({
            "path": repo.path,
            "name": shown_name,
            "source": repo.source,
            "branch": shown_branch,
            "isCwd": is_root,
        }));
    }

    if candidates.is_empty() {
        return Ok(json!({ "kind": if any_probe_failed { "stale" } else { "empty" } }));
    }

    let prefs = load_worktree_prefs(root, profile, is_windows)?;
    let branch_template = display_text(&prefs.branch_template, &safe, redact)?;

    let root_is_repo = root_info.is_some();
    let mut payload = Map::new();
    payload.insert("kind".into(), json!("repo"));
    payload.insert(
        "branch".into(),
        json!(root_info.as_ref().and_then(|i| i.branch.as_deref())),
    );
    payload.insert(
        "oid".into(),
        json!(root_info.as_ref().map(|i| i.oid.as_str())),
    );
    payload.insert(
        "detached".into(),
        json!(root_info.as_ref().is_some_and(|i| i.detached)),
    );
    payload.insert(
        "defaultBranch".into(),
        json!(root_info.as_ref().and_then(|i| i.default_branch.as_deref())),
    );
    payload.insert(
        "uncommitted".into(),
        json!(root_info.as_ref().map_or(0, |i| i.uncommitted)),
    );
    payload.insert("branchTemplate".into(), json!(branch_template));
    payload.insert("defaultWorkspace".into(), json!(prefs.default_workspace));
    payload.insert("templateFailed".into(), json!(prefs.template_failed));
    payload.insert("multiRepo".into(), json!(true));
    payload.insert("plainRoot".into(), json!(!root_is_repo));
    payload.insert("candidates".into(), Value::Array(candidates));
    if let Some(default_repos) = prefs.default_repositories {
        payload.insert("defaultRepositories".into(), default_repos);
    }
    Ok(Value::Object(payload))
}

fn has_clean_workspace_abs_path(value: &str) -> bool {
    if value.is_empty() || value.contains('\0') {
        return false;
    }
    let norm = value.replace('\\', "/");
    let b = norm.as_bytes();
    let is_abs = norm.starts_with('/')
        || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/');
    is_abs && !norm.split('/').any(|seg| seg == ".." || seg == ".")
}

fn read_raw_branches_with<R>(
    root: &Path,
    is_windows: bool,
    run: &R,
) -> Result<(Vec<LocalBranch>, Vec<RemoteBranch>), &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let toplevel = resolve_repo_toplevel(root, run)?;
    let here_key = canonical_key(Path::new(&toplevel), is_windows)?;
    let current = read_current_branch(root, run)?;

    let local_out = run(
        root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(objectname)%00%(committerdate:unix)%00%(worktreepath)%00",
            HEADS_PREFIX,
        ],
    )?;
    let mut local = parse_local_branches(&local_out, current.as_deref(), &here_key, is_windows)?;
    if let Some(current_name) = current
        && !local.iter().any(|b| b.name == current_name)
    {
        local.insert(
            0,
            LocalBranch {
                name: current_name,
                current: true,
                oid: None,
                committed_at: None,
                worktree: None,
            },
        );
    }

    let remote_out = run(
        root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(objectname)%00%(committerdate:unix)%00%(symref)",
            REMOTES_PREFIX,
        ],
    )?;
    let remote = parse_remote_branches(&remote_out)?;
    Ok((local, remote))
}

#[cfg(test)]
fn branches_with<R, S>(
    root: &Path,
    is_windows: bool,
    run: R,
    safe: S,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    branches_with_redactor(root, None, is_windows, run, safe, None)
}

fn branches_with_redactor<R, S>(
    root: &Path,
    profile: Option<&Path>,
    is_windows: bool,
    run: R,
    safe: S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let (local, remote) = read_raw_branches_with(root, is_windows, &run)?;
    let action_redactor = |text: &str| match redact {
        Some(f) => f(text),
        None => super::redact(text),
    };
    let worktree_actions = resolve_branch_worktree_actions(profile, &local, &action_redactor);

    let mut budget = LIST_BUDGET;
    let mut out_branches = Vec::new();
    for b in &local {
        budget = budget.saturating_sub(b.name.encode_utf16().count().saturating_add(96) as isize);
        if budget < 0 {
            break;
        }
        let name = display_text(&b.name, &safe, redact)?;
        let mut entry = json!({
            "name": name,
            "current": b.current,
            "oid": b.oid,
            "committedAt": b.committed_at,
            "inWorktree": b.worktree.is_some(),
        });
        if let Some(action) = worktree_actions.get(&b.name) {
            entry["worktreeAction"] = action.clone();
        }
        out_branches.push(entry);
    }

    let mut out_remote = Vec::new();
    for b in &remote {
        budget = budget.saturating_sub(b.name.encode_utf16().count().saturating_add(96) as isize);
        if budget < 0 {
            break;
        }
        let name = display_text(&b.name, &safe, redact)?;
        out_remote.push(json!({
            "name": name,
            "oid": b.oid,
            "committedAt": b.committed_at,
        }));
    }

    Ok(json!({
        "branches": out_branches,
        "remoteBranches": out_remote,
        "omitted": local.len() + remote.len() - out_branches.len() - out_remote.len(),
    }))
}

// -----------------------------------------------------------------------------
// Repository probing and Git output parsing
// -----------------------------------------------------------------------------

fn resolve_repo_toplevel<R>(root: &Path, run: &R) -> Result<String, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let out = run(
        root,
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
    )?;
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() != 3 || lines.iter().any(|l| l.is_empty()) {
        return Err(REQUEST_FAILED);
    }
    Ok(lines[0].to_owned())
}

fn probe_repo_toplevel<R>(root: &Path, run: &R) -> Result<Option<String>, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    if let Ok(toplevel) = resolve_repo_toplevel(root, run) {
        return Ok(Some(toplevel));
    }
    // Inside a bare repository or `.git` directory, `--is-inside-work-tree` prints "false".
    if let Ok(inside) = run(root, &["rev-parse", "--is-inside-work-tree"])
        && inside.trim() == "false"
    {
        return Ok(None);
    }
    if is_confirmed_non_git_dir(root) {
        return Ok(None);
    }
    Err(REQUEST_FAILED)
}

fn is_confirmed_non_git_dir(root: &Path) -> bool {
    if [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_CEILING_DIRECTORIES",
    ]
    .iter()
    .any(|var| std::env::var_os(var).is_some())
    {
        return false;
    }
    let Ok(meta) = fs::metadata(root) else {
        return false;
    };
    let Ok(canonical) = fs::canonicalize(root) else {
        return false;
    };
    meta.is_dir() && has_no_git_markers(root) && has_no_git_markers(&canonical)
}

fn has_no_git_markers(dir: &Path) -> bool {
    let not_found = |p: PathBuf| matches!(fs::symlink_metadata(p), Err(ref e) if e.kind() == ErrorKind::NotFound);
    // Reject bare or corrupt repository roots that contain a HEAD entry.
    if !not_found(dir.join("HEAD")) {
        return false;
    }
    let mut current = dir;
    for _ in 0..MAX_GIT_ANCESTOR_DEPTH {
        if !not_found(current.join(".git")) {
            return false;
        }
        match current.parent() {
            Some(parent) if parent != current => current = parent,
            _ => return true,
        }
    }
    false
}

fn has_required_status_headers(output: &str) -> bool {
    let (mut has_oid, mut has_head) = (false, false);
    for record in output.split('\0') {
        has_oid |= record.starts_with("# branch.oid ");
        has_head |= record.starts_with("# branch.head ");
        if has_oid && has_head {
            return true;
        }
    }
    false
}

fn read_current_branch<R>(root: &Path, run: &R) -> Result<Option<String>, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    if let Ok(head_out) = run(root, &["symbolic-ref", "--quiet", "HEAD"]) {
        return Ok(head_out
            .trim()
            .strip_prefix(HEADS_PREFIX)
            .filter(|name| !name.is_empty())
            .map(str::to_owned));
    }
    // `symbolic-ref --quiet HEAD` exits 1 when HEAD is detached; confirm explicitly.
    let verified = run(root, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    if !is_valid_oid(verified.trim()) {
        return Err(REQUEST_FAILED);
    }
    let abbrev = run(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if abbrev.trim() == "HEAD" {
        Ok(None)
    } else {
        Err(REQUEST_FAILED)
    }
}

fn parse_local_branches(
    output: &str,
    current: Option<&str>,
    here_key: &str,
    is_windows: bool,
) -> Result<Vec<LocalBranch>, &'static str> {
    let mut parts = output.split('\0');
    let mut out = Vec::new();
    while let Some(raw_ref) = parts.next() {
        let refname = raw_ref.trim_start_matches(['\r', '\n']);
        if refname.is_empty() {
            return if parts.next().is_some() {
                Err(REQUEST_FAILED)
            } else {
                Ok(out)
            };
        }
        let oid_raw = parts.next().ok_or(REQUEST_FAILED)?;
        let time_raw = parts.next().ok_or(REQUEST_FAILED)?;
        let worktree_raw = parts.next().ok_or(REQUEST_FAILED)?;

        let name = refname
            .strip_prefix(HEADS_PREFIX)
            .filter(|n| !n.is_empty())
            .ok_or(REQUEST_FAILED)?;
        let oid = if oid_raw.is_empty() {
            None
        } else if is_valid_oid(oid_raw) {
            Some(oid_raw.to_owned())
        } else {
            return Err(REQUEST_FAILED);
        };

        let worktree = if !worktree_raw.is_empty() {
            if !is_absolute_path(worktree_raw, is_windows) {
                return Err(REQUEST_FAILED);
            }
            if canonical_key(Path::new(worktree_raw), is_windows)? != here_key {
                Some(worktree_raw.to_owned())
            } else {
                None
            }
        } else {
            None
        };

        out.push(LocalBranch {
            name: name.to_owned(),
            current: current == Some(name),
            oid,
            committed_at: parse_unix_ms(time_raw),
            worktree,
        });
    }
    Ok(out)
}

fn parse_remote_branches(output: &str) -> Result<Vec<RemoteBranch>, &'static str> {
    let mut out = Vec::new();
    for raw_line in output.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\0');
        let refname = parts.next().ok_or(REQUEST_FAILED)?;
        let oid = parts.next().ok_or(REQUEST_FAILED)?;
        let time = parts.next().ok_or(REQUEST_FAILED)?;
        let symref = parts.next().ok_or(REQUEST_FAILED)?;
        if parts.next().is_some() {
            return Err(REQUEST_FAILED);
        }
        if !refname.starts_with(REMOTES_PREFIX) || !symref.is_empty() {
            continue;
        }
        let name = &refname[REMOTES_PREFIX.len()..];
        if name.is_empty() || !is_valid_oid(oid) {
            return Err(REQUEST_FAILED);
        }
        out.push(RemoteBranch {
            name: name.to_owned(),
            oid: oid.to_owned(),
            committed_at: parse_unix_ms(time),
        });
    }
    Ok(out)
}

fn parse_unix_ms(raw: &str) -> Option<i64> {
    raw.parse::<i64>().ok()?.checked_mul(1_000)
}

/// Picks the branch's configured remote, else `origin`, else the sole remote with a fetch URL.
fn pick_remote(config_z: &str, branch: Option<&str>) -> Option<String> {
    let branch_key = branch.map(|name| format!("branch.{name}.remote"));
    let mut remote_urls = HashSet::new();
    let mut branch_remote = None;

    for record in config_z.split('\0').filter(|r| !r.is_empty()) {
        let (key, value) = record.split_once('\n').unwrap_or((record, ""));
        if let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|rest| rest.strip_suffix(".url"))
            && !name.is_empty()
        {
            remote_urls.insert(name);
        }
        if branch_key.as_deref() == Some(key) {
            branch_remote = Some(value);
        }
    }

    let only = (remote_urls.len() == 1)
        .then(|| remote_urls.iter().next().copied())
        .flatten();
    [branch_remote, Some("origin"), only]
        .into_iter()
        .flatten()
        .find(|&candidate| remote_urls.contains(candidate))
        .map(str::to_owned)
}

fn resolve_base_ref<R>(
    root: &Path,
    remote: Option<&str>,
    run: &R,
) -> Result<Option<String>, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let extra: Vec<String> = match remote {
        Some(r) => vec![
            format!("{REMOTES_PREFIX}{r}/HEAD"),
            format!("{REMOTES_PREFIX}{r}/main"),
            format!("{REMOTES_PREFIX}{r}/master"),
        ],
        None => Vec::new(),
    };
    let mut args = vec![
        "for-each-ref",
        "--format=%(refname)%00%(symref)",
        "refs/heads/main",
        "refs/heads/master",
    ];
    args.extend(extra.iter().map(String::as_str));

    let output = run(root, &args)?;
    let remote_head = remote.map(|r| format!("{REMOTES_PREFIX}{r}/HEAD"));
    let mut refs = HashSet::new();
    let mut default_ref: Option<String> = None;

    for line in output
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
    {
        if line.is_empty() {
            continue;
        }
        let (refname, symref) = line.split_once('\0').unwrap_or((line, ""));
        if refname.is_empty() {
            continue;
        }
        refs.insert(refname.to_owned());
        if remote_head.as_deref() == Some(refname) && !symref.is_empty() {
            default_ref = Some(symref.to_owned());
        }
    }

    let strip_prefix = |r: &str| {
        r.strip_prefix(HEADS_PREFIX)
            .or_else(|| r.strip_prefix(REMOTES_PREFIX))
            .unwrap_or(r)
            .to_owned()
    };

    if let Some(target) = default_ref.as_deref() {
        if refs.contains(target) {
            return Ok(Some(strip_prefix(target)));
        }
        if !is_safe_ref_pattern(target) {
            return Err(REQUEST_FAILED);
        }
        let probe = run(root, &["for-each-ref", "--format=%(refname)", target])?;
        if probe
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .any(|l| l == target)
        {
            return Ok(Some(strip_prefix(target)));
        }
    }

    let candidates: Vec<String> = match remote {
        None => vec!["refs/heads/main".into(), "refs/heads/master".into()],
        Some(r) => vec![
            format!("{REMOTES_PREFIX}{r}/main"),
            "refs/heads/main".into(),
            format!("{REMOTES_PREFIX}{r}/master"),
            "refs/heads/master".into(),
        ],
    };
    Ok(candidates
        .iter()
        .find(|c| refs.contains(c.as_str()))
        .map(|found| strip_prefix(found)))
}

fn branch_of_ref<'a>(base_ref: &'a str, remote: Option<&str>) -> &'a str {
    remote
        .and_then(|r| base_ref.strip_prefix(r)?.strip_prefix('/'))
        .unwrap_or(base_ref)
}

// -----------------------------------------------------------------------------
// Stored project worktree preferences (`<profile>/state/projects.json`)
// -----------------------------------------------------------------------------

fn load_worktree_prefs(
    root: &Path,
    profile: &Path,
    is_windows: bool,
) -> Result<WorktreePrefs, &'static str> {
    let raw_root = root.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw_root.is_empty() || raw_root.chars().any(char::is_control) {
        return Err(OPERATION_RESTRICTED);
    }
    let not_found = || WorktreePrefs {
        branch_template: DEFAULT_BRANCH_TEMPLATE.to_owned(),
        default_workspace: "inherit",
        default_repositories: None,
        template_failed: true,
    };

    let Some(profile_meta) = safe_symlink_meta(profile)? else {
        return Ok(not_found());
    };
    if !profile_meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    let state_dir = profile.join("state");
    let Some(state_meta) = safe_symlink_meta(&state_dir)? else {
        return Ok(not_found());
    };
    if !state_meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    if safe_symlink_meta(&state_dir.join("project-move"))?.is_some()
        || safe_symlink_meta(&state_dir.join("project-move-request.json"))?.is_some()
    {
        return Err(OPERATION_RESTRICTED);
    }

    let Some(raw_json) = read_safe_json(&state_dir.join("projects.json"), MAX_PROJECTS_JSON_BYTES)?
    else {
        return Ok(not_found());
    };

    let mut root_keys = vec![path_key(raw_root, is_windows)];
    if let Ok(canon) = fs::canonicalize(root)
        && let Some(canon_str) = canon.to_str()
    {
        let key = path_key(canon_str, is_windows);
        if !root_keys.contains(&key) {
            root_keys.push(key);
        }
    }
    parse_projects_for_prefs(&raw_json, &root_keys, is_windows)
}

fn parse_projects_for_prefs(
    raw: &Value,
    root_keys: &[String],
    is_windows: bool,
) -> Result<WorktreePrefs, &'static str> {
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_u64) != Some(PROJECTS_VERSION) {
        return Err(REQUEST_FAILED);
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    if list.len() > MAX_PROJECTS {
        return Err(REQUEST_FAILED);
    }

    let valid_time = |v: Option<&Value>| {
        v.and_then(Value::as_f64)
            .is_some_and(|n| n.is_finite() && n >= 0.0)
    };
    let mut seen_keys = HashSet::with_capacity(list.len());
    let (mut primary_match, mut drive_match, mut folder_match): (
        Option<&Map<String, Value>>,
        Option<&Map<String, Value>>,
        Option<&Map<String, Value>>,
    ) = (None, None, None);

    for item in list {
        let rec = item.as_object().ok_or(REQUEST_FAILED)?;
        let path_str = rec
            .get("path")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        rec.get("name")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if !valid_time(rec.get("addedAt"))
            || !valid_time(rec.get("lastOpenedAt"))
            || path_str.is_empty()
            || path_str.encode_utf16().count() > MAX_PATH_U16
            || path_str.chars().any(char::is_control)
            || !is_absolute_path(path_str, is_windows)
        {
            return Err(REQUEST_FAILED);
        }

        let key = path_key(path_str, is_windows);
        if !seen_keys.insert(key.clone()) {
            return Err(REQUEST_FAILED);
        }

        if primary_match.is_none() && root_keys.iter().any(|c| c == &key) {
            primary_match = Some(rec);
        }
        if drive_match.is_none()
            && let Some(drive) = rec.get("drivePath").and_then(Value::as_str)
            && !drive.is_empty()
            && !drive.chars().any(char::is_control)
        {
            let dk = path_key(drive, is_windows);
            if root_keys.iter().any(|c| c == &dk) {
                drive_match = Some(rec);
            }
        }
        if folder_match.is_none()
            && let Some(folders) = rec.get("folders").and_then(Value::as_array)
            && folders
                .iter()
                .filter_map(Value::as_str)
                .filter(|f| !f.is_empty() && !f.chars().any(char::is_control))
                .any(|f| {
                    let fk = path_key(f, is_windows);
                    root_keys.iter().any(|c| c == &fk)
                })
        {
            folder_match = Some(rec);
        }
    }

    let Some(matched) = primary_match.or(drive_match).or(folder_match) else {
        return Ok(WorktreePrefs {
            branch_template: DEFAULT_BRANCH_TEMPLATE.to_owned(),
            default_workspace: "inherit",
            default_repositories: None,
            template_failed: true,
        });
    };

    let wt = matched.get("worktree").and_then(Value::as_object);
    let branch_template = wt
        .and_then(|o| o.get("branchTemplate"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= MAX_BRANCH_TEMPLATE_U16)
        .unwrap_or(DEFAULT_BRANCH_TEMPLATE)
        .to_owned();
    let default_workspace = match wt
        .and_then(|o| o.get("defaultWorkspace"))
        .and_then(Value::as_str)
    {
        Some("local") => "local",
        Some("worktree") => "worktree",
        _ => "inherit",
    };
    let default_repositories = match wt.and_then(|o| o.get("repositories")) {
        Some(Value::String(s)) if s == "all" => Some(json!("all")),
        Some(Value::Array(arr)) => Some(Value::Array(
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|entry| has_clean_workspace_abs_path(entry))
                .map(|entry| json!(entry))
                .collect(),
        )),
        _ => None,
    };

    Ok(WorktreePrefs {
        branch_template,
        default_workspace,
        default_repositories,
        template_failed: false,
    })
}

pub(super) fn safe_symlink_meta(path: &Path) -> Result<Option<Metadata>, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_symlink_or_reparse(&meta) => Err(OPERATION_RESTRICTED),
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(super) fn read_safe_json(path: &Path, max_bytes: usize) -> Result<Option<Value>, &'static str> {
    let Some(meta) = safe_symlink_meta(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err(OPERATION_RESTRICTED);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| REQUEST_FAILED)?;
    let opened = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&opened) || !opened.is_file() {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.dev() != meta.dev() || opened.ino() != meta.ino() {
            return Err(OPERATION_RESTRICTED);
        }
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| REQUEST_FAILED)?;
    if buf.len() > max_bytes {
        return Err(OPERATION_RESTRICTED);
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|_| REQUEST_FAILED)
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

// -----------------------------------------------------------------------------
// Validation and platform path normalization helpers
// -----------------------------------------------------------------------------

fn is_valid_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_safe_remote_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains("..")
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '*' | '?' | '[' | '\\'))
}

fn is_safe_ref_pattern(refname: &str) -> bool {
    (refname.starts_with(HEADS_PREFIX) || refname.starts_with(REMOTES_PREFIX))
        && !refname.starts_with('-')
        && !refname.contains("..")
        && !refname
            .chars()
            .any(|c| c.is_control() || matches!(c, '*' | '?' | '[' | '\\'))
}

fn canonical_key(path: &Path, is_windows: bool) -> Result<String, &'static str> {
    let raw = path.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(OPERATION_RESTRICTED);
    }
    match fs::canonicalize(path) {
        Ok(canon) => Ok(path_key(
            canon.to_str().ok_or(OPERATION_RESTRICTED)?,
            is_windows,
        )),
        Err(_) => Ok(path_key(raw, is_windows)),
    }
}

fn strip_windows_prefix(value: &str) -> String {
    let slashed = value.replace('/', "\\");
    if slashed.len() >= 8 && slashed.as_bytes()[..8].eq_ignore_ascii_case(br"\\?\UNC\") {
        format!(r"\\{}", &slashed[8..])
    } else if let Some(rest) = slashed.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        slashed
    }
}

fn is_absolute_path(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    let cleaned = strip_windows_prefix(value);
    let b = cleaned.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\')
        || (b.len() >= 3 && b[0] == b'\\' && b[1] == b'\\' && b[2] != b'\\')
}

pub(super) fn path_key(value: &str, is_windows: bool) -> String {
    if !is_windows {
        let joined = resolve_segments(value.split('/').filter(|s| !s.is_empty()), '/');
        return if value.starts_with('/') {
            format!("/{joined}")
        } else {
            joined
        };
    }
    let cleaned = strip_windows_prefix(value);
    let b = cleaned.as_bytes();
    let (root, rest) = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        (
            format!("{}:\\", (b[0] as char).to_ascii_lowercase()),
            cleaned[2..].trim_start_matches('\\'),
        )
    } else if let Some(unc) = cleaned.strip_prefix(r"\\") {
        let mut parts = unc.split('\\').filter(|s| !s.is_empty());
        if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
            let root = format!(r"\\{}\{}", server.to_lowercase(), share.to_lowercase());
            let tail = resolve_segments(parts, '\\').to_lowercase();
            return if tail.is_empty() {
                root
            } else {
                format!(r"{root}\{tail}")
            };
        }
        (r"\\".to_owned(), unc)
    } else {
        (String::new(), cleaned.as_str())
    };
    let joined = resolve_segments(rest.split('\\').filter(|s| !s.is_empty()), '\\').to_lowercase();
    if root.is_empty() {
        joined
    } else {
        format!("{root}{joined}")
    }
}

fn resolve_segments<'a>(segs: impl Iterator<Item = &'a str>, sep: char) -> String {
    let mut stack = Vec::new();
    for seg in segs {
        if seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop();
        } else {
            stack.push(seg);
        }
    }
    let mut out = String::new();
    for (idx, seg) in stack.iter().enumerate() {
        if idx > 0 {
            out.push(sep);
        }
        out.push_str(seg);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const H1: &str = "1111111111111111111111111111111111111111";
    const H2: &str = "2222222222222222222222222222222222222222";

    static TEST_ID: AtomicU64 = AtomicU64::new(1);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let id = TEST_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("kettu-git-ws-{label}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write_json(&self, rel: &[&str], value: &Value) {
            let mut target = self.0.clone();
            for seg in rel {
                target.push(seg);
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(target, serde_json::to_vec(value).unwrap()).expect("write json");
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn always_safe(_: &str) -> bool {
        true
    }

    fn rev_parse_out(root: &Path) -> String {
        let s = root.to_string_lossy();
        format!("{s}\n{s}/.git\n{s}/.git\n")
    }

    #[test]
    fn workspace_reads_stored_prefs_default_branch_and_untracked_dir_count() {
        let repo = TestDir::new("ws-repo");
        let profile = TestDir::new("ws-profile");
        profile.write_json(
            &["state", "projects.json"],
            &json!({
                "version": 1,
                "projects": [{
                    "path": repo.path().to_string_lossy(),
                    "name": "repo",
                    "addedAt": 1000,
                    "lastOpenedAt": 2000,
                    "worktree": { "branchTemplate": "dev/{slug}", "defaultWorkspace": "worktree" }
                }]
            }),
        );

        let rev = rev_parse_out(repo.path());
        let status = [
            format!("# branch.oid {H1}"),
            "# branch.head feat/demo".into(),
            format!("1 MM N... 100644 100644 100644 {H1} {H2} src/a.rs"),
            format!("u UU N... 100644 100644 100644 100644 {H1} {H2} {H1} src/c.rs"),
            "? untracked.txt".into(),
            "? newdir/".into(),
            String::new(),
        ]
        .join("\0");
        let config = "remote.origin.url\nhttps://example.com/org/repo.git\0branch.feat/demo.remote\norigin\0";

        let value = workspace_with(
            repo.path(),
            profile.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["status", "--porcelain=v2", ..] => Ok(status.clone()),
                ["ls-files", "--others", "--exclude-standard", "-z"] => {
                    Ok("untracked.txt\0newdir/a.txt\0newdir/b.txt\0".into())
                }
                ["config", "-z", "--list"] => Ok(config.into()),
                ["for-each-ref", "--format=%(refname)%00%(symref)", ..] => Ok(
                    "refs/remotes/origin/HEAD\0refs/remotes/origin/develop\nrefs/heads/main\0\n"
                        .into(),
                ),
                [
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/remotes/origin/develop",
                ] => Ok("refs/remotes/origin/develop\n".into()),
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("workspace should succeed");

        assert_eq!(
            value,
            json!({
                "kind": "repo",
                "branch": "feat/demo",
                "oid": H1,
                "detached": false,
                "defaultBranch": "develop",
                "uncommitted": 6,
                "branchTemplate": "dev/{slug}",
                "defaultWorkspace": "worktree",
                "templateFailed": false,
            })
        );
    }

    #[test]
    fn workspace_handles_unborn_empty_bare_and_broken_repos() {
        let unborn = TestDir::new("ws-unborn");
        let profile = TestDir::new("ws-empty-profile");
        let rev = rev_parse_out(unborn.path());
        let unborn_val = workspace_with(
            unborn.path(),
            profile.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["status", "--porcelain=v2", ..] => {
                    Ok("# branch.oid (initial)\0# branch.head main\0".into())
                }
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("unborn repo returns empty");
        assert_eq!(unborn_val, json!({ "kind": "empty" }));

        let plain = TestDir::new("ws-plain");
        let plain_val = workspace_with(
            plain.path(),
            profile.path(),
            HOST_IS_WINDOWS,
            |_, _| Err(REQUEST_FAILED),
            always_safe,
        )
        .expect("non-git dir returns empty");
        assert_eq!(plain_val, json!({ "kind": "empty" }));

        let bare = TestDir::new("ws-bare");
        fs::write(bare.path().join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let bare_val = workspace_with(
            bare.path(),
            profile.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--is-inside-work-tree"] => Ok("false\n".into()),
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("bare repo returns empty");
        assert_eq!(bare_val, json!({ "kind": "empty" }));

        let broken = TestDir::new("ws-broken");
        fs::create_dir_all(broken.path().join(".git")).unwrap();
        assert_eq!(
            workspace_with(
                broken.path(),
                profile.path(),
                HOST_IS_WINDOWS,
                |_, _| Err(REQUEST_FAILED),
                always_safe
            ),
            Err(REQUEST_FAILED)
        );
    }

    #[test]
    fn workspace_handles_detached_head_missing_or_corrupt_profile_and_unsafe_text() {
        let repo = TestDir::new("ws-detached");
        let empty_profile = TestDir::new("ws-missing-proj");
        let rev = rev_parse_out(repo.path());
        let detached_status = format!("# branch.oid {H1}\0# branch.head (detached)\0");

        let detached = workspace_with(
            repo.path(),
            empty_profile.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["status", "--porcelain=v2", ..] => Ok(detached_status.clone()),
                ["config", "-z", "--list"] => Ok(String::new()),
                ["for-each-ref", "--format=%(refname)%00%(symref)", ..] => {
                    Ok("refs/heads/master\0\n".into())
                }
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("detached head succeeds");
        assert_eq!(
            detached,
            json!({
                "kind": "repo",
                "branch": null,
                "oid": H1,
                "detached": true,
                "defaultBranch": "master",
                "uncommitted": 0,
                "branchTemplate": DEFAULT_BRANCH_TEMPLATE,
                "defaultWorkspace": "inherit",
                "templateFailed": true,
            })
        );

        let bad_profile = TestDir::new("ws-bad-profile");
        bad_profile.write_json(
            &["state", "projects.json"],
            &json!({ "version": 2, "projects": [] }),
        );
        assert_eq!(
            workspace_with(
                repo.path(),
                bad_profile.path(),
                HOST_IS_WINDOWS,
                |_, args| match args {
                    ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                    ["status", "--porcelain=v2", ..] => Ok(detached_status.clone()),
                    ["config", "-z", "--list"] => Ok(String::new()),
                    ["for-each-ref", "--format=%(refname)%00%(symref)", ..] => Ok(String::new()),
                    _ => Err(REQUEST_FAILED),
                },
                always_safe,
            ),
            Err(REQUEST_FAILED)
        );

        let move_profile = TestDir::new("ws-move-profile");
        move_profile.write_json(&["state", "project-move-request.json"], &json!({}));
        assert_eq!(
            workspace_with(
                repo.path(),
                move_profile.path(),
                HOST_IS_WINDOWS,
                |_, args| match args {
                    ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                    ["status", "--porcelain=v2", ..] => Ok(detached_status.clone()),
                    ["config", "-z", "--list"] => Ok(String::new()),
                    ["for-each-ref", "--format=%(refname)%00%(symref)", ..] => Ok(String::new()),
                    _ => Err(REQUEST_FAILED),
                },
                always_safe,
            ),
            Err(OPERATION_RESTRICTED)
        );

        let status_main = format!("# branch.oid {H1}\0# branch.head main\0");
        assert_eq!(
            workspace_with(
                repo.path(),
                empty_profile.path(),
                HOST_IS_WINDOWS,
                |_, args| match args {
                    ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                    ["status", "--porcelain=v2", ..] => Ok(status_main.clone()),
                    _ => Err(REQUEST_FAILED),
                },
                |text| text != "main",
            ),
            Err(REQUEST_FAILED)
        );
    }

    #[test]
    fn workspace_dangling_remote_head_falls_back_and_empty_template_uses_default() {
        let repo = TestDir::new("ws-dangling");
        let profile = TestDir::new("ws-dangling-profile");
        profile.write_json(
            &["state", "projects.json"],
            &json!({
                "version": 1,
                "projects": [{
                    "path": repo.path().to_string_lossy(),
                    "name": "repo",
                    "addedAt": 1,
                    "lastOpenedAt": 2,
                    "worktree": { "branchTemplate": "", "defaultWorkspace": "local" }
                }]
            }),
        );
        let rev = rev_parse_out(repo.path());
        let status = format!("# branch.oid {H1}\0# branch.head main\0");
        let refs = "refs/remotes/upstream/HEAD\0refs/remotes/upstream/missing\nrefs/remotes/upstream/main\0\n";

        let ok = workspace_with(
            repo.path(),
            profile.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["status", "--porcelain=v2", ..] => Ok(status.clone()),
                ["config", "-z", "--list"] => {
                    Ok("remote.upstream.url\nhttps://example.com/u/r.git\0".into())
                }
                ["for-each-ref", "--format=%(refname)%00%(symref)", ..] => Ok(refs.into()),
                [
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/remotes/upstream/missing",
                ] => Ok(String::new()),
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("dangling remote HEAD should fall back");
        assert_eq!(ok["defaultBranch"], "main");
        assert_eq!(ok["branchTemplate"], DEFAULT_BRANCH_TEMPLATE);
        assert_eq!(ok["defaultWorkspace"], "local");
        assert_eq!(ok["templateFailed"], false);
    }

    #[test]
    fn branches_lists_local_remote_unborn_and_detached_and_skips_remote_head() {
        let repo = TestDir::new("br-normal");
        let rev = rev_parse_out(repo.path());
        let here_slash = repo.path().to_string_lossy().replace('\\', "/");
        let local_refs = format!(
            "refs/heads/main\0{H1}\01700000000\0{here_slash}\0\nrefs/heads/feat/one\0{H2}\0\0\0\n"
        );
        let remote_refs = format!(
            "refs/remotes/origin/HEAD\0{H1}\01700000000\0refs/remotes/origin/main\n\
             refs/remotes/origin/main\0{H1}\01700000000\0\n\
             refs/remotes/origin/feat\0{H2}\01700000050\0\n"
        );

        let value = branches_with(
            repo.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["symbolic-ref", "--quiet", "HEAD"] => Ok("refs/heads/main\n".into()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] => {
                    Ok(local_refs.clone())
                }
                ["for-each-ref", "--sort=-committerdate", _, "refs/remotes/"] => {
                    Ok(remote_refs.clone())
                }
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("branches should succeed");

        assert_eq!(
            value,
            json!({
                "branches": [
                    { "name": "main", "current": true, "oid": H1, "committedAt": 1700000000000_i64, "inWorktree": false },
                    { "name": "feat/one", "current": false, "oid": H2, "committedAt": null, "inWorktree": false },
                ],
                "remoteBranches": [
                    { "name": "origin/main", "oid": H1, "committedAt": 1700000000000_i64 },
                    { "name": "origin/feat", "oid": H2, "committedAt": 1700000050000_i64 },
                ],
                "omitted": 0,
            })
        );

        let unborn = branches_with(
            repo.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["symbolic-ref", "--quiet", "HEAD"] => Ok("refs/heads/main\n".into()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] => Ok(String::new()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/remotes/"] => Ok(String::new()),
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("unborn branches should succeed");
        assert_eq!(
            unborn,
            json!({
                "branches": [{ "name": "main", "current": true, "oid": null, "committedAt": null, "inWorktree": false }],
                "remoteBranches": [],
                "omitted": 0,
            })
        );

        let detached = branches_with(
            repo.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["symbolic-ref", "--quiet", "HEAD"] => Err(REQUEST_FAILED),
                ["rev-parse", "--verify", "--quiet", "HEAD"] => Ok(format!("{H1}\n")),
                ["rev-parse", "--abbrev-ref", "HEAD"] => Ok("HEAD\n".into()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] => {
                    Ok(local_refs.clone())
                }
                ["for-each-ref", "--sort=-committerdate", _, "refs/remotes/"] => Ok(String::new()),
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("detached branches should succeed");
        assert_eq!(detached["branches"][0]["current"], false);
        assert_eq!(detached["branches"][1]["current"], false);
    }

    #[test]
    fn branches_resolves_linked_worktree_actions_and_enforces_list_budget() {
        let repo = TestDir::new("br-wt");
        let other_wt = TestDir::new("br-other-wt");
        let profile = TestDir::new("br-wt-profile");
        profile.write_json(
            &["state", "sessions.json"],
            &json!({
                "version": 1,
                "sessions": [{
                    "id": "sess-1",
                    "projectPath": repo.path().to_string_lossy(),
                    "title": "Fix bug",
                    "parentId": null,
                    "origin": "user",
                    "scratch": false,
                    "archivedAt": null,
                    "updatedAt": 1000,
                    "prepared": false,
                    "worktree": {
                        "path": other_wt.path().to_string_lossy(),
                        "branch": "busy",
                        "state": "ready"
                    }
                }]
            }),
        );
        let rev = rev_parse_out(repo.path());
        let linked_refs = format!(
            "refs/heads/busy\0{H1}\01700000000\0{}\0\n",
            other_wt.path().to_string_lossy()
        );

        let linked = branches_with_redactor(
            repo.path(),
            Some(profile.path()),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["symbolic-ref", "--quiet", "HEAD"] => Ok("refs/heads/main\n".into()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] => {
                    Ok(linked_refs.clone())
                }
                ["for-each-ref", "--sort=-committerdate", _, "refs/remotes/"] => Ok(String::new()),
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
            Some(&|s| s.to_owned()),
        )
        .expect("linked worktree resolves natively");
        let busy = linked["branches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == "busy")
            .expect("busy branch");
        assert_eq!(busy["inWorktree"], true);
        assert_eq!(busy["worktreeAction"]["mode"], "actions");
        assert_eq!(busy["worktreeAction"]["openSessionId"], "sess-1");
        assert_eq!(busy["worktreeAction"]["openSessionTitle"], "Fix bug");
        assert_eq!(
            busy["worktreeAction"]["worktreePath"],
            other_wt.path().to_string_lossy().as_ref()
        );

        assert_eq!(
            branches_with(
                repo.path(),
                HOST_IS_WINDOWS,
                |_, _| Err(REQUEST_FAILED),
                always_safe
            ),
            Err(REQUEST_FAILED)
        );

        let mut many_local = String::new();
        for i in 0..6_000 {
            many_local.push_str(&format!("refs/heads/b-{i:04}\0{H1}\01700000000\0\0\n"));
        }
        let one_remote = format!("refs/remotes/origin/main\0{H1}\01700000000\0\n");
        let truncated = branches_with(
            repo.path(),
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["symbolic-ref", "--quiet", "HEAD"] => Ok("refs/heads/b-0000\n".into()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] => {
                    Ok(many_local.clone())
                }
                ["for-each-ref", "--sort=-committerdate", _, "refs/remotes/"] => {
                    Ok(one_remote.clone())
                }
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
        )
        .expect("budget truncation succeeds");

        let emitted_local = truncated["branches"].as_array().unwrap().len();
        let emitted_remote = truncated["remoteBranches"].as_array().unwrap().len();
        let omitted = truncated["omitted"].as_u64().unwrap() as usize;
        assert!(emitted_local > 0 && emitted_local < 6_000);
        assert_eq!(emitted_remote, 0);
        assert_eq!(emitted_local + emitted_remote + omitted, 6_001);
    }

    #[test]
    fn projects_matching_respects_windows_case_slashes_drive_and_folders() {
        let projects = json!({
            "version": 1,
            "projects": [{
                "path": r"C:\Work\Primary",
                "drivePath": r"Z:\Mapped",
                "name": "primary",
                "addedAt": 1,
                "lastOpenedAt": 2,
                "folders": [r"D:\Extra\Sub"],
                "worktree": { "branchTemplate": "team/{slug}", "defaultWorkspace": "worktree" }
            }]
        });

        for query in [
            r"\\?\c:\work\primary\",
            "C:/WORK/Primary",
            r"z:\mapped",
            r"d:\extra\sub\",
        ] {
            let prefs =
                parse_projects_for_prefs(&projects, &[path_key(query, true)], true).unwrap();
            assert_eq!(prefs.branch_template, "team/{slug}");
            assert_eq!(prefs.default_workspace, "worktree");
            assert!(!prefs.template_failed);
        }
    }

    #[test]
    fn workspace_multi_repo_and_redaction_cover_plain_root_and_secret_names() {
        let project = TestDir::new("ws-multi-root");
        let sub_a = project.path().join("app");
        let sub_b = project.path().join("lib");
        fs::create_dir_all(sub_a.join(".git")).unwrap();
        fs::create_dir_all(sub_b.join(".git")).unwrap();
        fs::write(sub_a.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(sub_b.join(".git/HEAD"), "ref: refs/heads/dev\n").unwrap();

        let profile = TestDir::new("ws-multi-profile");
        profile.write_json(
            &["state", "projects.json"],
            &json!({
                "version": 1,
                "projects": [{
                    "path": project.path().to_string_lossy(),
                    "name": "multi",
                    "addedAt": 1,
                    "lastOpenedAt": 2,
                    "worktree": {
                        "branchTemplate": "feat/{slug}",
                        "defaultWorkspace": "worktree",
                        "repositories": [sub_a.to_string_lossy()]
                    }
                }]
            }),
        );

        let value = workspace_with_redactor(
            project.path(),
            profile.path(),
            HOST_IS_WINDOWS,
            |dir, args| match args {
                ["status", "--porcelain=v2", "--branch", "-z", ..] => {
                    match dir.file_name().and_then(|s| s.to_str()) {
                        Some("app") => Ok(format!("# branch.oid {H1}\0# branch.head main\0")),
                        Some("lib") => Ok(format!("# branch.oid {H2}\0# branch.head dev\0")),
                        _ => Err(REQUEST_FAILED),
                    }
                }
                ["config", "-z", "--list"] => Ok(String::new()),
                _ => Err(REQUEST_FAILED),
            },
            always_safe,
            Some(&|text| text.replace("SECRET", "<redacted>")),
        )
        .expect("multi-repo plain root succeeds");

        assert_eq!(value["kind"], "repo");
        assert_eq!(value["multiRepo"], true);
        assert_eq!(value["plainRoot"], true);
        assert_eq!(
            value["defaultRepositories"],
            json!([sub_a.to_string_lossy()])
        );
        let candidates = value["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0]["name"], "app");
        assert_eq!(candidates[0]["branch"], "main");
        assert_eq!(candidates[0]["isCwd"], false);
        assert_eq!(candidates[1]["name"], "lib");
        assert_eq!(candidates[1]["branch"], "dev");

        // Redactor redacts secret-bearing branch and remote branch names.
        let repo = TestDir::new("ws-redact-branches");
        let rev = rev_parse_out(repo.path());
        let local_refs = format!("refs/heads/feat/SECRET\0{H1}\01700000000\0\0\n");
        let remote_refs = format!("refs/remotes/origin/SECRET\0{H1}\01700000000\0\n");
        let redacted = branches_with_redactor(
            repo.path(),
            None,
            HOST_IS_WINDOWS,
            |_, args| match args {
                ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                ["symbolic-ref", "--quiet", "HEAD"] => Ok("refs/heads/feat/SECRET\n".into()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] => {
                    Ok(local_refs.clone())
                }
                ["for-each-ref", "--sort=-committerdate", _, "refs/remotes/"] => {
                    Ok(remote_refs.clone())
                }
                _ => Err(REQUEST_FAILED),
            },
            |s| !s.contains("SECRET"),
            Some(&|s| s.replace("SECRET", "<redacted>")),
        )
        .expect("workspaceBranches redacts secret branch names");
        assert_eq!(redacted["branches"][0]["name"], "feat/<redacted>");
        assert_eq!(redacted["remoteBranches"][0]["name"], "origin/<redacted>");
    }
}
