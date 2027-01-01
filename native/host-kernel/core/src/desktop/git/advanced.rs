//! Direct write-plan preparation for advanced local single-root Git actions:
//! `init`, `amend`, `createBranch`, `createTag`, `cherryPick`, `revert`,
//! `continueOperation`, and `abortOperation`.
//!
//! Mirrors `native/desktop/preview/live-git.ts` and `src/agent-host/git/`
//! (`operations.ts`, `commit-actions.ts`, `validate/git.ts`). Pure planning
//! module: validates request schemas, snapshot/fresh parity, and live read-only
//! Git invariants, returning a `super::WritePlan` or a domain error before any
//! side effect.

mod commit_ops;
#[cfg(test)]
mod tests;

use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Component, Path};
use std::{fs, io};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const CONFLICT: &str = "conflict";
const NOT_FOUND: &str = "not_found";
const REQUEST_FAILED: &str = "request_failed";

const MAX_PATHS: usize = 1_000;
const MAX_MESSAGE_U16: usize = 65_536;
const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;
const MAX_BRANCH_LENGTH: usize = 100;
const MAX_TAG_NAME_LENGTH: usize = 250;
const MAX_TAG_MESSAGE_U16: usize = 65_536;
const MAX_COMMIT_ACTION_OIDS: usize = 100;
const MAX_ANCESTOR_STEPS: usize = 128;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

type FieldsFn<'a> = &'a dyn Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>;
type OidFn<'a> = &'a dyn Fn(&str) -> bool;
type RunFn<'a> = &'a dyn Fn(&Path, &[&str]) -> Result<String, &'static str>;
type SafeTextFn<'a> = &'a dyn Fn(&str) -> bool;
use super::selected::ExecutionPlan;

struct Deps<'a> {
    fields: FieldsFn<'a>,
    is_oid: OidFn<'a>,
    run: RunFn<'a>,
    safe_text: SafeTextFn<'a>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RepoStatus<'a> {
    workspace_prefix: Option<&'a str>,
    oid: Option<&'a str>,
    branch: Option<&'a str>,
    detached: bool,
    operation: Option<&'a str>,
    conflicts: u64,
}

impl RepoStatus<'_> {
    fn is_blocked(&self) -> bool {
        self.operation.is_some() || self.conflicts != 0
    }
}

/// Prepares a direct Git write plan for advanced local single-root actions.
pub(super) fn prepare(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
) -> Result<ExecutionPlan, &'static str> {
    let deps = Deps {
        fields: &super::fields,
        is_oid: &super::is_oid,
        run: &super::run,
        safe_text: &super::safe_text,
    };
    prepare_with(root, data, old, fresh, &deps)
}

fn prepare_with(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<ExecutionPlan, &'static str> {
    let action = data
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    match action {
        "init" => prepare_init(root, data, old, fresh, deps),
        "amend" => return prepare_amend(root, data, old, fresh, deps),
        "createBranch" => commit_ops::prepare_create_branch(root, data, old, fresh, deps),
        "createTag" => commit_ops::prepare_create_tag(root, data, old, fresh, deps),
        "cherryPick" => commit_ops::prepare_cherry_pick(root, data, old, fresh, deps),
        "revert" => commit_ops::prepare_revert(root, data, old, fresh, deps),
        "continueOperation" => commit_ops::prepare_continue_operation(root, data, old, fresh, deps),
        "abortOperation" => commit_ops::prepare_abort_operation(root, data, old, fresh, deps),
        _ => Err(INVALID_REQUEST),
    }
    .map(ExecutionPlan::Single)
}

fn prepare_init(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<super::WritePlan, &'static str> {
    (deps.fields)(data, &[], &["confirmed"])?;
    check_optional_confirmed(data)?;
    validate_empty_status(old)?;
    validate_empty_status(fresh)?;
    validate_abs_dir(root)?;
    let canon_root = fs::canonicalize(root).map_err(|_| REQUEST_FAILED)?;
    ensure_not_in_repo(root)?;
    ensure_not_in_repo(&canon_root)?;
    Ok(super::WritePlan {
        args: vec!["init".to_owned()],
        stdin: None,
    })
}

fn prepare_amend(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<ExecutionPlan, &'static str> {
    (deps.fields)(data, &["expectedHead", "message", "paths"], &["confirmed"])?;
    check_optional_confirmed(data)?;

    let expected_head = data
        .get("expectedHead")
        .and_then(Value::as_str)
        .filter(|s| valid_oid(s, deps.is_oid))
        .ok_or(INVALID_REQUEST)?;

    let message = data
        .get("message")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if message.trim().is_empty()
        || utf16_len(message) > MAX_MESSAGE_U16
        || message.contains('\0')
        || !(deps.safe_text)(message)
    {
        return Err(INVALID_REQUEST);
    }

    // Matches `git.amendCommit` (`validate/methods/projects.ts` -> `gitPaths`),
    // which requires 1..=MAX_PATHS unique valid paths.
    let raw_paths = data
        .get("paths")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= MAX_PATHS)
        .ok_or(INVALID_REQUEST)?;
    let mut seen_paths = HashSet::with_capacity(raw_paths.len());
    let mut paths = Vec::with_capacity(raw_paths.len());
    for item in raw_paths {
        let p = item
            .as_str()
            .filter(|p| valid_path(p, deps.safe_text))
            .ok_or(INVALID_REQUEST)?;
        if !seen_paths.insert(p) {
            return Err(INVALID_REQUEST);
        }
        paths.push(p);
    }

    let old_st = parse_repo_status(old, deps.is_oid)?;
    // Validate snapshot path capability before checking HEAD mutations so invalid
    // path selections always report `invalid_request` matching `selected::prepare`.
    ensure_paths_in_snapshot(old, &paths)?;
    let fresh_st = parse_repo_status(fresh, deps.is_oid)?;
    check_matching_writable_pair(&old_st, &fresh_st)?;

    let Some(fresh_oid) = fresh_st.oid else {
        return Err(OPERATION_RESTRICTED);
    };
    if !fresh_oid.eq_ignore_ascii_case(expected_head) {
        return Err(OPERATION_RESTRICTED);
    }

    check_amend_target(root, expected_head, deps)?;

    let mut commit_req = json!({
        "action": "commit",
        "project": data["project"],
        "version": data["version"],
        "message": data["message"],
        "paths": data["paths"],
    });
    if let Some(confirmed) = data.get("confirmed") {
        commit_req["confirmed"] = confirmed.clone();
    }

    super::selected::prepare(root, &commit_req, old, fresh, &Default::default())?.amend()
}

fn ensure_paths_in_snapshot(snapshot: &Value, paths: &[&str]) -> Result<(), &'static str> {
    let files = snapshot
        .get("files")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    for &path in paths {
        let found = files.iter().any(|item| {
            item.get("path").and_then(Value::as_str) == Some(path)
                && item.get("status").and_then(Value::as_str) != Some("conflicted")
        });
        if !found {
            return Err(INVALID_REQUEST);
        }
    }
    Ok(())
}

/// Re-verifies live HEAD matches `expected_head`, is not a merge commit, and is
/// not reachable from any remote ref (`refs/remotes/*`), matching `checkAmendTarget`.
fn check_amend_target(
    root: &Path,
    expected_head: &str,
    deps: &Deps<'_>,
) -> Result<(), &'static str> {
    let head_raw = (deps.run)(root, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    let live_head = head_raw.trim().to_ascii_lowercase();
    if !valid_oid(&live_head, deps.is_oid) {
        return Err(REQUEST_FAILED);
    }
    if !live_head.eq_ignore_ascii_case(expected_head) {
        return Err(OPERATION_RESTRICTED);
    }

    let parents_raw = (deps.run)(
        root,
        &[
            "show",
            "-s",
            "--no-show-signature",
            "--format=%P",
            &live_head,
            "--",
        ],
    )?;
    if parents_raw.split_whitespace().count() >= 2 {
        return Err(OPERATION_RESTRICTED);
    }

    let unpushed_raw = (deps.run)(
        root,
        &["rev-list", "-n", "1", &live_head, "--not", "--remotes"],
    )?;
    if unpushed_raw.trim().is_empty() {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn check_optional_confirmed(data: &Value) -> Result<(), &'static str> {
    match data.get("confirmed") {
        None | Some(Value::Bool(true)) => Ok(()),
        Some(_) => Err(INVALID_REQUEST),
    }
}

fn validate_empty_status(status: &Value) -> Result<(), &'static str> {
    match status.get("kind").and_then(Value::as_str) {
        Some("empty") => Ok(()),
        Some("repo" | "stale") => Err(OPERATION_RESTRICTED),
        _ => Err(REQUEST_FAILED),
    }
}

fn parse_repo_status<'a>(
    status: &'a Value,
    is_oid: OidFn<'_>,
) -> Result<RepoStatus<'a>, &'static str> {
    let obj = status.as_object().ok_or(REQUEST_FAILED)?;
    match obj.get("kind").and_then(Value::as_str) {
        Some("repo") => {}
        Some("empty" | "stale") => return Err(OPERATION_RESTRICTED),
        _ => return Err(REQUEST_FAILED),
    }
    let workspace_prefix = match obj.get("workspacePrefix") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.as_str()),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let oid = match obj.get("oid") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if valid_oid(s, is_oid) => Some(s.as_str()),
        _ => return Err(REQUEST_FAILED),
    };
    let detached = obj
        .get("detached")
        .and_then(Value::as_bool)
        .ok_or(REQUEST_FAILED)?;
    let branch = match (detached, obj.get("branch")) {
        (true, Some(Value::Null) | None) => None,
        (false, Some(Value::String(s))) if !s.is_empty() => Some(s.as_str()),
        _ => return Err(REQUEST_FAILED),
    };
    let operation = match obj.get("operation") {
        Some(Value::Null) | None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let conflicts = obj
        .get("conflicts")
        .and_then(Value::as_u64)
        .ok_or(REQUEST_FAILED)?;
    Ok(RepoStatus {
        workspace_prefix,
        oid,
        branch,
        detached,
        operation,
        conflicts,
    })
}

fn check_matching_repo_pair(
    old: &RepoStatus<'_>,
    fresh: &RepoStatus<'_>,
) -> Result<(), &'static str> {
    if old.workspace_prefix != fresh.workspace_prefix
        || old.oid != fresh.oid
        || old.branch != fresh.branch
        || old.detached != fresh.detached
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn check_matching_writable_pair(
    old: &RepoStatus<'_>,
    fresh: &RepoStatus<'_>,
) -> Result<(), &'static str> {
    check_matching_repo_pair(old, fresh)?;
    if old.is_blocked() || fresh.is_blocked() {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn valid_oid(oid: &str, is_oid: OidFn<'_>) -> bool {
    if !matches!(oid.len(), 40 | 64) {
        return false;
    }
    if oid.bytes().all(|b| !b.is_ascii_uppercase()) {
        is_oid(oid)
    } else {
        is_oid(&oid.to_ascii_lowercase())
    }
}

fn valid_ref_name(name: &str, max_u16_len: usize, safe_text: SafeTextFn<'_>) -> bool {
    !name.is_empty()
        && utf16_len(name) <= max_u16_len
        && !name.starts_with(['-', '/'])
        && !name.ends_with(['/', '.'])
        && !matches!(name, "@" | "HEAD")
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains("//")
        && !name.bytes().any(|b| {
            b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
        })
        && name
            .split('/')
            .all(|s| !s.is_empty() && !s.starts_with('.') && !s.ends_with(".lock"))
        && safe_text(name)
}

fn valid_path(value: &str, safe_text: SafeTextFn<'_>) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_PATH_U16
        || value.contains('\\')
        || value.contains("<redacted>")
        || value.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
                || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
        || !safe_text(value)
    {
        return false;
    }
    value.split('/').all(|p| {
        let stem = p
            .split_once('.')
            .map_or(p, |(n, _)| n.trim_end_matches(' '))
            .to_ascii_lowercase();
        let dev = matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        ) || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|n| {
                let mut it = n.chars();
                matches!(
                    (it.next(), it.next()),
                    (Some('0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
                )
            });
        let b = p.as_bytes();
        let git = p.eq_ignore_ascii_case(".git")
            || (b.len() > 4
                && b[..4].eq_ignore_ascii_case(b"git~")
                && b[4..].iter().all(u8::is_ascii_digit));
        !p.is_empty()
            && utf16_len(p) <= MAX_SEGMENT_U16
            && !p.ends_with('.')
            && !p.ends_with(' ')
            && !dev
            && !git
    })
}

fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.bytes()
            .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
            .sum()
    }
}

fn validate_abs_dir(root: &Path) -> Result<(), &'static str> {
    let raw = root.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw.is_empty()
        || raw.chars().any(char::is_control)
        || !root.is_absolute()
        || root.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(OPERATION_RESTRICTED);
    }
    if cfg!(windows) {
        let s = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        let b = s.as_bytes();
        if s.contains('"')
            || !(b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/'))
        {
            return Err(OPERATION_RESTRICTED);
        }
    } else if !raw.starts_with('/') {
        return Err(OPERATION_RESTRICTED);
    }
    let meta = fs::symlink_metadata(root).map_err(|_| OPERATION_RESTRICTED)?;
    if !meta.is_dir() || is_symlink_or_reparse(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn ensure_not_in_repo(start: &Path) -> Result<(), &'static str> {
    let mut cur = Some(start);
    for _ in 0..MAX_ANCESTOR_STEPS {
        let Some(dir) = cur else {
            return Ok(());
        };
        match fs::symlink_metadata(dir.join(".git")) {
            Ok(_) => return Err(OPERATION_RESTRICTED),
            Err(err) if is_gone_error(&err) => {}
            Err(_) => return Err(REQUEST_FAILED),
        }
        if fs::symlink_metadata(dir.join("HEAD")).is_ok()
            && fs::symlink_metadata(dir.join("objects")).is_ok()
        {
            return Err(OPERATION_RESTRICTED);
        }
        cur = dir.parent().filter(|p| *p != dir);
    }
    Err(OPERATION_RESTRICTED)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        let ft = meta.file_type();
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || ft.is_symlink()
            || ft.is_symlink_dir()
            || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn is_gone_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 2 | 3 | 15 | 267);
    }
    false
}

// Once Git has started, never send the same request through the sidecar.
// A stopped sequence with unmerged files is an operation the user can resume.
pub(super) fn finish_failed(root: &Path, data: &Value, log: &str) -> Result<Value, &'static str> {
    let action = data["action"].as_str().ok_or("request_failed")?;
    let kind = match action {
        "cherryPick" => "cherry-pick",
        "revert" => "revert",
        "continueOperation" => data["kind"].as_str().ok_or("request_failed")?,
        _ => return Err("request_failed"),
    };
    let git_dir =
        super::run(root, &["rev-parse", "--absolute-git-dir"]).map_err(|_| "request_failed")?;
    let dir = Path::new(git_dir.trim_end());
    let head = if kind == "cherry-pick" {
        "CHERRY_PICK_HEAD"
    } else {
        "REVERT_HEAD"
    };
    let has_head = dir.join(head).is_file();
    if has_head
        && !super::run(root, &["ls-files", "--unmerged", "-z"])
            .map_err(|_| "request_failed")?
            .is_empty()
    {
        return Ok(json!({"kind":"done"}));
    }
    let lower = log.to_ascii_lowercase();
    let empty = has_head
        && (lower.contains("nothing to commit, working tree clean")
            || lower.contains(&format!("the previous {kind} is now empty")));
    if action != "continueOperation" && (empty || dir.join("sequencer/todo").is_file()) {
        let abort = super::WritePlan {
            args: vec![kind.to_owned(), "--abort".into()],
            stdin: None,
        };
        super::command::prepare_write(root, abort)
            .map_err(|_| "request_failed")?
            .execute()?;
    }
    Err(if empty { "conflict" } else { "request_failed" })
}
