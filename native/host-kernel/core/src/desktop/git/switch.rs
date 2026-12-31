//! Native desktop branch listing and write planning for local single-root
//! `switch` and `workspaceSwitch` actions.
//!
//! Mirrors pane `'branches'` and `'switch'` / `'workspaceSwitch'` in
//! `native/desktop/preview/live-git.ts` and `src/shared/branch-name.ts`. Never runs
//! mutating Git commands: `prepare` validates authorization and preflight invariants
//! and returns a pure `super::WritePlan`.

use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

const NEEDS_HOST: &str = "needs_host";
const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const HEADS_PREFIX: &str = "refs/heads/";
const LIST_BUDGET: isize = 512 * 1024;
const MAX_BRANCH_LENGTH: usize = 100;
const MAX_TAG_NAME_LENGTH: usize = 250;

/// Returns wire DATA for the normal Git pane `'branches'` action.
///
/// Reads raw local and remote refs via `super::workspace::read_raw_branches` so
/// redaction is checked against the unredacted branch names (marking redacted
/// branches non-selectable), and reads remotes via `git config -z --list`.
/// Delegates via `Err("needs_host")` on linked worktrees or remotes whose
/// host-side labels cannot be safely replicated.
pub(super) fn branches(root: &Path) -> Result<Value, &'static str> {
    let has_env_glab = ["GITLAB_HOST", "GITLAB_URI", "GLAB_CONFIG_DIR"]
        .iter()
        .any(|k| std::env::var_os(k).is_some());
    branches_from_raw(
        root,
        has_env_glab,
        super::workspace::read_raw_branches,
        super::run,
        super::safe_text,
        Some(&super::redact),
    )
}

/// Validates a `workspaceSwitch` request payload before reading repository state,
/// ensuring malformed requests always return `invalid_request` even on non-Git
/// or blocked folders.
pub(super) fn validate_workspace_switch_request(request: &Value) -> Result<(), &'static str> {
    let obj = request.as_object().ok_or(INVALID_REQUEST)?;
    if obj.get("action").and_then(Value::as_str) != Some("workspaceSwitch")
        || obj.len() != 4
        || !obj
            .get("project")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.is_empty())
    {
        return Err(INVALID_REQUEST);
    }
    let branch = obj
        .get("branch")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    let _create = obj
        .get("create")
        .and_then(Value::as_bool)
        .ok_or(INVALID_REQUEST)?;
    if !is_valid_ref_name(branch, MAX_BRANCH_LENGTH) || !super::safe_text(branch) {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

/// The pane may only switch to a selectable branch it previously listed.
/// Never force the checkout. Git can carry unrelated changes across branches
/// and reports conflicting paths if a tracked file would be overwritten.
pub(super) fn prepare(
    root: &Path,
    request: &Value,
    fresh: &Value,
    listed: Option<&Value>,
) -> Result<super::WritePlan, &'static str> {
    prepare_with(root, request, fresh, listed, super::run, super::safe_text)
}

fn branches_from_raw<W, R, S>(
    root: &Path,
    has_env_glab: bool,
    read_raw: W,
    run: R,
    safe: S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, &'static str>
where
    W: Fn(
        &Path,
    ) -> Result<
        (
            Vec<super::workspace::LocalBranch>,
            Vec<super::workspace::RemoteBranch>,
        ),
        &'static str,
    >,
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let (local, remote_refs) = read_raw(root)?;
    let mut budget = LIST_BUDGET;
    let mut out = Vec::with_capacity(local.len() + remote_refs.len());

    let format_name = |name: &str| -> Result<(String, bool), &'static str> {
        if let Some(redact) = redact {
            if name
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return Err(NEEDS_HOST);
            }
            let shown = redact(name);
            let ok = shown == name;
            Ok((shown, ok))
        } else if safe(name) {
            Ok((name.to_owned(), true))
        } else {
            Err(NEEDS_HOST)
        }
    };

    for b in &local {
        budget = budget.saturating_sub(b.name.encode_utf16().count().saturating_add(64) as isize);
        if budget < 0 {
            break;
        }
        let (shown_name, unchanged) = format_name(&b.name)?;
        let selectable = !b.current && unchanged && is_valid_ref_name(&b.name, MAX_TAG_NAME_LENGTH);
        out.push(json!({
            "name": shown_name,
            "current": b.current,
            "remote": false,
            "selectable": selectable,
            "committedAt": b.committed_at,
            "inWorktree": false,
        }));
    }

    for b in &remote_refs {
        budget = budget.saturating_sub(b.name.encode_utf16().count().saturating_add(64) as isize);
        if budget < 0 {
            break;
        }
        let (shown_name, _) = format_name(&b.name)?;
        out.push(json!({
            "name": shown_name,
            "current": false,
            "remote": true,
            "selectable": false,
            "committedAt": b.committed_at,
            "inWorktree": false,
        }));
    }

    let remotes = parse_remotes(
        &run(root, &["config", "-z", "--list"])?,
        has_env_glab,
        &safe,
        redact,
    )?;
    let omitted = local
        .len()
        .saturating_add(remote_refs.len())
        .saturating_sub(out.len());
    Ok(json!({ "branches": out, "remotes": remotes, "omitted": omitted }))
}

#[cfg(test)]
fn branches_with<W, R, S>(
    root: &Path,
    has_env_glab: bool,
    workspace_branches: W,
    run: R,
    safe: S,
) -> Result<Value, &'static str>
where
    W: Fn(&Path) -> Result<Value, &'static str>,
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    branches_with_redactor(root, has_env_glab, workspace_branches, run, safe, None)
}

#[cfg(test)]
fn branches_with_redactor<W, R, S>(
    root: &Path,
    has_env_glab: bool,
    workspace_branches: W,
    run: R,
    safe: S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Value, &'static str>
where
    W: Fn(&Path) -> Result<Value, &'static str>,
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let ws = workspace_branches(root)?;
    if ws.get("omitted").and_then(Value::as_u64) != Some(0) {
        return Err(NEEDS_HOST);
    }
    let local = ws
        .get("branches")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    let remote_refs = ws
        .get("remoteBranches")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    let mut budget = LIST_BUDGET;
    let mut out = Vec::with_capacity(local.len() + remote_refs.len());

    for (is_remote, items) in [(false, local), (true, remote_refs)] {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
            let current = if is_remote {
                false
            } else {
                if item
                    .get("inWorktree")
                    .and_then(Value::as_bool)
                    .ok_or(NEEDS_HOST)?
                {
                    return Err(NEEDS_HOST);
                }
                item.get("current")
                    .and_then(Value::as_bool)
                    .ok_or(NEEDS_HOST)?
            };
            let committed_at = match item.get("committedAt") {
                Some(v) if v.is_number() => v.clone(),
                Some(Value::Null) | None => Value::Null,
                _ => return Err(NEEDS_HOST),
            };
            budget = budget.saturating_sub(name.encode_utf16().count().saturating_add(64) as isize);
            if budget < 0 {
                break;
            }
            let (shown_name, unchanged) = if let Some(redact) = redact {
                if name
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                {
                    return Err(NEEDS_HOST);
                }
                let shown = redact(name);
                let ok = shown == name;
                (shown, ok)
            } else {
                if !safe(name) {
                    return Err(NEEDS_HOST);
                }
                (name.to_owned(), true)
            };
            let selectable =
                !is_remote && !current && unchanged && is_valid_ref_name(name, MAX_TAG_NAME_LENGTH);
            out.push(json!({
                "name": shown_name, "current": current, "remote": is_remote,
                "selectable": selectable, "committedAt": committed_at, "inWorktree": false,
            }));
        }
    }

    let remotes = parse_remotes(
        &run(root, &["config", "-z", "--list"])?,
        has_env_glab,
        &safe,
        redact,
    )?;
    let omitted = local
        .len()
        .saturating_add(remote_refs.len())
        .saturating_sub(out.len());
    Ok(json!({ "branches": out, "remotes": remotes, "omitted": omitted }))
}

fn prepare_with<R, S>(
    root: &Path,
    request: &Value,
    fresh: &Value,
    listed: Option<&Value>,
    run: R,
    safe: S,
) -> Result<super::WritePlan, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let obj = request.as_object().ok_or(INVALID_REQUEST)?;
    let is_workspace = match obj.get("action").and_then(Value::as_str) {
        Some("switch") => false,
        Some("workspaceSwitch") => true,
        _ => return Err(INVALID_REQUEST),
    };
    if !obj
        .get("project")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.is_empty())
    {
        return Err(INVALID_REQUEST);
    }

    let (branch, create) = if is_workspace {
        if obj.len() != 4 {
            return Err(INVALID_REQUEST);
        }
        let branch = obj
            .get("branch")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let create = obj
            .get("create")
            .and_then(Value::as_bool)
            .ok_or(INVALID_REQUEST)?;
        if !is_valid_ref_name(branch, MAX_BRANCH_LENGTH) || !safe(branch) {
            return Err(INVALID_REQUEST);
        }
        (branch, create)
    } else {
        let valid_keys = obj.keys().all(|k| {
            matches!(
                k.as_str(),
                "project" | "action" | "version" | "branch" | "create" | "confirmed" | "handle"
            )
        });
        let valid_ver = obj
            .get("version")
            .and_then(Value::as_u64)
            .is_some_and(|v| v > 0 && v <= u32::MAX as u64);
        if !valid_keys
            || !valid_ver
            || obj
                .get("confirmed")
                .is_some_and(|v| v != &Value::Bool(true))
        {
            return Err(INVALID_REQUEST);
        }
        let branch = obj
            .get("branch")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let create = match obj.get("create") {
            None => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => return Err(INVALID_REQUEST),
        };
        if let Some(handle) = obj.get("handle") {
            return match handle {
                Value::Null | Value::String(_) => Err(NEEDS_HOST),
                _ => Err(INVALID_REQUEST),
            };
        }
        let ok = if create {
            is_valid_ref_name(branch, MAX_BRANCH_LENGTH) && safe(branch)
        } else {
            is_authorized_listed(listed, branch, &safe)
        };
        if !ok {
            return Err(INVALID_REQUEST);
        }
        (branch, create)
    };

    let current_branch = validate_fresh_root(fresh, is_workspace)?;
    if !create && current_branch == Some(branch) {
        return Err(if is_workspace {
            NEEDS_HOST
        } else {
            OPERATION_RESTRICTED
        });
    }

    let refs_out = run(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(worktreepath)%00",
            HEADS_PREFIX,
        ],
    )?;
    let local_refs = parse_local_refs(&refs_out)?;
    if create {
        if local_refs
            .iter()
            .any(|(existing, _)| has_ref_conflict(existing, branch))
        {
            return Err(NEEDS_HOST);
        }
    } else {
        let lower = branch.to_lowercase();
        let (mut exact_wt, mut folded) = (None, 0usize);
        for (existing, worktree) in &local_refs {
            if *existing == branch {
                exact_wt = Some(*worktree);
            }
            if existing.to_lowercase() == lower {
                folded += 1;
            }
        }
        // Require the exact local ref to exist, be unambiguous, and not be checked out elsewhere.
        if exact_wt != Some("") || folded != 1 {
            return Err(NEEDS_HOST);
        }
    }

    let flag = if create { "--create" } else { "--no-guess" };
    Ok(super::WritePlan {
        args: vec!["switch".to_owned(), flag.to_owned(), branch.to_owned()],
        stdin: None,
    })
}

fn validate_fresh_root(fresh: &Value, is_workspace: bool) -> Result<Option<&str>, &'static str> {
    let blocked = if is_workspace {
        NEEDS_HOST
    } else {
        OPERATION_RESTRICTED
    };
    let obj = fresh.as_object().ok_or(NEEDS_HOST)?;
    match obj.get("kind").and_then(Value::as_str) {
        Some("repo") => {}
        Some("empty" | "stale") => return Err(blocked),
        _ => return Err(NEEDS_HOST),
    }
    if obj.get("workspacePrefix").is_some_and(|v| !v.is_null()) {
        return Err(NEEDS_HOST);
    }
    if obj.get("operation").is_some_and(|v| !v.is_null()) {
        return Err(blocked);
    }
    match obj.get("conflicts").and_then(Value::as_u64) {
        Some(0) => {}
        Some(_) => return Err(blocked),
        None => return Err(NEEDS_HOST),
    }
    let oid = obj.get("oid").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
    if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(NEEDS_HOST);
    }
    let detached = obj
        .get("detached")
        .and_then(Value::as_bool)
        .ok_or(NEEDS_HOST)?;
    let current = match (detached, obj.get("branch")) {
        (true, Some(Value::Null) | None) => None,
        (false, Some(Value::String(name))) if !name.is_empty() => Some(name.as_str()),
        _ => return Err(NEEDS_HOST),
    };
    Ok(current)
}

fn is_authorized_listed<S: Fn(&str) -> bool>(
    listed: Option<&Value>,
    branch: &str,
    safe: &S,
) -> bool {
    is_valid_ref_name(branch, MAX_TAG_NAME_LENGTH)
        && safe(branch)
        && listed
            .and_then(|v| v.get("branches"))
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    item.get("name").and_then(Value::as_str) == Some(branch)
                        && item.get("selectable").and_then(Value::as_bool) == Some(true)
                        && item.get("remote").and_then(Value::as_bool) == Some(false)
                        && item.get("current").and_then(Value::as_bool) == Some(false)
                        && item.get("inWorktree").and_then(Value::as_bool) == Some(false)
                })
            })
}

/// Validates a Git branch or ref name per `src/shared/branch-name.ts` (`branchFormatProblem`).
pub(super) fn is_valid_ref_name(name: &str, max_u16_len: usize) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= max_u16_len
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
}

fn has_ref_conflict(existing: &str, candidate: &str) -> bool {
    let (a, b) = (existing.to_lowercase(), candidate.to_lowercase());
    a == b
        || a.strip_prefix(&b).is_some_and(|r| r.starts_with('/'))
        || b.strip_prefix(&a).is_some_and(|r| r.starts_with('/'))
}

fn parse_local_refs(output: &str) -> Result<Vec<(&str, &str)>, &'static str> {
    if output.is_empty() {
        return Ok(Vec::new());
    }
    if !output.ends_with("\0\n") && !output.ends_with("\0\r\n") {
        return Err(NEEDS_HOST);
    }
    let mut parts = output.split('\0');
    let mut refs = Vec::new();
    while let Some(raw_ref) = parts.next() {
        let refname = raw_ref.trim_start_matches(['\r', '\n']);
        if refname.is_empty() {
            return if parts.next().is_some() {
                Err(NEEDS_HOST)
            } else {
                Ok(refs)
            };
        }
        let worktree = parts.next().ok_or(NEEDS_HOST)?;
        let name = refname
            .strip_prefix(HEADS_PREFIX)
            .filter(|n| !n.is_empty())
            .ok_or(NEEDS_HOST)?;
        refs.push((name, worktree));
    }
    Ok(refs)
}

fn parse_remotes<S: Fn(&str) -> bool>(
    config_z: &str,
    has_env_glab: bool,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<Vec<Value>, &'static str> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for record in config_z.split('\0').filter(|r| !r.is_empty()) {
        if record.starts_with("remote.") && record.matches('\n').count() > 1 {
            return Err(NEEDS_HOST);
        }
        let (key, url) = record.split_once('\n').unwrap_or((record, ""));
        let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|r| r.strip_suffix(".url"))
        else {
            continue;
        };
        // Keep the first fetch URL per remote, matching git and remotesFromConfigEntries.
        if name.is_empty() || !seen.insert(name) || name.starts_with('-') {
            continue;
        }
        if !safe(name) {
            // Matching `live-git.ts`: remotes whose name changes under redaction are skipped.
            if redact.is_some() {
                continue;
            }
            return Err(NEEDS_HOST);
        }
        let raw_label = remote_label(name, url, has_env_glab)?;
        let label = if let Some(redact) = redact {
            if raw_label
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return Err(NEEDS_HOST);
            }
            redact(&raw_label)
        } else {
            if !safe(&raw_label) {
                return Err(NEEDS_HOST);
            }
            raw_label
        };
        out.push(json!({ "name": name, "label": label }));
    }
    Ok(out)
}

fn remote_label(name: &str, url: &str, has_env_glab: bool) -> Result<String, &'static str> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Ok(name.to_owned());
    }
    if trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(NEEDS_HOST);
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return if rest.starts_with('/') {
                Ok(name.to_owned())
            } else {
                Err(NEEDS_HOST)
            };
        }
        let ok_scheme = scheme.eq_ignore_ascii_case("http")
            || scheme.eq_ignore_ascii_case("https")
            || scheme.eq_ignore_ascii_case("ssh")
            || scheme.eq_ignore_ascii_case("git");
        let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        let no_user = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = match no_user.rfind(':') {
            Some(i) if no_user[i + 1..].bytes().all(|b| b.is_ascii_digit()) => &no_user[..i],
            _ => no_user,
        };
        if !ok_scheme || !is_simple_host(host) {
            return Err(NEEDS_HOST);
        }
        let lower = host.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "github.com" | "www.github.com" | "ssh.github.com"
        ) && let Some((owner, repo)) = parse_github_path(tail)
        {
            return Ok(format!("github.com/{owner}/{repo}"));
        }
        if !has_env_glab
            && matches!(
                lower.as_str(),
                "gitlab.com" | "www.gitlab.com" | "altssh.gitlab.com"
            )
            && let Some(full_path) = parse_standard_gitlab_path(tail, Some(scheme))
        {
            return Ok(format!("gitlab.com/{full_path}"));
        }
        if has_env_glab || lower.split(['.', '-']).any(|p| p == "gitlab") {
            return Err(NEEDS_HOST);
        }
        let path = tail.find(['?', '#']).map_or(tail, |i| &tail[..i]);
        let path_ok = path.is_empty()
            || (path.starts_with('/')
                && path
                    .bytes()
                    .all(|b| b > 0x20 && b < 0x7f && !matches!(b, b'\\' | b'%' | b'?' | b'#'))
                && !path.split('/').any(|s| matches!(s, "." | "..")));
        return if path_ok {
            Ok(format!("{lower}{}", path.trim_end_matches('/')))
        } else {
            Err(NEEDS_HOST)
        };
    }
    let b = trimmed.as_bytes();
    if trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'/' | b'\\'))
    {
        return Ok(name.to_owned());
    }
    let (before, after) = trimmed.split_once(':').ok_or(NEEDS_HOST)?;
    if after.is_empty() || after.starts_with("//") || before.contains(['/', '\\']) {
        return Err(NEEDS_HOST);
    }
    let host = match before.split_once('@') {
        Some((u, h)) if !u.is_empty() && !h.is_empty() && !h.contains('@') => h,
        None if !before.is_empty() => before,
        _ => return Err(NEEDS_HOST),
    };
    if is_simple_host(host) {
        let lower = host.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "github.com" | "www.github.com" | "ssh.github.com"
        ) && let Some((owner, repo)) = parse_github_path(after)
        {
            return Ok(format!("github.com/{owner}/{repo}"));
        }
        if !has_env_glab
            && matches!(
                lower.as_str(),
                "gitlab.com" | "www.gitlab.com" | "altssh.gitlab.com"
            )
            && let Some(full_path) = parse_standard_gitlab_path(after, None)
        {
            return Ok(format!("gitlab.com/{full_path}"));
        }
        if has_env_glab || lower.split(['.', '-']).any(|p| p == "gitlab") {
            return Err(NEEDS_HOST);
        }
        // Non-GitHub/GitLab SCP-style SSH URLs are not parsed by `URL.parse`, so
        // `safeRemoteLabel` in `live-git.ts` falls back to the remote name.
        return Ok(name.to_owned());
    }
    Err(NEEDS_HOST)
}

fn parse_standard_gitlab_path(path: &str, scheme: Option<&str>) -> Option<String> {
    if scheme.is_some_and(|s| !s.eq_ignore_ascii_case("https") && !s.eq_ignore_ascii_case("ssh"))
        || path.contains('?')
        || path.contains('#')
        || path.contains("//")
    {
        return None;
    }
    let s = path.strip_prefix('/').unwrap_or(path);
    let s = s.strip_suffix('/').unwrap_or(s);
    let segs: Vec<&str> = s.split('/').collect();
    if !(2..=21).contains(&segs.len()) {
        return None;
    }
    let mut out = Vec::with_capacity(segs.len());
    for (idx, &raw) in segs.iter().enumerate() {
        let is_last = idx + 1 == segs.len();
        let has_git_ext =
            |v: &str| v.len() >= 4 && v.as_bytes()[v.len() - 4..].eq_ignore_ascii_case(b".git");
        let seg = if is_last && has_git_ext(raw) {
            &raw[..raw.len() - 4]
        } else {
            raw
        };
        let b = seg.as_bytes();
        if seg.is_empty()
            || matches!(seg, "." | ".." | "-")
            || seg.ends_with('.')
            || (!is_last && has_git_ext(seg))
            || !(b[0].is_ascii_alphanumeric() || b[0] == b'_')
            || !b[1..]
                .iter()
                .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
        {
            return None;
        }
        out.push(seg);
    }
    Some(out.join("/"))
}

fn is_simple_host(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && !host.contains("..")
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn parse_github_path(path: &str) -> Option<(&str, &str)> {
    let s = path.strip_prefix('/').unwrap_or(path);
    let (owner, raw) = s.strip_suffix('/').unwrap_or(s).split_once('/')?;
    if raw.contains('/') {
        return None;
    }
    let repo = raw
        .strip_suffix(".git")
        .filter(|p| !p.is_empty())
        .unwrap_or(raw);
    let ok = |seg: &str| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    (ok(owner) && ok(repo)).then_some((owner, repo))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OID: &str = "1111111111111111111111111111111111111111";

    fn safe_ok(s: &str) -> bool {
        !s.contains("SECRET")
            && !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }

    fn clean_fresh(branch: Option<&str>, detached: bool) -> Value {
        json!({
            "kind": "repo", "workspacePrefix": Value::Null, "branch": branch, "oid": OID,
            "detached": detached, "operation": Value::Null, "conflicts": 0,
            "tracked": 0, "untracked": 0, "omitted": 0, "files": [],
        })
    }

    fn mock_refs(out: &'static str) -> impl Fn(&Path, &[&str]) -> Result<String, &'static str> {
        move |_, args| {
            if args.first() == Some(&"for-each-ref") {
                Ok(out.to_owned())
            } else {
                Err(NEEDS_HOST)
            }
        }
    }

    #[test]
    fn validates_branch_names_like_shared_rules() {
        assert!(is_valid_ref_name("feat/git-switch_1.0", MAX_BRANCH_LENGTH));
        for bad in [
            "", "-bad", "@", "HEAD", "a..b", "a@{b", "/a", "a/", "a//b", "a.", ".a", "a/.b",
            "a.lock", "a.lock/b", "a b", "a~1", "a^1", "a:b", "a?b", "a*b", "a[b", "a\\b",
        ] {
            assert!(
                !is_valid_ref_name(bad, MAX_BRANCH_LENGTH),
                "should reject {bad}"
            );
        }
        let long_101 = "a".repeat(101);
        assert!(!is_valid_ref_name(&long_101, MAX_BRANCH_LENGTH));
        assert!(is_valid_ref_name(&long_101, MAX_TAG_NAME_LENGTH));
    }

    #[test]
    fn branches_projects_refs_remotes_and_delegates_unsafe() {
        let ws = json!({
            "branches": [
                { "name": "main", "current": true, "oid": OID, "committedAt": 1700000000000i64, "inWorktree": false },
                { "name": "feat/ok", "current": false, "oid": OID, "committedAt": 1700000001000i64, "inWorktree": false }
            ],
            "remoteBranches": [{ "name": "origin/main", "oid": OID, "committedAt": 1700000000000i64 }],
            "omitted": 0
        });
        let cfg = concat!(
            "remote.origin.url\nhttps://user:SECRET@github.com/acme/app.git\0",
            "remote.origin.url\nhttps://ignored.example/second.git\0",
            "remote.ssh.url\ngit@github.com:acme/app.git\0",
            "remote.cb.url\nhttps://codeberg.org:443/acme/app.git/?token=SECRET#h\0",
            "remote.local.url\nfile:///tmp/bare.git\0",
            "remote.-bad.url\nhttps://github.com/acme/bad.git\0"
        );
        let res = branches_with(
            Path::new("/repo"),
            false,
            |_| Ok(ws.clone()),
            |_, _| Ok(cfg.to_owned()),
            safe_ok,
        )
        .expect("ok");
        assert_eq!(res["omitted"], 0);
        assert_eq!(res["branches"][0]["selectable"], false);
        assert_eq!(res["branches"][1]["selectable"], true);
        assert_eq!(res["branches"][2]["remote"], true);
        assert_eq!(
            res["remotes"],
            json!([
                { "name": "origin", "label": "github.com/acme/app" },
                { "name": "ssh", "label": "github.com/acme/app" },
                { "name": "cb", "label": "codeberg.org/acme/app.git" },
                { "name": "local", "label": "local" }
            ])
        );
        let empty = json!({ "branches": [], "remoteBranches": [], "omitted": 0 });
        let gl_res = branches_with(
            Path::new("/repo"),
            false,
            |_| Ok(empty.clone()),
            |_, _| {
                Ok(concat!(
                    "remote.gl.url\nhttps://gitlab.com/g/sub/r.git\0",
                    "remote.glssh.url\ngit@gitlab.com:g/r.git\0",
                    "remote.bb.url\ngit@bitbucket.org:org/repo.git\0"
                )
                .to_owned())
            },
            safe_ok,
        )
        .expect("standard gitlab and scp ssh remotes stay native");
        assert_eq!(
            gl_res["remotes"],
            json!([
                { "name": "gl", "label": "gitlab.com/g/sub/r" },
                { "name": "glssh", "label": "gitlab.com/g/r" },
                { "name": "bb", "label": "bb" }
            ])
        );
        assert_eq!(
            branches_with(
                Path::new("/repo"),
                false,
                |_| Ok(empty.clone()),
                |_, _| Ok(
                    "remote.selfgl.url\nhttps://gitlab.internal.example/g/r.git\0".to_owned()
                ),
                safe_ok
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(
            branches_with(
                Path::new("/repo"),
                false,
                |_| Ok(json!({ "branches": [], "remoteBranches": [], "omitted": 1 })),
                |_, _| Ok(String::new()),
                safe_ok
            ),
            Err(NEEDS_HOST)
        );
    }

    #[test]
    fn prepare_switch_and_workspace_switch_cover_auth_clean_and_conflicts() {
        let listed = json!({
            "branches": [
                { "name": "main", "current": true, "remote": false, "selectable": false, "committedAt": 1700000000000i64, "inWorktree": false },
                { "name": "feat/a", "current": false, "remote": false, "selectable": true, "committedAt": 1700000001000i64, "inWorktree": false }
            ],
            "remotes": [], "omitted": 0
        });
        let fresh = clean_fresh(Some("main"), false);
        let refs = "refs/heads/main\0/repo\0\nrefs/heads/feat/a\0\0\n";

        let req =
            json!({ "project": "/repo", "action": "switch", "version": 1, "branch": "feat/a" });
        let Ok(plan) = prepare_with(
            Path::new("/repo"),
            &req,
            &fresh,
            Some(&listed),
            mock_refs(refs),
            safe_ok,
        ) else {
            panic!("expected switch plan");
        };
        assert_eq!(plan.args, vec!["switch", "--no-guess", "feat/a"]);
        assert_eq!(plan.stdin, None);

        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &req,
                &fresh,
                None,
                mock_refs(refs),
                safe_ok
            ),
            Err(INVALID_REQUEST)
        ));
        let bad_confirm = json!({ "project": "/repo", "action": "switch", "version": 1, "branch": "feat/a", "confirmed": false });
        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &bad_confirm,
                &fresh,
                Some(&listed),
                mock_refs(refs),
                safe_ok
            ),
            Err(INVALID_REQUEST)
        ));
        let with_handle = json!({ "project": "/repo", "action": "switch", "version": 1, "branch": "feat/a", "handle": "sub-1" });
        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &with_handle,
                &fresh,
                Some(&listed),
                mock_refs(refs),
                safe_ok
            ),
            Err(NEEDS_HOST)
        ));
        let stale = clean_fresh(Some("feat/a"), false);
        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &req,
                &stale,
                Some(&listed),
                mock_refs(refs),
                safe_ok
            ),
            Err(OPERATION_RESTRICTED)
        ));
        let mut dirty = fresh.clone();
        dirty["tracked"] = json!(1);
        let guarded = prepare_with(
            Path::new("/repo"),
            &req,
            &dirty,
            Some(&listed),
            mock_refs(refs),
            safe_ok,
        )
        .unwrap();
        assert_eq!(guarded.args, ["switch", "--no-guess", "feat/a"]);
        let other_wt = "refs/heads/main\0/repo\0\nrefs/heads/feat/a\0/other-wt\0\n";
        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &req,
                &fresh,
                Some(&listed),
                mock_refs(other_wt),
                safe_ok
            ),
            Err(NEEDS_HOST)
        ));

        let create_req = json!({ "project": "/repo", "action": "switch", "version": 2, "branch": "topic/new", "create": true, "confirmed": true });
        let Ok(cplan) = prepare_with(
            Path::new("/repo"),
            &create_req,
            &fresh,
            None,
            mock_refs(refs),
            safe_ok,
        ) else {
            panic!("expected create plan");
        };
        assert_eq!(cplan.args, vec!["switch", "--create", "topic/new"]);
        let df_req = json!({ "project": "/repo", "action": "switch", "version": 2, "branch": "feat", "create": true });
        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &df_req,
                &fresh,
                None,
                mock_refs(refs),
                safe_ok
            ),
            Err(NEEDS_HOST)
        ));

        let ws_req = json!({ "project": "/repo", "action": "workspaceSwitch", "branch": "feat/a", "create": false });
        let Ok(wplan) = prepare_with(
            Path::new("/repo"),
            &ws_req,
            &fresh,
            None,
            mock_refs(refs),
            safe_ok,
        ) else {
            panic!("expected workspaceSwitch plan");
        };
        assert_eq!(wplan.args, vec!["switch", "--no-guess", "feat/a"]);
        let ws_extra = json!({ "project": "/repo", "action": "workspaceSwitch", "branch": "feat/a", "create": false, "version": 1 });
        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &ws_extra,
                &fresh,
                None,
                mock_refs(refs),
                safe_ok
            ),
            Err(INVALID_REQUEST)
        ));
        let ws_missing = json!({ "project": "/repo", "action": "workspaceSwitch", "branch": "ghost", "create": false });
        assert!(matches!(
            prepare_with(
                Path::new("/repo"),
                &ws_missing,
                &fresh,
                None,
                mock_refs(refs),
                safe_ok
            ),
            Err(NEEDS_HOST)
        ));
    }

    #[test]
    fn branches_from_raw_redacts_and_disables_selection_on_secret_branch() {
        let res = branches_from_raw(
            Path::new("/repo"),
            false,
            |_| {
                Ok((
                    vec![
                        super::super::workspace::LocalBranch {
                            name: "main".into(),
                            current: true,
                            oid: Some(OID.into()),
                            committed_at: Some(1_700_000_000_000),
                        },
                        super::super::workspace::LocalBranch {
                            name: "feat/SECRET".into(),
                            current: false,
                            oid: Some(OID.into()),
                            committed_at: Some(1_700_000_001_000),
                        },
                        super::super::workspace::LocalBranch {
                            name: "feat/clean".into(),
                            current: false,
                            oid: Some(OID.into()),
                            committed_at: Some(1_700_000_002_000),
                        },
                    ],
                    vec![super::super::workspace::RemoteBranch {
                        name: "origin/SECRET".into(),
                        oid: OID.into(),
                        committed_at: Some(1_700_000_000_000),
                    }],
                ))
            },
            |_, _| Ok(String::new()),
            safe_ok,
            Some(&|s| s.replace("SECRET", "<redacted>")),
        )
        .expect("redacted branch list succeeds natively");

        let branches = res["branches"].as_array().unwrap();
        assert_eq!(branches.len(), 4);
        assert_eq!(branches[1]["name"], "feat/<redacted>");
        assert_eq!(branches[1]["selectable"], false);
        assert_eq!(branches[2]["name"], "feat/clean");
        assert_eq!(branches[2]["selectable"], true);
        assert_eq!(branches[3]["name"], "origin/<redacted>");
        assert_eq!(branches[3]["remote"], true);
        assert_eq!(branches[3]["selectable"], false);
    }
}
