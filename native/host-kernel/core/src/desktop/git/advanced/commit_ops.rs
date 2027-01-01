//! Commit-level write planning for `createBranch`, `createTag`, `cherryPick`,
//! `revert`, `continueOperation`, and `abortOperation`.

use super::{
    CONFLICT, Deps, INVALID_REQUEST, MAX_BRANCH_LENGTH, MAX_COMMIT_ACTION_OIDS,
    MAX_TAG_MESSAGE_U16, MAX_TAG_NAME_LENGTH, NOT_FOUND, OPERATION_RESTRICTED, REQUEST_FAILED,
    check_matching_repo_pair, check_matching_writable_pair, check_optional_confirmed,
    parse_repo_status, utf16_len, valid_oid, valid_ref_name,
};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

const HEADS_PREFIX: &str = "refs/heads/";
const TAGS_PREFIX: &str = "refs/tags/";

pub(super) fn prepare_create_branch(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<super::super::WritePlan, &'static str> {
    (deps.fields)(data, &["branch", "from"], &["checkout", "confirmed"])?;
    check_optional_confirmed(data)?;

    let branch = data
        .get("branch")
        .and_then(Value::as_str)
        .filter(|b| valid_ref_name(b, MAX_BRANCH_LENGTH, deps.safe_text))
        .ok_or(INVALID_REQUEST)?;
    let from = data
        .get("from")
        .and_then(Value::as_str)
        .filter(|o| valid_oid(o, deps.is_oid))
        .ok_or(INVALID_REQUEST)?;
    let checkout = match data.get("checkout") {
        None => true,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(INVALID_REQUEST),
    };

    let old_st = parse_repo_status(old, deps.is_oid)?;
    let fresh_st = parse_repo_status(fresh, deps.is_oid)?;
    check_matching_writable_pair(&old_st, &fresh_st)?;

    if checkout && fresh_st.oid.is_none() {
        return Err(OPERATION_RESTRICTED);
    }

    let resolved_oid = resolve_commit_oid(root, from, deps)?;
    let refs_out = (deps.run)(
        root,
        &["for-each-ref", "--format=%(refname)%00", HEADS_PREFIX],
    )?;
    let existing = parse_ref_names(&refs_out, HEADS_PREFIX)?;
    if existing.iter().any(|name| has_ref_conflict(name, branch)) {
        return Err(CONFLICT);
    }

    let args = if checkout {
        vec![
            "switch".to_owned(),
            "--no-track".to_owned(),
            "--create".to_owned(),
            branch.to_owned(),
            resolved_oid,
        ]
    } else {
        vec![
            "branch".to_owned(),
            "--no-track".to_owned(),
            "--".to_owned(),
            branch.to_owned(),
            resolved_oid,
        ]
    };
    Ok(super::super::WritePlan { args, stdin: None })
}

pub(super) fn prepare_create_tag(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<super::super::WritePlan, &'static str> {
    (deps.fields)(data, &["name", "oid"], &["message", "confirmed"])?;
    check_optional_confirmed(data)?;

    let name = data
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| valid_ref_name(n, MAX_TAG_NAME_LENGTH, deps.safe_text))
        .ok_or(INVALID_REQUEST)?;
    let oid = data
        .get("oid")
        .and_then(Value::as_str)
        .filter(|o| valid_oid(o, deps.is_oid))
        .ok_or(INVALID_REQUEST)?;
    let message = match data.get("message") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if utf16_len(s) > MAX_TAG_MESSAGE_U16 || s.contains('\0') || !(deps.safe_text)(s) {
                return Err(INVALID_REQUEST);
            }
            (!s.trim().is_empty()).then_some(s.as_str())
        }
        Some(_) => return Err(INVALID_REQUEST),
    };

    let old_st = parse_repo_status(old, deps.is_oid)?;
    let fresh_st = parse_repo_status(fresh, deps.is_oid)?;
    check_matching_writable_pair(&old_st, &fresh_st)?;

    let resolved_oid = resolve_commit_oid(root, oid, deps)?;
    let refs_out = (deps.run)(
        root,
        &["for-each-ref", "--format=%(refname)%00", TAGS_PREFIX],
    )?;
    let existing = parse_ref_names(&refs_out, TAGS_PREFIX)?;
    if existing.iter().any(|item| has_ref_conflict(item, name)) {
        return Err(CONFLICT);
    }

    match message {
        None => Ok(super::super::WritePlan {
            args: vec![
                "tag".to_owned(),
                "--".to_owned(),
                name.to_owned(),
                resolved_oid,
            ],
            stdin: None,
        }),
        Some(msg) => Ok(super::super::WritePlan {
            args: vec![
                "tag".to_owned(),
                "-a".to_owned(),
                "--cleanup=whitespace".to_owned(),
                "-F".to_owned(),
                "-".to_owned(),
                "--".to_owned(),
                name.to_owned(),
                resolved_oid,
            ],
            stdin: Some(msg.as_bytes().to_vec()),
        }),
    }
}

pub(super) fn prepare_cherry_pick(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<super::super::WritePlan, &'static str> {
    prepare_commit_sequence(root, data, old, fresh, true, deps)
}

pub(super) fn prepare_revert(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<super::super::WritePlan, &'static str> {
    prepare_commit_sequence(root, data, old, fresh, false, deps)
}

fn prepare_commit_sequence(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    is_cherry_pick: bool,
    deps: &Deps<'_>,
) -> Result<super::super::WritePlan, &'static str> {
    (deps.fields)(data, &[], &["oid", "oids", "confirmed"])?;
    check_optional_confirmed(data)?;
    let raw_oids = parse_commit_action_oids(data, deps)?;

    let old_st = parse_repo_status(old, deps.is_oid)?;
    let fresh_st = parse_repo_status(fresh, deps.is_oid)?;
    check_matching_writable_pair(&old_st, &fresh_st)?;

    if fresh_st.oid.is_none() {
        return Err(OPERATION_RESTRICTED);
    }

    let ordered = order_commit_oids(root, &raw_oids, is_cherry_pick, deps)?;
    for oid in &ordered {
        let parents = read_commit_parents(root, oid, deps)?;
        if parents.len() >= 2 {
            return Err(OPERATION_RESTRICTED);
        }
        if is_cherry_pick {
            let not_on_head = (deps.run)(root, &["rev-list", "-n", "1", oid, "--not", "HEAD"])?;
            if not_on_head.trim().is_empty() {
                return Err(OPERATION_RESTRICTED);
            }
        }
    }

    let mut args = Vec::with_capacity(ordered.len() + 2);
    if is_cherry_pick {
        args.push("cherry-pick".to_owned());
    } else {
        args.push("revert".to_owned());
        args.push("--no-edit".to_owned());
    }
    args.extend(ordered);
    Ok(super::super::WritePlan { args, stdin: None })
}

pub(super) fn prepare_continue_operation(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<super::super::WritePlan, &'static str> {
    let kind = parse_resumable_kind(data, deps)?;
    let old_st = parse_repo_status(old, deps.is_oid)?;
    let fresh_st = parse_repo_status(fresh, deps.is_oid)?;
    check_matching_repo_pair(&old_st, &fresh_st)?;

    if old_st.operation != Some(kind) || fresh_st.operation != Some(kind) || fresh_st.conflicts != 0
    {
        return Err(OPERATION_RESTRICTED);
    }

    check_operation_head(root, kind, fresh_st.oid, deps)?;
    let unmerged = (deps.run)(root, &["ls-files", "--unmerged", "-z"])?;
    if !unmerged.is_empty() {
        return Err(OPERATION_RESTRICTED);
    }

    Ok(super::super::WritePlan {
        args: vec![kind.to_owned(), "--continue".to_owned()],
        stdin: None,
    })
}

pub(super) fn prepare_abort_operation(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    deps: &Deps<'_>,
) -> Result<super::super::WritePlan, &'static str> {
    let kind = parse_resumable_kind(data, deps)?;
    let old_st = parse_repo_status(old, deps.is_oid)?;
    let fresh_st = parse_repo_status(fresh, deps.is_oid)?;
    check_matching_repo_pair(&old_st, &fresh_st)?;

    if old_st.operation != Some(kind) || fresh_st.operation != Some(kind) {
        return Err(OPERATION_RESTRICTED);
    }

    check_operation_head(root, kind, fresh_st.oid, deps)?;
    Ok(super::super::WritePlan {
        args: vec![kind.to_owned(), "--abort".to_owned()],
        stdin: None,
    })
}

fn parse_resumable_kind<'a>(data: &'a Value, deps: &Deps<'_>) -> Result<&'a str, &'static str> {
    (deps.fields)(data, &["kind"], &["confirmed"])?;
    check_optional_confirmed(data)?;
    match data.get("kind").and_then(Value::as_str) {
        Some(kind @ ("cherry-pick" | "revert")) => Ok(kind),
        _ => Err(INVALID_REQUEST),
    }
}

fn parse_commit_action_oids<'a>(
    data: &'a Value,
    deps: &Deps<'_>,
) -> Result<Vec<&'a str>, &'static str> {
    let raw_oid = data.get("oid");
    let raw_oids = data.get("oids");
    if raw_oid.is_some() == raw_oids.is_some() {
        return Err(INVALID_REQUEST);
    }
    if let Some(val) = raw_oid {
        let oid = val
            .as_str()
            .filter(|o| valid_oid(o, deps.is_oid))
            .ok_or(INVALID_REQUEST)?;
        return Ok(vec![oid]);
    }
    let arr = raw_oids
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= MAX_COMMIT_ACTION_OIDS)
        .ok_or(INVALID_REQUEST)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let oid = item
            .as_str()
            .filter(|o| valid_oid(o, deps.is_oid))
            .ok_or(INVALID_REQUEST)?;
        out.push(oid);
    }
    Ok(out)
}

fn resolve_commit_oid(root: &Path, raw: &str, deps: &Deps<'_>) -> Result<String, &'static str> {
    let spec = format!("{raw}^{{commit}}");
    let out = (deps.run)(root, &["rev-parse", "--verify", "--quiet", &spec]).map_err(|err| {
        if err == REQUEST_FAILED {
            NOT_FOUND
        } else {
            err
        }
    })?;
    let resolved = out.trim().to_ascii_lowercase();
    if !valid_oid(&resolved, deps.is_oid) {
        return Err(REQUEST_FAILED);
    }
    Ok(resolved)
}

fn read_commit_parents(
    root: &Path,
    oid: &str,
    deps: &Deps<'_>,
) -> Result<Vec<String>, &'static str> {
    let out = (deps.run)(
        root,
        &[
            "show",
            "-s",
            "--no-show-signature",
            "--format=%P",
            oid,
            "--",
        ],
    )?;
    let mut parents = Vec::new();
    for tok in out.split_whitespace() {
        let lower = tok.to_ascii_lowercase();
        if !valid_oid(&lower, deps.is_oid) {
            return Err(REQUEST_FAILED);
        }
        parents.push(lower);
    }
    Ok(parents)
}

/// Resolves, deduplicates, and topologically orders commit OIDs using
/// `git rev-list --date-order` (with an octopus merge-base lower bound when
/// available), matching `orderCommitOids` in `src/agent-host/git/commit-actions.ts`.
fn order_commit_oids(
    root: &Path,
    raw_oids: &[&str],
    oldest_first: bool,
    deps: &Deps<'_>,
) -> Result<Vec<String>, &'static str> {
    let mut unique = Vec::with_capacity(raw_oids.len());
    let mut seen = HashSet::with_capacity(raw_oids.len());
    for &raw in raw_oids {
        let resolved = resolve_commit_oid(root, raw, deps)?;
        if seen.insert(resolved.clone()) {
            unique.push(resolved);
        }
    }
    if unique.len() <= 1 {
        return Ok(unique);
    }

    let filter_ordered = |stdout: &str| -> Vec<String> {
        let mut out = Vec::with_capacity(unique.len());
        let mut added = HashSet::with_capacity(unique.len());
        for line in stdout.lines() {
            let oid = line.trim().to_ascii_lowercase();
            if !oid.is_empty() && seen.contains(&oid) && added.insert(oid.clone()) {
                out.push(oid);
            }
        }
        out
    };

    let mut newest_first: Option<Vec<String>> = None;

    let mut mb_args = Vec::with_capacity(unique.len() + 2);
    mb_args.push("merge-base");
    mb_args.push("--octopus");
    mb_args.extend(unique.iter().map(String::as_str));
    if let Ok(mb_out) = (deps.run)(root, &mb_args) {
        let base_oid = mb_out.trim().to_ascii_lowercase();
        if valid_oid(&base_oid, deps.is_oid) {
            let base_parents = read_commit_parents(root, &base_oid, deps)?;
            let stop_args: Vec<String> = base_parents.iter().map(|p| format!("^{p}")).collect();
            let mut rl_args = Vec::with_capacity(2 + unique.len() + stop_args.len());
            rl_args.push("rev-list");
            rl_args.push("--date-order");
            rl_args.extend(unique.iter().map(String::as_str));
            rl_args.extend(stop_args.iter().map(String::as_str));
            if let Ok(bounded) = (deps.run)(root, &rl_args) {
                let ordered = filter_ordered(&bounded);
                if ordered.len() == unique.len() {
                    newest_first = Some(ordered);
                }
            }
        }
    }

    let mut ordered = match newest_first {
        Some(list) => list,
        None => {
            let mut rl_args = Vec::with_capacity(2 + unique.len());
            rl_args.push("rev-list");
            rl_args.push("--date-order");
            rl_args.extend(unique.iter().map(String::as_str));
            let unbounded = (deps.run)(root, &rl_args)?;
            let mut list = filter_ordered(&unbounded);
            for oid in &unique {
                if !list.contains(oid) {
                    list.push(oid.clone());
                }
            }
            list
        }
    };

    if oldest_first {
        ordered.reverse();
    }
    Ok(ordered)
}

fn check_operation_head(
    root: &Path,
    kind: &str,
    head: Option<&str>,
    deps: &Deps<'_>,
) -> Result<(), &'static str> {
    let git_dir_raw = (deps.run)(root, &["rev-parse", "--absolute-git-dir"])?;
    let git_dir_str = git_dir_raw.trim_end_matches(['\r', '\n']);
    let git_dir = Path::new(git_dir_str);
    if git_dir_str.is_empty() || !git_dir.is_absolute() {
        return Err(REQUEST_FAILED);
    }
    if super::super::status::read_operation(git_dir, head)? != Some(kind) {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn parse_ref_names<'a>(output: &'a str, prefix: &str) -> Result<Vec<&'a str>, &'static str> {
    if output.is_empty() {
        return Ok(Vec::new());
    }
    if !output.ends_with("\0\n") && !output.ends_with("\0\r\n") {
        return Err(REQUEST_FAILED);
    }
    let mut parts = output.split('\0');
    let mut refs = Vec::new();
    while let Some(raw) = parts.next() {
        let refname = raw.trim_start_matches(['\r', '\n']);
        if refname.is_empty() {
            return if parts.next().is_some() {
                Err(REQUEST_FAILED)
            } else {
                Ok(refs)
            };
        }
        let name = refname
            .strip_prefix(prefix)
            .filter(|n| !n.is_empty())
            .ok_or(REQUEST_FAILED)?;
        refs.push(name);
    }
    Ok(refs)
}

fn has_ref_conflict(existing: &str, candidate: &str) -> bool {
    let (a, b) = (existing.to_lowercase(), candidate.to_lowercase());
    a == b
        || a.strip_prefix(&b).is_some_and(|r| r.starts_with('/'))
        || b.strip_prefix(&a).is_some_and(|r| r.starts_with('/'))
}
