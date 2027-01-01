//! Native desktop read-only implementation of standard single-repository Git `status`.
//!
//! Mirrors the wire payload of `native/desktop/preview/live-git.ts` (`status` action) backed by
//! `src/agent-host/git/status.ts` and `src/agent-host/git/details.ts`. Runs synchronously on a
//! dedicated non-UI host thread.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

const OPERATION_RESTRICTED: &str = "operation_restricted";
const PROJECT_UNAVAILABLE: &str = "project_unavailable";
const REQUEST_FAILED: &str = "request_failed";

const GIT_CHANGES_LIMIT: usize = 500;
const GIT_STATUS_COMMIT_LIMIT: usize = 20;
const UNPUSHED_LIMIT: usize = 1_000;
const FINGERPRINT_FILES: usize = 1_000;
const LIST_BUDGET: isize = 512 * 1024;
const UNTRACKED_LINE_COUNT_LIMIT: usize = GIT_CHANGES_LIMIT;
const UNTRACKED_LINE_COUNT_MAX_BYTES: u64 = 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8_000;
const MAX_ANCESTOR_STEPS: usize = 128;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

const GIT_ENV_OVERRIDES: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct BranchCounts {
    name: String,
    ahead: u64,
    behind: u64,
}

impl BranchCounts {
    fn to_json(&self) -> Value {
        json!({ "name": self.name, "ahead": self.ahead, "behind": self.behind })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PushTarget {
    Remote {
        remote: String,
        branch: String,
        set_upstream: bool,
    },
    OtherName {
        upstream: String,
    },
    NoRemote,
    UnknownRemote,
    LocalUpstream,
}

impl PushTarget {
    fn to_json(
        &self,
        safe: &dyn Fn(&str) -> bool,
        redact: Option<&dyn Fn(&str) -> String>,
    ) -> Result<Value, &'static str> {
        match self {
            Self::Remote {
                remote,
                branch,
                set_upstream,
            } => {
                if remote.is_empty() || branch.is_empty() {
                    return Err(REQUEST_FAILED);
                }
                if let Some(redact) = redact {
                    if !has_no_unsafe_control(remote) || !has_no_unsafe_control(branch) {
                        return Err(REQUEST_FAILED);
                    }
                    let shown_remote = redact(remote);
                    let shown_branch = redact(branch);
                    let allowed = shown_remote == *remote
                        && shown_branch == *branch
                        && !shown_remote.is_empty()
                        && !shown_branch.is_empty();
                    Ok(json!({
                        "kind": "remote",
                        "remote": shown_remote,
                        "branch": shown_branch,
                        "setUpstream": set_upstream,
                        "allowed": allowed,
                    }))
                } else {
                    if !safe(remote) || !safe(branch) {
                        return Err(REQUEST_FAILED);
                    }
                    Ok(json!({
                        "kind": "remote",
                        "remote": remote,
                        "branch": branch,
                        "setUpstream": set_upstream,
                        "allowed": true,
                    }))
                }
            }
            Self::OtherName { upstream } => {
                if let Some(redact) = redact {
                    if !has_no_unsafe_control(upstream) {
                        return Err(REQUEST_FAILED);
                    }
                    Ok(json!({ "kind": "otherName", "upstream": redact(upstream) }))
                } else {
                    if !safe(upstream) {
                        return Err(REQUEST_FAILED);
                    }
                    Ok(json!({ "kind": "otherName", "upstream": upstream }))
                }
            }
            Self::NoRemote => Ok(json!({ "kind": "noRemote" })),
            Self::UnknownRemote => Ok(json!({ "kind": "unknownRemote" })),
            Self::LocalUpstream => Ok(json!({ "kind": "localUpstream" })),
        }
    }
}

fn has_no_unsafe_control(text: &str) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn display_text(
    text: &str,
    safe: &dyn Fn(&str) -> bool,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<String, &'static str> {
    if let Some(redact) = redact {
        if !has_no_unsafe_control(text) {
            return Err(REQUEST_FAILED);
        }
        Ok(redact(text))
    } else if safe(text) {
        Ok(text.to_owned())
    } else {
        Err(REQUEST_FAILED)
    }
}

struct RepoPaths {
    root: PathBuf,
    canon_root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    workspace_prefix: Option<String>,
}

/// Computes the wire `DATA` payload for a standard local single-repository Git `status` request.
///
/// Returns `{ "kind": "empty" }` when `root` is verified outside any Git repository,
/// `{ "kind": "repo", ... }` for a standard repository or subfolder, or a domain error code
/// when Git fails or repository safety checks reject the workspace.
pub fn status(root: &Path) -> Result<Value, &'static str> {
    snapshot(root).map(|(data, _)| data)
}

// A remote name alone does not identify a destination. Keep only a digest of
// the effective routing configuration, never the credential-bearing URLs.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RemoteConfig([u8; 32]);

impl RemoteConfig {
    fn from_entries(config: &[(&str, &str)]) -> Self {
        let mut digest = Sha256::new();
        for (key, value) in config {
            digest.update(key.as_bytes());
            digest.update([0]);
            digest.update(value.as_bytes());
            digest.update([0]);
        }
        Self(digest.finalize().into())
    }

    pub(super) fn verify(&self, root: &Path) -> Result<(), &'static str> {
        let output = super::run(root, &["config", "-z", "--list"])?;
        if *self != Self::from_entries(&parse_filtered_config(&output)) {
            return Err(super::RESTRICTED);
        }
        Ok(())
    }
}

pub(super) fn snapshot(root: &Path) -> Result<(Value, RemoteConfig), &'static str> {
    snapshot_with_root(root).map(|(data, config, ..)| (data, config))
}

pub(super) fn snapshot_with_root(
    root: &Path,
) -> Result<(Value, RemoteConfig, PathBuf, String), &'static str> {
    if GIT_ENV_OVERRIDES
        .iter()
        .any(|k| std::env::var_os(k).is_some())
    {
        return Err(OPERATION_RESTRICTED);
    }
    status_with_redactor(
        root,
        &mut |dir: &Path, args: &[&str]| super::run(dir, args),
        &|text: &str| super::safe_text(text),
        Some(&|text: &str| super::redact(text)),
    )
}

#[cfg(test)]
fn status_with<F>(
    root: &Path,
    run_git: &mut F,
    safe: &dyn Fn(&str) -> bool,
) -> Result<(Value, RemoteConfig), &'static str>
where
    F: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
{
    status_with_redactor(root, run_git, safe, None).map(|(data, cfg, ..)| (data, cfg))
}

fn status_with_redactor<F>(
    root: &Path,
    run_git: &mut F,
    safe: &dyn Fn(&str) -> bool,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<(Value, RemoteConfig, PathBuf, String), &'static str>
where
    F: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
{
    let root_str = root.to_str().ok_or(OPERATION_RESTRICTED)?;
    if root_str.is_empty()
        || root_str.contains('\0')
        || !root.is_absolute()
        || root_str.starts_with(r"\\")
    {
        return Err(OPERATION_RESTRICTED);
    }
    if !fs::metadata(root).is_ok_and(|m| m.is_dir()) {
        return Err(PROJECT_UNAVAILABLE);
    }
    let canon_root = fs::canonicalize(root).map_err(|_| PROJECT_UNAVAILABLE)?;

    let Some(repo) = resolve_repo(root, root_str, &canon_root, run_git, safe)? else {
        return Ok((
            json!({ "kind": "empty" }),
            RemoteConfig::default(),
            root.to_path_buf(),
            String::new(),
        ));
    };

    let porcelain = run_git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let snap = crate::git::parse_status_snapshot(&porcelain, Some(FINGERPRINT_FILES));
    let oid = snap.status.oid;
    if oid.as_deref().is_some_and(|v| !is_oid(v)) {
        return Err(REQUEST_FAILED);
    }
    let unborn = oid.is_none();
    let branch = snap.status.branch;
    let shown_branch = branch
        .as_deref()
        .map(|v| display_text(v, safe, redact))
        .transpose()?;
    let (detached, staged, unstaged, untracked, conflicted) = (
        snap.status.detached,
        snap.status.staged,
        snap.status.unstaged,
        snap.status.untracked,
        snap.status.conflicted,
    );
    let untracked_exact = snap.folders.is_empty();
    let has_tracked_changes = staged.saturating_add(unstaged).saturating_add(conflicted) > 0;

    let config_raw = run_git(root, &["config", "-z", "--list"])?;
    let config = parse_filtered_config(&config_raw);

    let known_gitlab = super::pr::remote::collect_known_gitlab_hosts(Some(&repo.common_dir));
    let remote_info = pick_remote(&config, branch.as_deref());
    let remote_json = match remote_info {
        Some((name, url)) => build_remote_json(name, url, &known_gitlab, safe, redact)?,
        None => Value::Null,
    };

    let mut push = if !unborn && let Some(ref br) = branch {
        Some(resolve_push_target(&config, br, false))
    } else {
        None
    };
    let mut upstream = match (snap.status.upstream.as_deref(), snap.status.ahead) {
        (Some(name), Some(ahead)) => {
            if ahead < 0 || snap.status.behind < 0 {
                return Err(REQUEST_FAILED);
            }
            Some(BranchCounts {
                name: name.to_owned(),
                ahead: ahead as u64,
                behind: snap.status.behind as u64,
            })
        }
        _ => None,
    };
    let mut upstream_ref = upstream.as_ref().map(|u| u.name.clone());

    let inferred_target = match (
        oid.as_deref(),
        snap.status.upstream.as_deref(),
        branch.as_deref(),
        push.as_ref(),
    ) {
        (
            Some(head_oid),
            None,
            Some(br),
            Some(PushTarget::Remote {
                remote,
                branch: push_branch,
                set_upstream: true,
            }),
        ) => Some((head_oid, br, remote.clone(), push_branch.clone())),
        _ => None,
    };
    if let Some((head_oid, br, push_remote, push_branch)) = inferred_target
        && let Some((inferred_oid, inferred)) =
            read_remote_branch_upstream(root, run_git, &push_remote, &push_branch, head_oid)?
    {
        upstream = Some(inferred);
        upstream_ref = Some(inferred_oid);
        push = Some(resolve_push_target(&config, br, true));
    }

    let shown_upstream = upstream
        .as_ref()
        .map(|u| -> Result<_, &'static str> {
            Ok(BranchCounts {
                name: display_text(&u.name, safe, redact)?,
                ahead: u.ahead,
                behind: u.behind,
            })
        })
        .transpose()?;
    let push_json = match push.as_ref() {
        Some(target) => target.to_json(safe, redact)?,
        None => Value::Null,
    };

    let operation = read_operation(&repo.git_dir, oid.as_deref())?;
    let last_fetched_at = read_last_fetched_at(&repo.git_dir, &repo.common_dir);

    let (default_branch, base, commits) = if unborn {
        (None, None, Vec::new())
    } else {
        let remote_name = remote_info.map(|(name, _)| name);
        let base_ref = resolve_base_ref(root, run_git, remote_name)?;
        let raw_default_branch = base_ref.as_deref().map(|r| {
            remote_name
                .and_then(|name| r.strip_prefix(name)?.strip_prefix('/'))
                .unwrap_or(r)
                .to_owned()
        });
        let default_branch = raw_default_branch
            .as_deref()
            .map(|db| display_text(db, safe, redact))
            .transpose()?;
        let on_base = base_ref.is_some()
            && branch.is_some()
            && branch.as_deref() == raw_default_branch.as_deref();
        let compared_base = if on_base { None } else { base_ref.as_deref() };
        let base = match compared_base {
            Some(bref) => {
                if bref.starts_with('-') {
                    return Err(REQUEST_FAILED);
                }
                let shown_bref = display_text(bref, safe, redact)?;
                let range = format!("{bref}...HEAD");
                let out = run_git(root, &["rev-list", "--left-right", "--count", &range, "--"])?;
                let (behind, ahead) = parse_left_right_count(&out)?;
                Some(BranchCounts {
                    name: shown_bref,
                    ahead,
                    behind,
                })
            }
            None => None,
        };
        let commits = read_commits(
            root,
            run_git,
            compared_base,
            upstream.as_ref(),
            upstream_ref.as_deref(),
            safe,
            redact,
        )?;
        (default_branch, base, commits)
    };

    let (mut total_insertions, total_deletions) = if unborn && staged > 0 {
        parse_shortstat(&run_git(
            root,
            &["diff", "--shortstat", "--no-ext-diff", "--cached", "--"],
        )?)
    } else if !unborn && has_tracked_changes {
        parse_shortstat(&run_git(
            root,
            &["diff", "--shortstat", "--no-ext-diff", "HEAD", "--"],
        )?)
    } else {
        (0, 0)
    };

    let initial_numstat = if !unborn && has_tracked_changes {
        Some(run_git(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "-z",
                "-M",
                "--numstat",
                "HEAD",
                "--",
            ],
        )?)
    } else {
        None
    };
    let mut changes = crate::git::parse_changes_snapshot(
        &porcelain,
        Some(GIT_CHANGES_LIMIT),
        initial_numstat.as_deref(),
    );
    if unborn
        && changes
            .files
            .iter()
            .any(|f| f.status != "untracked" && f.status != "conflicted")
    {
        let staged_numstat = run_git(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "-z",
                "-M",
                "--numstat",
                "--cached",
                "--",
            ],
        )?;
        changes = crate::git::parse_changes_snapshot(
            &porcelain,
            Some(GIT_CHANGES_LIMIT),
            Some(&staged_numstat),
        );
    }

    {
        let submodules: HashSet<&str> = changes.submodules.iter().map(String::as_str).collect();
        if let Some(eligible) = collect_untracked_within_budget(&porcelain, &submodules) {
            let counts = count_untracked_file_lines(&repo.canon_root, &eligible);
            if untracked_exact {
                for count in counts.values().flatten() {
                    total_insertions = total_insertions.saturating_add(*count);
                }
            }
            for file in &mut changes.files {
                if file.status == "untracked"
                    && !submodules.contains(file.path.as_str())
                    && let Some(Some(lines)) = counts.get(file.path.as_str())
                {
                    file.insertions = Some(*lines);
                    file.deletions = Some(0);
                }
            }
        }
    }

    let mut wire_files = Vec::new();
    let mut budget = LIST_BUDGET;
    for file in changes.files {
        if !valid_path_structural(&file.path)
            || file
                .old_path
                .as_deref()
                .is_some_and(|old| !valid_path_structural(old))
        {
            continue;
        }
        if !safe(&file.path) || file.old_path.as_deref().is_some_and(|old| !safe(old)) {
            return Err(REQUEST_FAILED);
        }
        budget -=
            (utf16_len(&file.path) + file.old_path.as_deref().map_or(0, utf16_len) + 100) as isize;
        if budget < 0 {
            break;
        }
        wire_files.push(json!({
            "path": file.path,
            "oldPath": file.old_path,
            "status": file.status,
            "insertions": file.insertions,
            "deletions": file.deletions,
        }));
    }
    let omitted = (snap.changed_count as usize).saturating_sub(wire_files.len());

    let data = json!({
        "kind": "repo",
        "workspacePrefix": repo.workspace_prefix,
        "branch": shown_branch,
        "defaultBranch": default_branch,
        "oid": oid,
        "detached": detached,
        "upstream": shown_upstream.as_ref().map(BranchCounts::to_json),
        "base": base.as_ref().map(BranchCounts::to_json),
        "remote": remote_json,
        "push": push_json,
        "lastFetchedAt": last_fetched_at,
        "operation": operation,
        "conflicts": conflicted,
        "tracked": u64::from(staged) + u64::from(unstaged),
        "untracked": untracked,
        "insertions": total_insertions,
        "deletions": total_deletions,
        "commits": commits,
        "files": wire_files,
        "omitted": omitted,
    });
    // Windows canonical paths use the verbatim prefix. Keep the original
    // verified Git path for later commands and revalidate its identity on use.
    Ok((
        data,
        RemoteConfig::from_entries(&config),
        repo.root,
        porcelain,
    ))
}

fn resolve_repo<F>(
    root: &Path,
    root_str: &str,
    canon_root: &Path,
    run_git: &mut F,
    safe: &dyn Fn(&str) -> bool,
) -> Result<Option<RepoPaths>, &'static str>
where
    F: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
{
    let rev_out = match run_git(
        root,
        &[
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
    ) {
        Ok(out) => out,
        Err(_) => {
            // Confirm git works and no ancestor has a .git or bare repo marker.
            run_git(root, &["--version"])?;
            ensure_no_git_markers(root)?;
            ensure_no_git_markers(canon_root)?;
            return Ok(None);
        }
    };

    let trimmed = rev_out.strip_suffix('\n').unwrap_or(&rev_out);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    let mut lines = trimmed
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l));
    let (Some(repo_raw), Some(git_raw), Some(common_raw), None) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return Err(REQUEST_FAILED);
    };
    if repo_raw.is_empty() || git_raw.is_empty() || common_raw.is_empty() {
        return Err(REQUEST_FAILED);
    }

    let repo_path = PathBuf::from(repo_raw);
    let git_dir = PathBuf::from(git_raw);
    let common_dir = if Path::new(common_raw).is_absolute() {
        PathBuf::from(common_raw)
    } else {
        root.join(common_raw)
    };
    if !repo_path.is_absolute()
        || !git_dir.is_absolute()
        || !fs::metadata(&git_dir).is_ok_and(|m| m.is_dir())
        || !fs::metadata(&common_dir).is_ok_and(|m| m.is_dir())
    {
        return Err(REQUEST_FAILED);
    }
    let canon_repo = fs::canonicalize(&repo_path).map_err(|_| REQUEST_FAILED)?;
    let norm_repo = normalize_fs_path(repo_raw);
    let norm_root = normalize_fs_path(root_str);
    if norm_repo.is_empty() || norm_root.is_empty() {
        return Err(REQUEST_FAILED);
    }
    let is_win = |p: &str| {
        let b = p.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
    };
    let ignore_case = is_win(&norm_repo) || is_win(&norm_root);

    let same = if !ignore_case {
        norm_repo == norm_root
    } else if norm_repo.is_ascii() && norm_root.is_ascii() {
        norm_repo.eq_ignore_ascii_case(&norm_root)
    } else {
        norm_repo.to_lowercase() == norm_root.to_lowercase()
    };
    let workspace_prefix = if same {
        if canon_root != canon_repo {
            return Err(OPERATION_RESTRICTED);
        }
        None
    } else {
        let base = if norm_repo.ends_with('/') {
            norm_repo
        } else {
            format!("{norm_repo}/")
        };
        let rel = strip_fs_prefix(&norm_root, &base, ignore_case).ok_or(OPERATION_RESTRICTED)?;
        if rel.is_empty()
            || canon_root == canon_repo
            || !canon_root.starts_with(&canon_repo)
            || !valid_path_structural(rel)
            || !safe(rel)
        {
            return Err(OPERATION_RESTRICTED);
        }
        Some(rel.to_owned())
    };

    Ok(Some(RepoPaths {
        root: repo_path,
        canon_root: canon_repo,
        git_dir,
        common_dir,
        workspace_prefix,
    }))
}

fn ensure_no_git_markers(start: &Path) -> Result<(), &'static str> {
    let mut cur = Some(start);
    for _ in 0..MAX_ANCESTOR_STEPS {
        let Some(dir) = cur else {
            return Ok(());
        };
        match fs::symlink_metadata(dir.join(".git")) {
            Ok(_) => return Err(REQUEST_FAILED),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(REQUEST_FAILED),
        }
        if fs::symlink_metadata(dir.join("HEAD")).is_ok()
            && fs::symlink_metadata(dir.join("objects")).is_ok()
        {
            return Err(REQUEST_FAILED);
        }
        cur = dir.parent();
    }
    Err(REQUEST_FAILED)
}

fn normalize_fs_path(value: &str) -> String {
    let s = value.replace('\\', "/");
    let b = s.as_bytes();
    if b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2..].iter().all(|&c| c == b'/')
    {
        return format!("{}:/", b[0] as char);
    }
    if !b.is_empty() && b.iter().all(|&c| c == b'/') {
        return "/".to_owned();
    }
    s.trim_end_matches('/').to_owned()
}

fn strip_fs_prefix<'a>(path: &'a str, base: &str, ignore_case: bool) -> Option<&'a str> {
    if !ignore_case {
        return path.strip_prefix(base);
    }
    let mut chars = path.char_indices().peekable();
    for bch in base.chars() {
        let (_, pch) = chars.next()?;
        if !bch.to_lowercase().eq(pch.to_lowercase()) {
            return None;
        }
    }
    Some(match chars.peek() {
        Some(&(idx, _)) => &path[idx..],
        None => "",
    })
}

fn is_oid(s: &str) -> bool {
    (40..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn parse_filtered_config(output: &str) -> Vec<(&str, &str)> {
    let has_shape = |key: &str, prefix: &str, suffixes: &[&str]| {
        key.strip_prefix(prefix).is_some_and(|r| {
            suffixes
                .iter()
                .any(|s| r.strip_suffix(s).is_some_and(|m| !m.is_empty()))
        })
    };
    output
        .split('\0')
        .filter(|r| !r.is_empty())
        .map(|r| r.split_once('\n').unwrap_or((r, "")))
        .filter(|&(k, _)| {
            k == "remote.pushdefault"
                || k == "push.default"
                || has_shape(k, "remote.", &[".url", ".pushurl", ".gh-resolved"])
                || has_shape(k, "url.", &[".insteadof", ".pushinsteadof"])
                || has_shape(k, "branch.", &[".remote", ".merge", ".pushremote"])
        })
        .collect()
}

fn last_value<'a>(entries: &[(&'a str, &'a str)], target: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find_map(|&(k, v)| (k == target).then_some(v))
}

fn pick_remote<'a>(
    entries: &[(&'a str, &'a str)],
    branch: Option<&str>,
) -> Option<(&'a str, &'a str)> {
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    for &(key, value) in entries {
        if let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|s| s.strip_suffix(".url"))
            && !name.is_empty()
            && seen.insert(name)
        {
            urls.push((name, value));
        }
    }
    let branch_remote = branch.and_then(|b| last_value(entries, &format!("branch.{b}.remote")));
    let only = (urls.len() == 1).then(|| urls[0].0);
    [branch_remote, Some("origin"), only]
        .into_iter()
        .flatten()
        .find_map(|cand| urls.iter().copied().find(|&(n, _)| n == cand))
}

fn resolve_push_target(
    entries: &[(&str, &str)],
    branch: &str,
    remote_branch_exists: bool,
) -> PushTarget {
    let mut names = HashSet::new();
    let mut first_name = None;
    for &(key, _) in entries {
        if let Some(name) = key.strip_prefix("remote.").and_then(|r| {
            r.strip_suffix(".url")
                .or_else(|| r.strip_suffix(".pushurl"))
        }) && !name.is_empty()
            && names.insert(name)
            && first_name.is_none()
        {
            first_name = Some(name);
        }
    }

    let upstream_remote = last_value(entries, &format!("branch.{branch}.remote"));
    let merge = last_value(entries, &format!("branch.{branch}.merge"));
    let remote = last_value(entries, &format!("branch.{branch}.pushremote"))
        .or_else(|| last_value(entries, "remote.pushdefault"))
        .or(upstream_remote)
        .or_else(|| {
            if names.contains("origin") {
                Some("origin")
            } else if names.len() == 1 {
                first_name
            } else {
                None
            }
        });

    if remote == Some(".") {
        return PushTarget::LocalUpstream;
    }
    if names.is_empty() {
        return PushTarget::NoRemote;
    }
    let Some(remote) = remote.filter(|r| names.contains(r)) else {
        return PushTarget::UnknownRemote;
    };

    let upstream_branch = merge.and_then(|m| m.strip_prefix("refs/heads/"));
    if upstream_remote != Some(remote) || upstream_branch.is_none() {
        return PushTarget::Remote {
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            set_upstream: upstream_remote.is_none() && !remote_branch_exists,
        };
    }
    let upstream_branch = upstream_branch.unwrap();
    let mode = last_value(entries, "push.default").unwrap_or("simple");
    if mode == "upstream" || mode == "tracking" {
        return PushTarget::Remote {
            remote: remote.to_owned(),
            branch: upstream_branch.to_owned(),
            set_upstream: false,
        };
    }
    if upstream_branch == branch || mode == "current" {
        return PushTarget::Remote {
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            set_upstream: false,
        };
    }
    PushTarget::OtherName {
        upstream: format!("{remote}/{upstream_branch}"),
    }
}

fn build_remote_json(
    name: &str,
    url: &str,
    known_gitlab: &[super::pr::remote::KnownGitlabHost],
    safe: &dyn Fn(&str) -> bool,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, &'static str> {
    if name.is_empty() {
        return Err(REQUEST_FAILED);
    }
    let shown_name = display_text(name, safe, redact)?;
    if let Some((host, path, _scheme)) = split_remote_host_path(url) {
        let lower_host = host.to_ascii_lowercase();
        if matches!(
            lower_host.as_str(),
            "github.com" | "www.github.com" | "ssh.github.com"
        ) && let Some((owner, repo)) = parse_github_path(path)
        {
            let mut obj = serde_json::Map::new();
            obj.insert("name".into(), json!(shown_name));
            obj.insert("provider".into(), json!("github"));
            if safe(owner) && safe(repo) && is_github_login(owner) && is_repository_name(repo) {
                let web_url = format!("https://github.com/{owner}/{repo}");
                if safe(&web_url) {
                    obj.insert("webUrl".into(), json!(web_url));
                    obj.insert("github".into(), json!({ "owner": owner, "repo": repo }));
                }
            }
            return Ok(Value::Object(obj));
        }
    }

    if let Some(gl) = super::pr::remote::parse_gitlab_remote(url, known_gitlab) {
        let web_url = gl.web_url();
        let mut obj = serde_json::Map::new();
        obj.insert("name".into(), json!(shown_name));
        obj.insert("provider".into(), json!("gitlab"));
        if safe(&web_url) {
            obj.insert("webUrl".into(), json!(web_url));
        }
        return Ok(Value::Object(obj));
    }
    Ok(json!({ "name": shown_name, "provider": Value::Null }))
}

fn split_remote_host_path(url: &str) -> Option<(&str, &str, Option<&str>)> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let first = scheme.as_bytes().first()?;
        if !first.is_ascii_alphabetic()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        {
            return None;
        }
        let (authority, path) = rest
            .find('/')
            .map_or((rest, ""), |i| (&rest[..i], &rest[i..]));
        let without_user = authority.split_once('@').map_or(authority, |(_, h)| h);
        let host = match without_user.rfind(':') {
            Some(i) if without_user[i + 1..].bytes().all(|b| b.is_ascii_digit()) => {
                &without_user[..i]
            }
            _ => without_user,
        };
        return (!host.is_empty()).then_some((host, path, Some(scheme)));
    }
    let b = trimmed.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\') {
        return None;
    }
    let (before, after) = trimmed.split_once(':')?;
    if after.is_empty() || after.starts_with("//") || before.contains('/') || before.contains('\\')
    {
        return None;
    }
    let host = match before.split_once('@') {
        Some((user, h)) if !user.is_empty() && !h.is_empty() && !h.contains('@') => h,
        None if !before.is_empty() => before,
        _ => return None,
    };
    Some((host, after, None))
}

fn parse_github_path(path: &str) -> Option<(&str, &str)> {
    let s = path.strip_prefix('/').unwrap_or(path);
    let s = s.strip_suffix('/').unwrap_or(s);
    let (owner, raw_repo) = s.split_once('/')?;
    if raw_repo.contains('/') {
        return None;
    }
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
    let ok = |p: &str| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    (ok(owner) && ok(repo)).then_some((owner, repo))
}

fn is_github_login(s: &str) -> bool {
    let b = s.strip_suffix("[bot]").unwrap_or(s).as_bytes();
    (1..=100).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn is_repository_name(name: &str) -> bool {
    let b = name.as_bytes();
    name != "."
        && name != ".."
        && (1..=100).contains(&b.len())
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_' || b[0] == b'.')
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

fn read_remote_branch_upstream<F>(
    root: &Path,
    run_git: &mut F,
    remote: &str,
    branch: &str,
    head_oid: &str,
) -> Result<Option<(String, BranchCounts)>, &'static str>
where
    F: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
{
    if remote.is_empty()
        || remote.starts_with('-')
        || branch.is_empty()
        || branch == "HEAD"
        || branch.starts_with('-')
    {
        return Ok(None);
    }
    let target_ref = format!("refs/remotes/{remote}/{branch}");
    let out = run_git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(symref)",
            &target_ref,
        ],
    )?;
    let oid = out.split('\n').find_map(|raw| {
        let mut p = raw.strip_suffix('\r').unwrap_or(raw).split('\0');
        let (r, ty, oid, sym) = (
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
            p.next().unwrap_or(""),
        );
        (r == target_ref && ty == "commit" && sym.is_empty() && is_oid(oid)).then(|| oid.to_owned())
    });
    let Some(oid) = oid else {
        return Ok(None);
    };
    let name = format!("{remote}/{branch}");
    if oid == head_oid {
        return Ok(Some((
            oid,
            BranchCounts {
                name,
                ahead: 0,
                behind: 0,
            },
        )));
    }
    let range = format!("{oid}...HEAD");
    let (behind, ahead) = parse_left_right_count(&run_git(
        root,
        &["rev-list", "--left-right", "--count", &range, "--"],
    )?)?;
    Ok(Some((
        oid,
        BranchCounts {
            name,
            ahead,
            behind,
        },
    )))
}

fn resolve_base_ref<F>(
    root: &Path,
    run_git: &mut F,
    remote: Option<&str>,
) -> Result<Option<String>, &'static str>
where
    F: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
{
    let short_name = |r: &str| {
        r.strip_prefix("refs/heads/")
            .or_else(|| r.strip_prefix("refs/remotes/"))
            .unwrap_or(r)
            .to_owned()
    };
    let mut patterns = vec!["refs/heads/main".to_owned(), "refs/heads/master".to_owned()];
    let mut remote_head = None;
    if let Some(r) = remote {
        if r.is_empty() || r.starts_with('-') {
            return Err(REQUEST_FAILED);
        }
        let head = format!("refs/remotes/{r}/HEAD");
        patterns.extend([
            head.clone(),
            format!("refs/remotes/{r}/main"),
            format!("refs/remotes/{r}/master"),
        ]);
        remote_head = Some(head);
    }
    let mut args = vec!["for-each-ref", "--format=%(refname)%00%(symref)"];
    args.extend(patterns.iter().map(String::as_str));
    let out = run_git(root, &args)?;
    let mut refs = HashSet::new();
    let mut default_ref = None;
    for raw in out.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let (refname, symref) = line.split_once('\0').unwrap_or((line, ""));
        if refname.is_empty() {
            continue;
        }
        refs.insert(refname.to_owned());
        if remote_head.as_deref() == Some(refname) && !symref.is_empty() {
            default_ref = Some(symref.to_owned());
        }
    }
    if let Some(dref) = default_ref {
        if refs.contains(&dref) {
            return Ok(Some(short_name(&dref)));
        }
        if dref.starts_with('-') || !dref.starts_with("refs/") {
            return Err(REQUEST_FAILED);
        }
        let check = run_git(
            root,
            &["for-each-ref", "--format=%(refname)%00%(objecttype)", &dref],
        )?;
        let exists = check.split('\n').any(|raw| {
            raw.strip_suffix('\r')
                .unwrap_or(raw)
                .split_once('\0')
                .is_some_and(|(n, ty)| n == dref && !ty.is_empty())
        });
        if exists {
            return Ok(Some(short_name(&dref)));
        }
    }
    let candidates = match remote {
        None => vec!["refs/heads/main".to_owned(), "refs/heads/master".to_owned()],
        Some(r) => vec![
            format!("refs/remotes/{r}/main"),
            "refs/heads/main".to_owned(),
            format!("refs/remotes/{r}/master"),
            "refs/heads/master".to_owned(),
        ],
    };
    Ok(candidates
        .into_iter()
        .find(|c| refs.contains(c))
        .map(|c| short_name(&c)))
}

fn read_commits<F>(
    root: &Path,
    run_git: &mut F,
    compared_base: Option<&str>,
    upstream: Option<&BranchCounts>,
    upstream_ref: Option<&str>,
    safe: &dyn Fn(&str) -> bool,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Vec<Value>, &'static str>
where
    F: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
{
    if compared_base.is_some_and(|b| b.starts_with('-'))
        || upstream_ref.is_some_and(|u| u.starts_with('-'))
    {
        return Err(REQUEST_FAILED);
    }
    let range = match (compared_base, upstream_ref) {
        (Some(base), _) => format!("{base}..HEAD"),
        (None, Some(up)) => format!("{up}..HEAD"),
        (None, None) => "HEAD".to_owned(),
    };
    let limit_arg = GIT_STATUS_COMMIT_LIMIT.to_string();
    let log_out = run_git(
        root,
        &[
            "log",
            "-n",
            &limit_arg,
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%H%x00%s%x00%at",
            &range,
            "--",
        ],
    )?;

    let mut not_pushed = HashSet::new();
    if compared_base.is_some()
        && upstream.is_some_and(|u| u.ahead > 0)
        && let Some(up_ref) = upstream_ref
    {
        let unpushed_range = format!("{up_ref}..HEAD");
        let max_arg = format!("--max-count={UNPUSHED_LIMIT}");
        for line in run_git(root, &["rev-list", &max_arg, &unpushed_range, "--"])?.split('\n') {
            let trimmed = line.trim();
            if is_oid(trimmed) {
                not_pushed.insert(trimmed.to_owned());
            }
        }
    }

    let range_is_unpushed = compared_base.is_none();
    let has_upstream = upstream.is_some();
    let mut commits = Vec::new();
    for raw in log_out.split('\n') {
        let mut p = raw.split('\0');
        let (Some(oid), Some(subject_raw), Some(time_raw)) = (p.next(), p.next(), p.next()) else {
            continue;
        };
        if oid.is_empty() {
            continue;
        }
        if !is_oid(oid) {
            return Err(REQUEST_FAILED);
        }
        let subject = subject_raw.strip_suffix('\r').unwrap_or(subject_raw);
        let subject = display_text(subject, safe, redact)?;
        let authored_at = time_raw
            .trim()
            .parse::<i64>()
            .map_err(|_| REQUEST_FAILED)?
            .checked_mul(1000)
            .ok_or(REQUEST_FAILED)?;
        commits.push(json!({
            "subject": subject,
            "oid": oid,
            "pushed": has_upstream && !range_is_unpushed && !not_pushed.contains(oid),
            "authoredAt": authored_at,
        }));
    }
    Ok(commits)
}

fn parse_left_right_count(output: &str) -> Result<(u64, u64), &'static str> {
    if output.starts_with(char::is_whitespace) {
        return Err(REQUEST_FAILED);
    }
    let mut parts = output.split_ascii_whitespace();
    let (Some(left), Some(right), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(REQUEST_FAILED);
    };
    if !left.bytes().all(|b| b.is_ascii_digit()) || !right.bytes().all(|b| b.is_ascii_digit()) {
        return Err(REQUEST_FAILED);
    }
    Ok((
        left.parse::<u64>().map_err(|_| REQUEST_FAILED)?,
        right.parse::<u64>().map_err(|_| REQUEST_FAILED)?,
    ))
}

fn parse_shortstat(output: &str) -> (u64, u64) {
    let (mut ins, mut del) = (0u64, 0u64);
    for part in output.split(',') {
        let mut t = part.split_ascii_whitespace();
        let (Some(num), Some(label)) = (t.next(), t.next()) else {
            continue;
        };
        let Ok(n) = num.parse::<u64>() else {
            continue;
        };
        if label == "insertion(+)" || label == "insertions(+)" {
            ins = n;
        } else if label == "deletion(-)" || label == "deletions(-)" {
            del = n;
        }
    }
    (ins, del)
}

pub(super) fn read_operation(
    git_dir: &Path,
    head: Option<&str>,
) -> Result<Option<&'static str>, &'static str> {
    use super::command::read_bounded_utf8;
    let exists = |name: &str, dir: bool| match fs::symlink_metadata(git_dir.join(name)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Ok(meta)
            if !is_symlink_or_reparse(&meta)
                && (if dir { meta.is_dir() } else { meta.is_file() }) =>
        {
            Ok(true)
        }
        _ => Err(OPERATION_RESTRICTED),
    };
    if exists("rebase-merge", true)?
        || (exists("rebase-apply", true)? && !exists("rebase-apply/applying", false)?)
    {
        return Ok(Some("rebase"));
    }
    for (name, kind) in [
        ("MERGE_HEAD", "merge"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ] {
        if exists(name, false)? {
            return Ok(Some(kind));
        }
    }
    if !exists("sequencer", true)? {
        return Ok(None);
    }
    let Some(todo) = read_bounded_utf8(&git_dir.join("sequencer/todo"), 1024 * 1024)? else {
        return Ok(None);
    };
    let mut kind = None;
    let mut count = 0usize;
    for line in todo
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
    {
        let mut parts = line.split_ascii_whitespace();
        let step = match parts.next() {
            Some("pick") => "cherry-pick",
            Some("revert") => "revert",
            _ => return Err(REQUEST_FAILED),
        };
        if kind.is_some_and(|k| k != step)
            || !parts.next().is_some_and(|s| {
                (4..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            return Err(REQUEST_FAILED);
        }
        kind = Some(step);
        count += 1;
    }
    if count == 0 {
        return Ok(None);
    }
    let safety =
        read_bounded_utf8(&git_dir.join("sequencer/abort-safety"), 128)?.ok_or(REQUEST_FAILED)?;
    let old = safety.trim();
    let current = head.filter(|s| is_oid(s)).ok_or(REQUEST_FAILED)?;
    if !is_oid(old) {
        return Err(REQUEST_FAILED);
    }
    // After manual conflict resolution Git leaves the just-committed step
    // at the top of the todo list until the next --continue.
    if count == 1 && !current.eq_ignore_ascii_case(old) {
        return Ok(None);
    }
    Ok(kind)
}

fn read_last_fetched_at(git_dir: &Path, common_dir: &Path) -> Option<i64> {
    let mut latest = None;
    let mut consider = |dir: &Path| {
        let Ok(modified) = fs::metadata(dir.join("FETCH_HEAD")).and_then(|m| m.modified()) else {
            return;
        };
        let ms = match modified.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_millis()).ok(),
            Err(e) => {
                let d = e.duration();
                let extra = i64::from(d.subsec_nanos() % 1_000_000 != 0);
                i64::try_from(d.as_millis())
                    .ok()
                    .and_then(|w| w.checked_add(extra)?.checked_neg())
            }
        };
        if let Some(ms) = ms
            && latest.is_none_or(|prev| ms > prev)
        {
            latest = Some(ms);
        }
    };
    consider(git_dir);
    if common_dir != git_dir {
        consider(common_dir);
    }
    latest
}

fn collect_untracked_within_budget<'a>(
    porcelain: &'a str,
    submodules: &HashSet<&str>,
) -> Option<Vec<&'a str>> {
    let mut paths = Vec::new();
    let mut iter = porcelain.split('\0');
    while let Some(record) = iter.next() {
        if record.starts_with("2 ") {
            if iter.next().is_none() {
                break;
            }
            continue;
        }
        if let Some(path) = record.strip_prefix("? ")
            && !path.is_empty()
            && !path.ends_with('/')
            && !submodules.contains(path)
        {
            if paths.len() >= UNTRACKED_LINE_COUNT_LIMIT {
                return None;
            }
            paths.push(path);
        }
    }
    (!paths.is_empty()).then_some(paths)
}

fn count_untracked_file_lines<'a>(
    canon_repo: &Path,
    rel_paths: &[&'a str],
) -> HashMap<&'a str, Option<u64>> {
    let mut results = HashMap::with_capacity(rel_paths.len());
    let mut dir_cache: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    for &rel in rel_paths {
        results.insert(
            rel,
            count_single_untracked_file(canon_repo, rel, &mut dir_cache),
        );
    }
    results
}

fn open_worktree_file(
    canon_repo: &Path,
    rel: &str,
    dir_cache: &mut HashMap<PathBuf, Option<PathBuf>>,
    max_bytes: u64,
) -> Option<(fs::File, u64)> {
    if rel.is_empty() || rel.contains('\0') || rel.contains('\\') || rel.ends_with('/') {
        return None;
    }
    let mut joined = canon_repo.to_path_buf();
    let mut had_part = false;
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(part) => {
                joined.push(part);
                had_part = true;
            }
            _ => return None,
        }
    }
    if !had_part {
        return None;
    }
    let (parent, file_name) = (joined.parent()?, joined.file_name()?);
    if !dir_cache.contains_key(parent) {
        let resolved = fs::canonicalize(parent)
            .ok()
            .filter(|dir| dir.starts_with(canon_repo));
        dir_cache.insert(parent.to_path_buf(), resolved);
    }
    let target = dir_cache.get(parent)?.as_deref()?.join(file_name);
    let pre = fs::symlink_metadata(&target).ok()?;
    if is_symlink_or_reparse(&pre) || !pre.is_file() || pre.len() > max_bytes {
        return None;
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(0x20000);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(0x0100);
    }
    let file = opts.open(&target).ok()?;
    let stat = file.metadata().ok()?;
    if is_symlink_or_reparse(&stat) || !stat.is_file() || stat.len() > max_bytes {
        return None;
    }
    Some((file, stat.len()))
}

// Bound each review to the same total read budget as untracked line counts.
// Individual files may be as large as a desktop file upload.
pub(super) struct ReviewReads {
    remaining: u64,
    dirs: HashMap<PathBuf, Option<PathBuf>>,
}

impl ReviewReads {
    pub(super) fn new() -> Self {
        Self {
            remaining: UNTRACKED_LINE_COUNT_MAX_BYTES * UNTRACKED_LINE_COUNT_LIMIT as u64,
            dirs: HashMap::new(),
        }
    }

    pub(super) fn hash(&mut self, canon_repo: &Path, rel: &str, digest: &mut Sha256) -> Option<()> {
        const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
        let limit = self.remaining.min(MAX_FILE_BYTES);
        let (file, len) = open_worktree_file(canon_repo, rel, &mut self.dirs, limit)?;
        self.remaining -= len;
        let read = io::copy(&mut file.take(len + 1), digest).ok()?;
        (read == len).then_some(())
    }
}

fn count_single_untracked_file(
    canon_repo: &Path,
    rel: &str,
    dir_cache: &mut HashMap<PathBuf, Option<PathBuf>>,
) -> Option<u64> {
    let (file, len) =
        open_worktree_file(canon_repo, rel, dir_cache, UNTRACKED_LINE_COUNT_MAX_BYTES)?;
    let mut buf = Vec::with_capacity(len as usize);
    file.take(UNTRACKED_LINE_COUNT_MAX_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() {
        return Some(0);
    }
    if buf.len() as u64 > UNTRACKED_LINE_COUNT_MAX_BYTES
        || buf[..buf.len().min(BINARY_SNIFF_BYTES)].contains(&0)
    {
        return None;
    }
    let mut lines = buf.iter().filter(|&&b| b == b'\n').count() as u64;
    if buf.last().is_some_and(|&b| b != b'\n') {
        lines += 1;
    }
    Some(lines)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
        let ft = meta.file_type();
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.bytes()
            .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
            .sum()
    }
}

fn valid_path_structural(path: &str) -> bool {
    if path.is_empty()
        || utf16_len(path) > 4096
        || path.contains('\\')
        || path.starts_with(':')
        || path
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return false;
    }
    path.split('/').all(|part| {
        let stem = part
            .split_once('.')
            .map_or(part, |(name, _)| name.trim_end_matches(' '));
        let lower = stem.to_ascii_lowercase();
        let is_device = matches!(
            lower.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        ) || lower
            .strip_prefix("com")
            .or_else(|| lower.strip_prefix("lpt"))
            .is_some_and(|n| {
                let mut it = n.chars();
                matches!(
                    (it.next(), it.next()),
                    (Some('0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
                )
            });
        let b = part.as_bytes();
        let is_git = part.eq_ignore_ascii_case(".git")
            || (b.len() > 4
                && b[..4].eq_ignore_ascii_case(b"git~")
                && b[4..].iter().all(u8::is_ascii_digit));
        !part.is_empty()
            && utf16_len(part) <= 255
            && !part.ends_with('.')
            && !part.ends_with(' ')
            && !is_device
            && !is_git
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const H1: &str = "1111111111111111111111111111111111111111";
    const H2: &str = "2222222222222222222222222222222222222222";
    const H3: &str = "3333333333333333333333333333333333333333";
    const ZERO: &str = "0000000000000000000000000000000000000000";

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("kettu-git-status-{label}-{pid}-{n}"));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create fixture dir");
            Self { path }
        }

        fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&full, bytes).expect("write fixture file");
            full
        }

        fn mkdir(&self, rel: &str) -> PathBuf {
            let full = self.path.join(rel);
            fs::create_dir_all(&full).expect("create fixture subdir");
            full
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn always_safe(_: &str) -> bool {
        true
    }

    fn rev_parse_output(repo_root: &Path, git_dir: &Path, common_dir: &Path) -> String {
        format!(
            "{}\n{}\n{}\n",
            repo_root.to_str().unwrap().replace('\\', "/"),
            git_dir.to_str().unwrap().replace('\\', "/"),
            common_dir.to_str().unwrap().replace('\\', "/")
        )
    }

    #[test]
    fn returns_empty_for_verified_non_repo_and_fails_when_ambiguous() {
        let dir = TempDir::new("non-repo");
        let work = dir.mkdir("plain/nested");

        let (res, _) = status_with(
            &work,
            &mut |_, args| match args[0] {
                "rev-parse" => Err(REQUEST_FAILED),
                "--version" => Ok("git version 2.47.0\n".to_owned()),
                _ => panic!("unexpected git call: {args:?}"),
            },
            &always_safe,
        )
        .expect("verified non-repo returns empty");
        assert_eq!(res, json!({ "kind": "empty" }));

        assert_eq!(
            status_with(&work, &mut |_, _| Err(REQUEST_FAILED), &always_safe).unwrap_err(),
            REQUEST_FAILED
        );

        dir.mkdir("plain/.git");
        let err = status_with(
            &work,
            &mut |_, args| match args[0] {
                "rev-parse" => Err(REQUEST_FAILED),
                "--version" => Ok("git version 2.47.0\n".to_owned()),
                _ => Err(REQUEST_FAILED),
            },
            &always_safe,
        )
        .expect_err("ancestor .git with rev-parse failure fails");
        assert_eq!(err, REQUEST_FAILED);
    }

    #[test]
    fn builds_full_repo_status_with_renames_untracked_lines_commits_and_subfolder() {
        let dir = TempDir::new("full-repo");
        let repo = dir.mkdir("repo");
        let git_dir = dir.mkdir("repo/.git");
        let sub = dir.mkdir("repo/packages/app");
        dir.write("repo/new-file.txt", b"alpha\nbeta\ngamma");
        dir.write("repo/binary.dat", b"abc\0def\nghi\n");
        dir.write("repo/.git/FETCH_HEAD", b"fetch");

        let porcelain = [
            format!("# branch.oid {H1}"),
            "# branch.head feat/demo".to_owned(),
            "# branch.upstream origin/feat/demo".to_owned(),
            "# branch.ab +1 -0".to_owned(),
            format!("1 MM N... 100644 100644 100644 {H1} {H2} src/app.rs"),
            format!("2 R. N... 100644 100644 100644 {H1} {H2} R100 src/renamed.rs"),
            "src/old.rs".to_owned(),
            "? new-file.txt".to_owned(),
            "? binary.dat".to_owned(),
            "? con.txt".to_owned(),
            String::new(),
        ]
        .join("\0");

        let numstat = [
            "4\t2\tsrc/app.rs",
            "1\t0\t",
            "src/old.rs",
            "src/renamed.rs",
            "",
        ]
        .join("\0");
        let config = [
            "remote.origin.url\nhttps://github.com/octocat/hello-world.git",
            "branch.feat/demo.remote\norigin",
            "branch.feat/demo.merge\nrefs/heads/feat/demo",
            "push.default\nsimple",
            "",
        ]
        .join("\0");

        let rev_out = rev_parse_output(&repo, &git_dir, &git_dir);
        let (res, _) = status_with(
            &sub,
            &mut |_, args| match args[0] {
                "rev-parse" => Ok(rev_out.clone()),
                "status" => Ok(porcelain.clone()),
                "config" => Ok(config.clone()),
                "for-each-ref" => Ok(
                    "refs/remotes/origin/HEAD\0refs/remotes/origin/main\nrefs/remotes/origin/main\0\n"
                        .to_owned(),
                ),
                "rev-list" if args.contains(&"--left-right") => Ok("2\t3\n".to_owned()),
                "rev-list" => Ok(format!("{H1}\n")),
                "log" => Ok(format!(
                    "{H1}\0feat: latest\01700000200\n{H2}\0feat: older\01700000100\n"
                )),
                "diff" if args.contains(&"--shortstat") => {
                    Ok(" 2 files changed, 5 insertions(+), 2 deletions(-)\n".to_owned())
                }
                "diff" if args.contains(&"--numstat") => Ok(numstat.clone()),
                _ => panic!("unexpected git call: {args:?}"),
            },
            &always_safe,
        )
        .expect("full status");

        assert_eq!(res["kind"], "repo");
        assert_eq!(res["workspacePrefix"], "packages/app");
        assert_eq!(res["branch"], "feat/demo");
        assert_eq!(res["defaultBranch"], "main");
        assert_eq!(res["oid"], H1);
        assert_eq!(res["detached"], false);
        assert_eq!(
            res["upstream"],
            json!({ "name": "origin/feat/demo", "ahead": 1, "behind": 0 })
        );
        assert_eq!(
            res["base"],
            json!({ "name": "origin/main", "ahead": 3, "behind": 2 })
        );
        assert_eq!(
            res["remote"],
            json!({
                "name": "origin",
                "provider": "github",
                "webUrl": "https://github.com/octocat/hello-world",
                "github": { "owner": "octocat", "repo": "hello-world" }
            })
        );
        assert_eq!(
            res["push"],
            json!({
                "kind": "remote",
                "remote": "origin",
                "branch": "feat/demo",
                "setUpstream": false,
                "allowed": true
            })
        );
        assert!(res["lastFetchedAt"].is_i64());
        assert_eq!(res["operation"], Value::Null);
        assert_eq!(res["conflicts"], 0);
        assert_eq!(res["tracked"], 3);
        assert_eq!(res["untracked"], 3);
        assert_eq!(res["insertions"], 8);
        assert_eq!(res["deletions"], 2);
        assert_eq!(res["omitted"], 1);
        assert_eq!(
            res["files"],
            json!([
                { "path": "src/app.rs", "oldPath": null, "status": "modified", "insertions": 4, "deletions": 2 },
                { "path": "src/renamed.rs", "oldPath": "src/old.rs", "status": "renamed", "insertions": 1, "deletions": 0 },
                { "path": "new-file.txt", "oldPath": null, "status": "untracked", "insertions": 3, "deletions": 0 },
                { "path": "binary.dat", "oldPath": null, "status": "untracked", "insertions": null, "deletions": null }
            ])
        );
        assert_eq!(
            res["commits"],
            json!([
                { "subject": "feat: latest", "oid": H1, "pushed": false, "authoredAt": 1_700_000_200_000_i64 },
                { "subject": "feat: older", "oid": H2, "pushed": true, "authoredAt": 1_700_000_100_000_i64 }
            ])
        );
    }

    #[test]
    fn reports_omissions_beyond_the_change_parser_limit() {
        let dir = TempDir::new("limit");
        let repo = dir.mkdir("repo");
        let git_dir = dir.mkdir("repo/.git");
        let mut porcelain = String::from("# branch.oid (initial)\0# branch.head main\0");
        for index in 0..501 {
            porcelain.push_str(&format!("? f{index}\0"));
        }
        let rev_out = rev_parse_output(&repo, &git_dir, &git_dir);
        let (res, _) = status_with(
            &repo,
            &mut |_, args| match args[0] {
                "rev-parse" => Ok(rev_out.clone()),
                "status" => Ok(porcelain.clone()),
                "config" => Ok(String::new()),
                _ => panic!("unexpected git call: {args:?}"),
            },
            &always_safe,
        )
        .expect("status");
        assert_eq!(res["files"].as_array().unwrap().len(), 500);
        assert_eq!(res["omitted"], 1);
    }

    #[test]
    fn handles_unborn_repo_with_staged_and_untracked_files() {
        let dir = TempDir::new("unborn");
        let repo = dir.mkdir("repo");
        let git_dir = dir.mkdir("repo/.git");
        dir.write("repo/note.md", b"line1\nline2\n");

        let porcelain = [
            "# branch.oid (initial)".to_owned(),
            "# branch.head main".to_owned(),
            format!("1 A. N... 000000 100644 100644 {ZERO} {H1} init.rs"),
            "? note.md".to_owned(),
            String::new(),
        ]
        .join("\0");
        let rev_out = rev_parse_output(&repo, &git_dir, &git_dir);

        let (res, _) = status_with(
            &repo,
            &mut |_, args| match args[0] {
                "rev-parse" => Ok(rev_out.clone()),
                "status" => Ok(porcelain.clone()),
                "config" => Ok(String::new()),
                "diff" if args.contains(&"--cached") && args.contains(&"--shortstat") => {
                    Ok(" 1 file changed, 7 insertions(+)\n".to_owned())
                }
                "diff" if args.contains(&"--cached") && args.contains(&"--numstat") => {
                    Ok("7\t0\tinit.rs\0".to_owned())
                }
                _ => panic!("unexpected git call on unborn repo: {args:?}"),
            },
            &always_safe,
        )
        .expect("unborn status");

        assert_eq!(res["workspacePrefix"], Value::Null);
        assert_eq!(res["branch"], "main");
        assert_eq!(res["defaultBranch"], Value::Null);
        assert_eq!(res["oid"], Value::Null);
        assert_eq!(res["push"], Value::Null);
        assert_eq!(res["commits"], json!([]));
        assert_eq!(res["insertions"], 9);
        assert_eq!(res["files"][0]["insertions"], 7);
        assert_eq!(res["files"][1]["insertions"], 2);
        assert_eq!(res["files"][1]["deletions"], 0);
    }

    #[test]
    fn infers_remote_branch_upstream_and_resolves_gitlab_remote() {
        let dir = TempDir::new("inferred");
        let repo = dir.mkdir("repo");
        let git_dir = dir.mkdir("repo/.git");
        let rev_out = rev_parse_output(&repo, &git_dir, &git_dir);
        let porcelain = format!("# branch.oid {H1}\0# branch.head topic\0");
        let config = "remote.origin.url\ngit@gitlab.com:org/sub/project.git\0";
        let topic_range = format!("{H2}...HEAD");

        let (res, _) = status_with(
            &repo,
            &mut |_, args| match args[0] {
                "rev-parse" => Ok(rev_out.clone()),
                "status" => Ok(porcelain.clone()),
                "config" => Ok(config.to_owned()),
                "for-each-ref" if args.contains(&"refs/remotes/origin/topic") => {
                    Ok(format!("refs/remotes/origin/topic\0commit\0{H2}\0\n"))
                }
                "for-each-ref" => Ok("refs/remotes/origin/main\0\n".to_owned()),
                "rev-list" if args.contains(&topic_range.as_str()) => Ok("1\t2\n".to_owned()),
                "rev-list" if args.contains(&"origin/main...HEAD") => Ok("0\t2\n".to_owned()),
                "rev-list" => Ok(format!("{H1}\n")),
                "log" => Ok(format!("{H1}\0topic tip\01700000000\n")),
                _ => panic!("unexpected git call: {args:?}"),
            },
            &always_safe,
        )
        .expect("inferred upstream");

        assert_eq!(
            res["upstream"],
            json!({ "name": "origin/topic", "ahead": 2, "behind": 1 })
        );
        assert_eq!(res["push"]["setUpstream"], false);
        assert_eq!(
            res["remote"],
            json!({
                "name": "origin",
                "provider": "gitlab",
                "webUrl": "https://gitlab.com/org/sub/project"
            })
        );
    }

    #[test]
    fn detects_operations_and_rejects_corrupt_sequencer_or_mismatched_roots() {
        let dir = TempDir::new("ops-and-safety");
        let repo = dir.mkdir("repo");
        let other = dir.mkdir("other");
        let git_dir = dir.mkdir("repo/.git");

        assert_eq!(read_operation(&git_dir, None).unwrap(), None);
        dir.write("repo/.git/rebase-apply/applying", b"");
        assert_eq!(read_operation(&git_dir, None).unwrap(), None);
        fs::remove_file(git_dir.join("rebase-apply/applying")).unwrap();
        assert_eq!(read_operation(&git_dir, None).unwrap(), Some("rebase"));
        fs::remove_dir_all(git_dir.join("rebase-apply")).unwrap();

        dir.write("repo/.git/sequencer/todo", b"pick 1234567 msg\n");
        assert_eq!(read_operation(&git_dir, None).unwrap_err(), REQUEST_FAILED);
        dir.write("repo/.git/MERGE_HEAD", H3.as_bytes());
        assert_eq!(read_operation(&git_dir, None).unwrap(), Some("merge"));

        let rev_out = rev_parse_output(&repo, &git_dir, &git_dir);
        let porcelain = format!("# branch.oid {H1}\0# branch.head secret-token\0");
        assert_eq!(
            status_with(
                &repo,
                &mut |_, args| match args[0] {
                    "rev-parse" => Ok(rev_out.clone()),
                    "status" => Ok(porcelain.clone()),
                    _ => Err(REQUEST_FAILED),
                },
                &|text| !text.contains("secret-token"),
            )
            .unwrap_err(),
            REQUEST_FAILED
        );
        assert_eq!(
            status_with(
                &other,
                &mut |_, args| match args[0] {
                    "rev-parse" => Ok(rev_out.clone()),
                    _ => Err(REQUEST_FAILED),
                },
                &always_safe,
            )
            .unwrap_err(),
            OPERATION_RESTRICTED
        );
    }

    #[test]
    fn resolves_self_hosted_gitlab_remote() {
        let dir = TempDir::new("self-gitlab");
        let repo = dir.mkdir("repo");
        let git_dir = dir.mkdir("repo/.git");
        let rev_out = rev_parse_output(&repo, &git_dir, &git_dir);
        let porcelain = format!("# branch.oid {H1}\0# branch.head main\0");
        let config = "remote.origin.url\nhttps://gitlab.corp.example:8443/team/sub/app.git\0";
        let (res, _) = status_with(
            &repo,
            &mut |_, args| match args[0] {
                "rev-parse" => Ok(rev_out.clone()),
                "status" => Ok(porcelain.clone()),
                "config" => Ok(config.to_owned()),
                "for-each-ref" => Ok("refs/heads/main\0\n".to_owned()),
                "log" => Ok(format!("{H1}\0init\01700000000\n")),
                _ => Err(REQUEST_FAILED),
            },
            &always_safe,
        )
        .expect("self-hosted gitlab remote resolves natively");
        assert_eq!(
            res["remote"],
            json!({
                "name": "origin",
                "provider": "gitlab",
                "webUrl": "https://gitlab.corp.example:8443/team/sub/app"
            })
        );
    }

    #[test]
    fn resolves_push_target_variants() {
        let other_name = vec![
            ("remote.origin.url", "https://github.com/a/b.git"),
            ("branch.feat.remote", "origin"),
            ("branch.feat.merge", "refs/heads/main"),
            ("push.default", "simple"),
        ];
        assert_eq!(
            resolve_push_target(&other_name, "feat", false),
            PushTarget::OtherName {
                upstream: "origin/main".to_owned()
            }
        );
        assert_eq!(
            resolve_push_target(
                &[
                    ("remote.origin.url", "https://github.com/a/b.git"),
                    ("branch.feat.remote", "."),
                ],
                "feat",
                false
            ),
            PushTarget::LocalUpstream
        );
        assert_eq!(
            resolve_push_target(&[], "main", false),
            PushTarget::NoRemote
        );
        assert_eq!(
            resolve_push_target(
                &[
                    ("remote.one.url", "https://example.com/a/b.git"),
                    ("remote.two.url", "https://example.com/c/d.git"),
                ],
                "main",
                false
            ),
            PushTarget::UnknownRemote
        );
    }
}
