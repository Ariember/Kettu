//! Read-only native desktop implementation of single-repository `workspace` and
//! `workspaceBranches` Git actions.
//!
//! Mirrors `workspaceStatus` and `workspaceBranches` in `native/desktop/preview/live-git.ts`
//! for a single authorized local project root, running synchronously on a dedicated non-UI
//! host thread. Multi-root projects, linked worktree branch actions, mutations, unsafe text,
//! pending profile moves, and ambiguous or failing Git states return `Err("needs_host")` so
//! the caller delegates to the Node.js host service instead of guessing.

use std::collections::HashSet;
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::git::parse_status_snapshot;

const NEEDS_HOST: &str = "needs_host";
pub(super) const DEFAULT_BRANCH_TEMPLATE: &str = "kettu/{slug}";
const FINGERPRINT_FILES: usize = 1_000;
const LIST_BUDGET: isize = 512 * 1024;

const HEADS_PREFIX: &str = "refs/heads/";
const REMOTES_PREFIX: &str = "refs/remotes/";

const PROJECTS_VERSION: u64 = 1;
const MAX_PROJECTS: usize = 4_096;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_BRANCH_TEMPLATE_U16: usize = 200;
const MAX_PATH_U16: usize = 32_768;
const MAX_GIT_ANCESTOR_DEPTH: usize = 64;

const HOST_IS_WINDOWS: bool = cfg!(windows);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Returns the wire `DATA` for the single-repository `workspace` action.
///
/// Supports non-Git folders and unborn Git repositories (`{ "kind": "empty" }`), reads
/// actual per-project worktree preferences from `<profile>/state/projects.json` when present,
/// and delegates errors, ambiguity, pending moves, or unsafe text via `Err("needs_host")`.
pub fn workspace(root: &Path, profile: &Path) -> Result<Value, &'static str> {
    workspace_with(root, profile, HOST_IS_WINDOWS, super::run, super::safe_text)
}

/// Returns the wire `DATA` for the single-repository `workspaceBranches` action.
///
/// Supports normal, detached-HEAD, and unborn Git repositories. Delegates via
/// `Err("needs_host")` for non-Git folders, any branch checked out in another linked
/// worktree (so the host can resolve `worktreeAction` against sessions), or failed checks.
pub fn branches(root: &Path) -> Result<Value, &'static str> {
    branches_with(root, HOST_IS_WINDOWS, super::run, super::safe_text)
}

struct WorktreePrefs {
    branch_template: String,
    default_workspace: &'static str,
    template_failed: bool,
}

struct LocalBranch {
    name: String,
    current: bool,
    oid: Option<String>,
    committed_at: Option<i64>,
}

struct RemoteBranch {
    name: String,
    oid: String,
    committed_at: Option<i64>,
}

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
    let Some(toplevel) = probe_repo_toplevel(root, &run)? else {
        return Ok(json!({ "kind": "empty" }));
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
        return Err(NEEDS_HOST);
    }

    let snapshot = parse_status_snapshot(&status_out, Some(FINGERPRINT_FILES));
    let parsed = &snapshot.status;
    let Some(oid) = parsed.oid.as_deref() else {
        return Ok(json!({ "kind": "empty" }));
    };
    if !is_valid_oid(oid) || parsed.branch.as_deref().is_some_and(|b| !safe(b)) {
        return Err(NEEDS_HOST);
    }

    let untracked = if snapshot.folders.is_empty() {
        u64::from(parsed.untracked)
    } else {
        // `git status` is repo-wide while `ls-files` is scoped to cwd; delegate subdirs.
        if canonical_key(root, is_windows)? != canonical_key(Path::new(&toplevel), is_windows)? {
            return Err(NEEDS_HOST);
        }
        let listed = run(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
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
    if remote
        .as_deref()
        .is_some_and(|r| !is_safe_remote_name(r) || !safe(r))
    {
        return Err(NEEDS_HOST);
    }

    let base_ref = resolve_base_ref(root, remote.as_deref(), &run)?;
    let default_branch = base_ref
        .as_deref()
        .map(|base| branch_of_ref(base, remote.as_deref()))
        .filter(|name| !name.is_empty());
    if default_branch.is_some_and(|name| !safe(name)) {
        return Err(NEEDS_HOST);
    }

    let prefs = load_worktree_prefs(root, profile, is_windows)?;
    if !safe(&prefs.branch_template) {
        return Err(NEEDS_HOST);
    }

    Ok(json!({
        "kind": "repo",
        "branch": parsed.branch,
        "oid": oid,
        "detached": parsed.detached,
        "defaultBranch": default_branch,
        "uncommitted": uncommitted,
        "branchTemplate": prefs.branch_template,
        "defaultWorkspace": prefs.default_workspace,
        "templateFailed": prefs.template_failed,
    }))
}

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
    let toplevel = resolve_repo_toplevel(root, &run)?;
    let here_key = canonical_key(Path::new(&toplevel), is_windows)?;
    let current = read_current_branch(root, &run)?;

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

    let mut budget = LIST_BUDGET;
    let mut out_branches = Vec::new();
    for b in &local {
        budget = budget.saturating_sub(b.name.encode_utf16().count().saturating_add(96) as isize);
        if budget < 0 {
            break;
        }
        if !safe(&b.name) {
            return Err(NEEDS_HOST);
        }
        out_branches.push(json!({
            "name": b.name,
            "current": b.current,
            "oid": b.oid,
            "committedAt": b.committed_at,
            "inWorktree": false,
        }));
    }

    let mut out_remote = Vec::new();
    for b in &remote {
        budget = budget.saturating_sub(b.name.encode_utf16().count().saturating_add(96) as isize);
        if budget < 0 {
            break;
        }
        if !safe(&b.name) {
            return Err(NEEDS_HOST);
        }
        out_remote.push(json!({
            "name": b.name,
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
        return Err(NEEDS_HOST);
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
    Err(NEEDS_HOST)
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
        return Err(NEEDS_HOST);
    }
    let abbrev = run(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if abbrev.trim() == "HEAD" {
        Ok(None)
    } else {
        Err(NEEDS_HOST)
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
                Err(NEEDS_HOST)
            } else {
                Ok(out)
            };
        }
        let oid_raw = parts.next().ok_or(NEEDS_HOST)?;
        let time_raw = parts.next().ok_or(NEEDS_HOST)?;
        let worktree_raw = parts.next().ok_or(NEEDS_HOST)?;

        let name = refname
            .strip_prefix(HEADS_PREFIX)
            .filter(|n| !n.is_empty())
            .ok_or(NEEDS_HOST)?;
        let oid = if oid_raw.is_empty() {
            None
        } else if is_valid_oid(oid_raw) {
            Some(oid_raw.to_owned())
        } else {
            return Err(NEEDS_HOST);
        };

        if !worktree_raw.is_empty()
            && (!is_absolute_path(worktree_raw, is_windows)
                || canonical_key(Path::new(worktree_raw), is_windows)? != here_key)
        {
            // Delegate linked worktrees so the host can resolve session `worktreeAction`.
            return Err(NEEDS_HOST);
        }

        out.push(LocalBranch {
            name: name.to_owned(),
            current: current == Some(name),
            oid,
            committed_at: parse_unix_ms(time_raw),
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
        let refname = parts.next().ok_or(NEEDS_HOST)?;
        let oid = parts.next().ok_or(NEEDS_HOST)?;
        let time = parts.next().ok_or(NEEDS_HOST)?;
        let symref = parts.next().ok_or(NEEDS_HOST)?;
        if parts.next().is_some() {
            return Err(NEEDS_HOST);
        }
        if !refname.starts_with(REMOTES_PREFIX) || !symref.is_empty() {
            continue;
        }
        let name = &refname[REMOTES_PREFIX.len()..];
        if name.is_empty() || !is_valid_oid(oid) {
            return Err(NEEDS_HOST);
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
            return Err(NEEDS_HOST);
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
    let raw_root = root.to_str().ok_or(NEEDS_HOST)?;
    if raw_root.is_empty() || raw_root.chars().any(char::is_control) {
        return Err(NEEDS_HOST);
    }
    let not_found = || WorktreePrefs {
        branch_template: DEFAULT_BRANCH_TEMPLATE.to_owned(),
        default_workspace: "inherit",
        template_failed: true,
    };

    let Some(profile_meta) = safe_symlink_meta(profile)? else {
        return Ok(not_found());
    };
    if !profile_meta.is_dir() {
        return Err(NEEDS_HOST);
    }
    let state_dir = profile.join("state");
    let Some(state_meta) = safe_symlink_meta(&state_dir)? else {
        return Ok(not_found());
    };
    if !state_meta.is_dir() {
        return Err(NEEDS_HOST);
    }
    if safe_symlink_meta(&state_dir.join("project-move"))?.is_some()
        || safe_symlink_meta(&state_dir.join("project-move-request.json"))?.is_some()
    {
        return Err(NEEDS_HOST);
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
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(PROJECTS_VERSION) {
        return Err(NEEDS_HOST);
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    if list.len() > MAX_PROJECTS {
        return Err(NEEDS_HOST);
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
        let rec = item.as_object().ok_or(NEEDS_HOST)?;
        let path_str = rec.get("path").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
        rec.get("name").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
        if !valid_time(rec.get("addedAt"))
            || !valid_time(rec.get("lastOpenedAt"))
            || path_str.is_empty()
            || path_str.encode_utf16().count() > MAX_PATH_U16
            || path_str.chars().any(char::is_control)
            || !is_absolute_path(path_str, is_windows)
        {
            return Err(NEEDS_HOST);
        }

        let key = path_key(path_str, is_windows);
        if !seen_keys.insert(key.clone()) {
            return Err(NEEDS_HOST);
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

    Ok(WorktreePrefs {
        branch_template,
        default_workspace,
        template_failed: false,
    })
}

pub(super) fn safe_symlink_meta(path: &Path) -> Result<Option<Metadata>, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_symlink_or_reparse(&meta) => Err(NEEDS_HOST),
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(NEEDS_HOST),
    }
}

pub(super) fn read_safe_json(path: &Path, max_bytes: usize) -> Result<Option<Value>, &'static str> {
    let Some(meta) = safe_symlink_meta(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err(NEEDS_HOST);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| NEEDS_HOST)?;
    let opened = file.metadata().map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&opened) || !opened.is_file() {
        return Err(NEEDS_HOST);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.dev() != meta.dev() || opened.ino() != meta.ino() {
            return Err(NEEDS_HOST);
        }
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| NEEDS_HOST)?;
    if buf.len() > max_bytes {
        return Err(NEEDS_HOST);
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|_| NEEDS_HOST)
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
    let raw = path.to_str().ok_or(NEEDS_HOST)?;
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(NEEDS_HOST);
    }
    match fs::canonicalize(path) {
        Ok(canon) => Ok(path_key(canon.to_str().ok_or(NEEDS_HOST)?, is_windows)),
        Err(_) => Ok(path_key(raw, is_windows)),
    }
}

fn strip_windows_prefix(value: &str) -> String {
    let slashed = value.replace('/', "\\");
    if slashed.len() >= 8 && slashed[..8].eq_ignore_ascii_case(r"\\?\UNC\") {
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
                _ => Err(NEEDS_HOST),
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
                _ => Err(NEEDS_HOST),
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
            |_, _| Err(NEEDS_HOST),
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
                _ => Err(NEEDS_HOST),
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
                |_, _| Err(NEEDS_HOST),
                always_safe
            ),
            Err(NEEDS_HOST)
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
                _ => Err(NEEDS_HOST),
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
                    _ => Err(NEEDS_HOST),
                },
                always_safe,
            ),
            Err(NEEDS_HOST)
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
                    _ => Err(NEEDS_HOST),
                },
                always_safe,
            ),
            Err(NEEDS_HOST)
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
                    _ => Err(NEEDS_HOST),
                },
                |text| text != "main",
            ),
            Err(NEEDS_HOST)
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
                _ => Err(NEEDS_HOST),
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
                _ => Err(NEEDS_HOST),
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
                _ => Err(NEEDS_HOST),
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
                ["symbolic-ref", "--quiet", "HEAD"] => Err(NEEDS_HOST),
                ["rev-parse", "--verify", "--quiet", "HEAD"] => Ok(format!("{H1}\n")),
                ["rev-parse", "--abbrev-ref", "HEAD"] => Ok("HEAD\n".into()),
                ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] => {
                    Ok(local_refs.clone())
                }
                ["for-each-ref", "--sort=-committerdate", _, "refs/remotes/"] => Ok(String::new()),
                _ => Err(NEEDS_HOST),
            },
            always_safe,
        )
        .expect("detached branches should succeed");
        assert_eq!(detached["branches"][0]["current"], false);
        assert_eq!(detached["branches"][1]["current"], false);
    }

    #[test]
    fn branches_delegates_linked_worktrees_non_repos_and_enforces_list_budget() {
        let repo = TestDir::new("br-wt");
        let other_wt = TestDir::new("br-other-wt");
        let rev = rev_parse_out(repo.path());
        let linked_refs = format!(
            "refs/heads/busy\0{H1}\01700000000\0{}\0\n",
            other_wt.path().to_string_lossy()
        );

        assert_eq!(
            branches_with(
                repo.path(),
                HOST_IS_WINDOWS,
                |_, args| match args {
                    ["rev-parse", "--show-toplevel", ..] => Ok(rev.clone()),
                    ["symbolic-ref", "--quiet", "HEAD"] => Ok("refs/heads/main\n".into()),
                    ["for-each-ref", "--sort=-committerdate", _, "refs/heads/"] =>
                        Ok(linked_refs.clone()),
                    _ => Err(NEEDS_HOST),
                },
                always_safe,
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(
            branches_with(
                repo.path(),
                HOST_IS_WINDOWS,
                |_, _| Err(NEEDS_HOST),
                always_safe
            ),
            Err(NEEDS_HOST)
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
                _ => Err(NEEDS_HOST),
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
}
