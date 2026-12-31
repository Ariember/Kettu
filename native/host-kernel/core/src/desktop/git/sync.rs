//! Native desktop Git sync write planning and unpushed tag discovery.
//!
//! Mirrors `'fetch'`, `'pull'`, `'push'`, `'publishBranch'`, `'pushTags'`, and
//! pre-PR push planning from `native/desktop/preview/live-git.ts`,
//! `native/desktop/preview/live-git-pr.ts`, `src/agent-host/git/service.ts`,
//! `src/agent-host/git/operations.ts`, and `src/agent-host/git/push-tags.ts`.
//! Never executes mutating Git commands or force pushes: `prepare` and
//! `push_before_pr` validate preconditions and return a pure `super::WritePlan`.

use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const MAX_PUSH_TAGS: usize = 200;
const MAX_TAG_NAME_LENGTH: usize = 250;
const UNPUSHED_COMMIT_LIMIT: usize = 1_000;
const LS_REMOTE_PATTERN_LIMIT: usize = 50;
const TAGS_PREFIX: &str = "refs/tags/";

struct SyncOps<R, S> {
    run: R,
    safe: S,
}

struct UpstreamInfo<'a> {
    name: &'a str,
    ahead: u64,
    behind: u64,
}

struct PushInfo<'a> {
    remote: &'a str,
    branch: &'a str,
    set_upstream: bool,
    allowed: bool,
}

struct ParsedStatus<'a> {
    branch: Option<&'a str>,
    default_branch: Option<&'a str>,
    oid: Option<&'a str>,
    detached: bool,
    upstream: Option<UpstreamInfo<'a>>,
    remote_name: Option<&'a str>,
    push: Option<PushInfo<'a>>,
    blocked: bool,
}

struct LocalTag {
    name: String,
    oid: String,
    annotated: bool,
}

/// Validates and plans a local Git sync write (`fetch`, `pull`, `push`, or
/// `publishBranch`) against the snapshot (`old`) and freshly read (`fresh`)
/// wire status payloads. Never plans a force push.
pub(super) fn prepare(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    branches: Option<&Value>,
) -> Result<super::WritePlan, &'static str> {
    prepare_with(
        root,
        data,
        old,
        fresh,
        branches,
        SyncOps {
            run: super::run,
            safe: super::safe_text,
        },
    )
}

/// Reads local tags on unpushed commits that do not yet exist on the target
/// remote for the `'pushTags'` action. Returns `{ "tags": [...] }`.
pub(super) fn push_tags(
    root: &Path,
    data: &Value,
    status: &Value,
    branches: Option<&Value>,
) -> Result<Value, &'static str> {
    push_tags_with(
        root,
        data,
        status,
        branches,
        SyncOps {
            run: super::run,
            safe: super::safe_text,
        },
    )
}

/// Validates and plans the non-force branch push or publish required before
/// creating a pull request against a freshly read wire `status`.
pub(super) fn push_before_pr(
    root: &Path,
    status: &Value,
) -> Result<super::WritePlan, &'static str> {
    push_before_pr_with(
        root,
        status,
        SyncOps {
            run: super::run,
            safe: super::safe_text,
        },
    )
}

fn prepare_with<R, S>(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    branches: Option<&Value>,
    ops: SyncOps<R, S>,
) -> Result<super::WritePlan, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let action = data
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    match action {
        "fetch" => prepare_fetch(root, data, old, fresh, &ops.safe),
        "pull" => prepare_pull(root, data, old, fresh, ops),
        "push" => prepare_push(root, data, old, fresh, &ops.safe),
        "publishBranch" => prepare_publish_branch(root, data, old, fresh, branches, ops),
        _ => Err(super::HOST),
    }
}

fn prepare_fetch<S>(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    safe: &S,
) -> Result<super::WritePlan, &'static str>
where
    S: Fn(&str) -> bool,
{
    super::fields(data, &["remote"], &["confirmed"])?;
    let _ = optional_confirmed(data)?;
    let remote = data
        .get("remote")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(INVALID_REQUEST)?;
    let (old_s, fresh_s) = validate_status_pair(root, old, fresh, true)?;
    let expected = fetch_target(&old_s).ok_or(OPERATION_RESTRICTED)?;
    if expected != remote
        || expected.starts_with('-')
        || expected.chars().any(char::is_control)
        || !safe(expected)
        || fetch_target(&fresh_s) != Some(expected)
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(super::WritePlan {
        args: vec!["fetch".to_owned(), "--prune".to_owned()],
        stdin: None,
    })
}

fn prepare_pull<R, S>(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    ops: SyncOps<R, S>,
) -> Result<super::WritePlan, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    super::fields(data, &["upstream"], &["confirmed"])?;
    let _ = optional_confirmed(data)?;
    let upstream = data
        .get("upstream")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(INVALID_REQUEST)?;
    let (old_s, fresh_s) = validate_status_pair(root, old, fresh, false)?;
    let (Some(branch), Some(_oid)) = (old_s.branch, old_s.oid) else {
        return Err(OPERATION_RESTRICTED);
    };
    if old_s.detached || !(ops.safe)(upstream) {
        return Err(OPERATION_RESTRICTED);
    }
    let old_up = old_s.upstream.as_ref().ok_or(OPERATION_RESTRICTED)?;
    let fresh_up = fresh_s.upstream.as_ref().ok_or(OPERATION_RESTRICTED)?;
    if old_up.name != upstream
        || (old_up.ahead > 0 && old_up.behind > 0)
        || fresh_up.name != upstream
        || (fresh_up.ahead > 0 && fresh_up.behind > 0)
    {
        return Err(OPERATION_RESTRICTED);
    }
    if branch.starts_with('-') || !(ops.safe)(branch) {
        return Err(super::HOST);
    }

    let config_raw = (ops.run)(root, &["config", "-z", "--list"])?;
    let config = parse_config_entries(&config_raw);
    let has_tracking = last_config_value(&config, &format!("branch.{branch}.remote"))
        .is_some_and(|v| !v.is_empty())
        && last_config_value(&config, &format!("branch.{branch}.merge"))
            .is_some_and(|v| !v.is_empty());

    let args = if has_tracking {
        vec![
            "pull".to_owned(),
            "--ff-only".to_owned(),
            "--no-rebase".to_owned(),
        ]
    } else {
        // Branch was pushed without -u: upstream was inferred from refs/remotes/<remote>/<branch>.
        let push = fresh_s.push.as_ref().ok_or(super::HOST)?;
        if !push.allowed
            || push.remote == "."
            || format!("{}/{}", push.remote, push.branch) != upstream
            || !is_valid_remote_arg(push.remote, &ops.safe)
            || !is_valid_tag_name(push.branch)
            || !(ops.safe)(push.branch)
        {
            return Err(super::HOST);
        }
        vec![
            "pull".to_owned(),
            "--ff-only".to_owned(),
            "--no-rebase".to_owned(),
            "--".to_owned(),
            push.remote.to_owned(),
            format!("refs/heads/{}", push.branch),
        ]
    };
    Ok(super::WritePlan { args, stdin: None })
}

fn prepare_push<S>(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    safe: &S,
) -> Result<super::WritePlan, &'static str>
where
    S: Fn(&str) -> bool,
{
    super::fields(data, &["remote", "branch"], &["tags", "confirmed"])?;
    let confirmed = optional_confirmed(data)?;
    let remote = data
        .get("remote")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(INVALID_REQUEST)?;
    let target_branch = data
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(INVALID_REQUEST)?;
    let tags = validate_tags(data.get("tags"), safe)?;

    // Upstream confirms pushing straight to the default branch or atomically pushing tags.
    let to_default_old = old.get("defaultBranch").and_then(Value::as_str) == Some(target_branch);
    if (to_default_old || !tags.is_empty()) && !confirmed {
        return Err(INVALID_REQUEST);
    }

    let (old_s, fresh_s) = validate_status_pair(root, old, fresh, false)?;
    if fresh_s.default_branch == Some(target_branch) && !confirmed {
        return Err(OPERATION_RESTRICTED);
    }
    let (Some(local_branch), Some(_oid)) = (old_s.branch, old_s.oid) else {
        return Err(OPERATION_RESTRICTED);
    };
    if old_s.detached {
        return Err(OPERATION_RESTRICTED);
    }
    let old_push = old_s.push.as_ref().ok_or(OPERATION_RESTRICTED)?;
    let fresh_push = fresh_s.push.as_ref().ok_or(OPERATION_RESTRICTED)?;
    if !old_push.allowed
        || !fresh_push.allowed
        || old_push.remote != remote
        || old_push.branch != target_branch
        || fresh_push.remote != remote
        || fresh_push.branch != target_branch
        || remote == "."
        || !is_valid_remote_arg(remote, safe)
        || !is_valid_tag_name(target_branch)
        || !safe(target_branch)
        || !is_valid_tag_name(local_branch)
        || !safe(local_branch)
    {
        return Err(OPERATION_RESTRICTED);
    }

    // Never allow a force push when behind the target upstream.
    let target_upstream = format!("{remote}/{target_branch}");
    let behind_target = |st: &ParsedStatus<'_>| {
        st.upstream
            .as_ref()
            .is_some_and(|u| u.name == target_upstream && u.behind > 0)
    };
    if behind_target(&old_s) || behind_target(&fresh_s) {
        return Err(OPERATION_RESTRICTED);
    }

    Ok(build_push_plan(
        remote,
        local_branch,
        target_branch,
        fresh_push.set_upstream,
        &tags,
    ))
}

fn prepare_publish_branch<R, S>(
    root: &Path,
    data: &Value,
    old: &Value,
    fresh: &Value,
    branches: Option<&Value>,
    ops: SyncOps<R, S>,
) -> Result<super::WritePlan, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    super::fields(data, &["confirmed", "remote"], &["tags"])?;
    if data.get("confirmed") != Some(&Value::Bool(true)) {
        return Err(INVALID_REQUEST);
    }
    let remote = data
        .get("remote")
        .and_then(Value::as_str)
        .filter(|s| is_valid_remote_arg(s, &ops.safe))
        .ok_or(INVALID_REQUEST)?;
    let tags = validate_tags(data.get("tags"), &ops.safe)?;

    let (old_s, fresh_s) = validate_status_pair(root, old, fresh, false)?;
    let (Some(local_branch), Some(_oid)) = (old_s.branch, old_s.oid) else {
        return Err(OPERATION_RESTRICTED);
    };
    if old_s.detached
        || remote == "."
        || !known_remote(&old_s, branches, remote)
        || old_s.upstream.is_some()
        || fresh_s.upstream.is_some()
        || !is_valid_tag_name(local_branch)
        || !(ops.safe)(local_branch)
    {
        return Err(OPERATION_RESTRICTED);
    }

    let config_raw = (ops.run)(root, &["config", "-z", "--list"])?;
    let config = parse_config_entries(&config_raw);
    if !has_remote_url(&config, remote) {
        return Err(OPERATION_RESTRICTED);
    }

    Ok(build_push_plan(
        remote,
        local_branch,
        local_branch,
        true,
        &tags,
    ))
}

fn push_tags_with<R, S>(
    root: &Path,
    data: &Value,
    status: &Value,
    branches: Option<&Value>,
    ops: SyncOps<R, S>,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    if data.get("action").and_then(Value::as_str) != Some("pushTags") {
        return Err(INVALID_REQUEST);
    }
    super::fields(data, &["remote"], &["branch"])?;
    let remote = data
        .get("remote")
        .and_then(Value::as_str)
        .filter(|s| is_valid_remote_arg(s, &ops.safe))
        .ok_or(INVALID_REQUEST)?;
    let req_branch = match data.get("branch") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if is_valid_tag_name(s) && (ops.safe)(s) => Some(s.as_str()),
        Some(_) => return Err(INVALID_REQUEST),
    };
    if !root.is_absolute() {
        return Err(super::HOST);
    }
    let st = parse_status(status, true)?;
    if remote == "." || !known_remote(&st, branches, remote) {
        return Err(OPERATION_RESTRICTED);
    }
    let (Some(local_branch), Some(_oid)) = (st.branch, st.oid) else {
        return Ok(json!({ "tags": [] }));
    };
    if st.detached {
        return Ok(json!({ "tags": [] }));
    }
    if !is_valid_tag_name(local_branch) || !(ops.safe)(local_branch) {
        return Err(super::HOST);
    }
    let remote_branch = req_branch.unwrap_or(local_branch);

    let config_raw = (ops.run)(root, &["config", "-z", "--list"])?;
    let config = parse_config_entries(&config_raw);
    if !has_remote_url(&config, remote) {
        return Ok(json!({ "tags": [] }));
    }

    let local_raw = (ops.run)(
        root,
        &[
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(*objectname)%00%(*objecttype)",
            "refs/tags",
        ],
    )?;
    let local_tags = parse_local_tags(&local_raw, &ops.safe);
    if local_tags.is_empty() {
        return Ok(json!({ "tags": [] }));
    }

    let tracking_ref = format!("refs/remotes/{remote}/{remote_branch}");
    let tracking_check = (ops.run)(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objecttype)",
            &tracking_ref,
        ],
    )?;
    let has_tracking = exact_ref_exists(&tracking_check, &tracking_ref);
    let max_count = format!("--max-count={UNPUSHED_COMMIT_LIMIT}");
    let unpushed_raw = if has_tracking {
        let range = format!("{tracking_ref}..refs/heads/{local_branch}");
        (ops.run)(root, &["rev-list", &max_count, &range, "--"])?
    } else {
        let local_ref = format!("refs/heads/{local_branch}");
        let exclude = format!("--remotes={remote}/*");
        (ops.run)(
            root,
            &["rev-list", &max_count, &local_ref, "--not", &exclude, "--"],
        )?
    };

    let mut oid_rank: HashMap<&str, usize> = HashMap::new();
    for line in unpushed_raw.split('\n') {
        let oid = line.trim();
        if super::is_oid(oid) {
            let rank = oid_rank.len();
            oid_rank.entry(oid).or_insert(rank);
        }
    }
    if oid_rank.is_empty() {
        return Ok(json!({ "tags": [] }));
    }

    let mut candidates: Vec<LocalTag> = local_tags
        .into_iter()
        .filter(|tag| oid_rank.contains_key(tag.oid.as_str()))
        .collect();
    if candidates.is_empty() {
        return Ok(json!({ "tags": [] }));
    }
    // Stable sort keeps creatordate order among tags on the same commit.
    candidates.sort_by_key(|tag| oid_rank[tag.oid.as_str()]);

    let patterns: Vec<String> = if candidates.len() <= LS_REMOTE_PATTERN_LIMIT {
        candidates
            .iter()
            .map(|tag| format!("{TAGS_PREFIX}{}", tag.name))
            .collect()
    } else {
        Vec::new()
    };
    let mut ls_args: Vec<&str> = Vec::with_capacity(4 + patterns.len());
    ls_args.extend(["ls-remote", "--tags", "--", remote]);
    ls_args.extend(patterns.iter().map(String::as_str));

    // Local reads already verified the repo and command runner; degrade cleanly
    // to an empty tag list when the remote ls-remote lookup fails (push-tags.ts).
    let Ok(remote_out) = (ops.run)(root, &ls_args) else {
        return Ok(json!({ "tags": [] }));
    };
    let remote_tags = parse_remote_tag_names(&remote_out);

    let tags: Vec<Value> = candidates
        .into_iter()
        .filter(|tag| !remote_tags.contains(&tag.name))
        .take(MAX_PUSH_TAGS)
        .map(|tag| {
            json!({
                "name": tag.name,
                "oid": tag.oid,
                "annotated": tag.annotated,
            })
        })
        .collect();
    Ok(json!({ "tags": tags }))
}

fn push_before_pr_with<R, S>(
    root: &Path,
    status: &Value,
    ops: SyncOps<R, S>,
) -> Result<super::WritePlan, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    if !root.is_absolute() {
        return Err(super::HOST);
    }
    let st = parse_status(status, false)?;
    let (Some(local_branch), Some(_oid)) = (st.branch, st.oid) else {
        return Err(OPERATION_RESTRICTED);
    };
    if st.blocked || st.detached {
        return Err(OPERATION_RESTRICTED);
    }
    let push = st.push.as_ref().ok_or(OPERATION_RESTRICTED)?;
    if !push.allowed
        || push.remote == "."
        || !is_valid_remote_arg(push.remote, &ops.safe)
        || !is_valid_tag_name(local_branch)
        || !(ops.safe)(local_branch)
        || !is_valid_tag_name(push.branch)
        || !(ops.safe)(push.branch)
    {
        return Err(OPERATION_RESTRICTED);
    }
    if st.upstream.as_ref().is_some_and(|u| u.behind > 0) {
        return Err(OPERATION_RESTRICTED);
    }
    if push.set_upstream {
        if st.upstream.is_some() || push.branch != local_branch {
            return Err(OPERATION_RESTRICTED);
        }
        let config_raw = (ops.run)(root, &["config", "-z", "--list"])?;
        let config = parse_config_entries(&config_raw);
        if !has_remote_url(&config, push.remote) {
            return Err(OPERATION_RESTRICTED);
        }
    }
    Ok(build_push_plan(
        push.remote,
        local_branch,
        push.branch,
        push.set_upstream,
        &[],
    ))
}

fn build_push_plan(
    remote: &str,
    local_branch: &str,
    target_branch: &str,
    set_upstream: bool,
    tags: &[&str],
) -> super::WritePlan {
    let mut args = Vec::with_capacity(7 + tags.len());
    args.push("push".to_owned());
    args.push("--porcelain".to_owned());
    // Always disable push.followTags so unselected annotated tags stay local.
    args.push("--no-follow-tags".to_owned());
    if !tags.is_empty() {
        args.push("--atomic".to_owned());
    }
    if set_upstream {
        args.push("--set-upstream".to_owned());
    }
    args.push("--".to_owned());
    args.push(remote.to_owned());
    args.push(format!(
        "refs/heads/{local_branch}:refs/heads/{target_branch}"
    ));
    for &tag in tags {
        args.push(format!("{TAGS_PREFIX}{tag}"));
    }
    super::WritePlan { args, stdin: None }
}

fn optional_confirmed(data: &Value) -> Result<bool, &'static str> {
    match data.get("confirmed") {
        None => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        Some(_) => Err(INVALID_REQUEST),
    }
}

fn validate_tags<'a, S>(raw: Option<&'a Value>, safe: &S) -> Result<Vec<&'a str>, &'static str>
where
    S: Fn(&str) -> bool,
{
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > MAX_PUSH_TAGS {
        return Err(INVALID_REQUEST);
    }
    let mut seen = HashSet::with_capacity(arr.len());
    let mut tags = Vec::with_capacity(arr.len());
    for item in arr {
        let tag = item.as_str().ok_or(INVALID_REQUEST)?;
        if !is_valid_tag_name(tag) || !safe(tag) || !seen.insert(tag) {
            return Err(INVALID_REQUEST);
        }
        tags.push(tag);
    }
    Ok(tags)
}

fn is_valid_remote_arg<S: Fn(&str) -> bool>(remote: &str, safe: &S) -> bool {
    !remote.is_empty()
        && !remote.starts_with('-')
        && !remote.chars().any(char::is_control)
        && safe(remote)
}

/// Validates a Git tag or branch ref name per `src/shared/git.ts` (`isValidTagName`).
fn is_valid_tag_name(name: &str) -> bool {
    !name.is_empty()
        && name.encode_utf16().count() <= MAX_TAG_NAME_LENGTH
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
            .all(|seg| !seg.is_empty() && !seg.starts_with('.') && !seg.ends_with(".lock"))
}

fn opt_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, &'static str> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(super::HOST),
    }
}

fn parse_status(value: &Value, allow_subfolder: bool) -> Result<ParsedStatus<'_>, &'static str> {
    let obj = value.as_object().ok_or(super::HOST)?;
    match obj.get("kind").and_then(Value::as_str) {
        Some("repo") => {}
        Some("empty" | "stale") => return Err(OPERATION_RESTRICTED),
        _ => return Err(super::HOST),
    }
    if !allow_subfolder
        && obj.contains_key("workspacePrefix")
        && !matches!(opt_str(obj, "workspacePrefix")?, None | Some(""))
    {
        return Err(super::HOST);
    }
    let branch = match opt_str(obj, "branch")? {
        None => None,
        Some(s) if !s.is_empty() => Some(s),
        Some(_) => return Err(super::HOST),
    };
    let default_branch = match opt_str(obj, "defaultBranch")? {
        None => None,
        Some(s) if !s.is_empty() => Some(s),
        Some(_) => return Err(super::HOST),
    };
    let oid = opt_str(obj, "oid")?;
    if oid.is_some_and(|s| !super::is_oid(s)) {
        return Err(super::HOST);
    }
    let detached = obj
        .get("detached")
        .and_then(Value::as_bool)
        .ok_or(super::HOST)?;
    let op_active = match opt_str(obj, "operation")? {
        None => false,
        Some(s) if !s.is_empty() => true,
        Some(_) => return Err(super::HOST),
    };
    let conflicts = obj
        .get("conflicts")
        .and_then(Value::as_u64)
        .ok_or(super::HOST)?;

    let upstream = match obj.get("upstream") {
        None | Some(Value::Null) => None,
        Some(Value::Object(up)) => {
            let name = up
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(super::HOST)?;
            let ahead = up.get("ahead").and_then(Value::as_u64).ok_or(super::HOST)?;
            let behind = up
                .get("behind")
                .and_then(Value::as_u64)
                .ok_or(super::HOST)?;
            Some(UpstreamInfo {
                name,
                ahead,
                behind,
            })
        }
        Some(_) => return Err(super::HOST),
    };

    let remote_name = match obj.get("remote") {
        None | Some(Value::Null) => None,
        Some(Value::Object(rem)) => match opt_str(rem, "name")? {
            None => None,
            Some(s) if !s.is_empty() => Some(s),
            Some(_) => return Err(super::HOST),
        },
        Some(_) => return Err(super::HOST),
    };

    let push = match obj.get("push") {
        None | Some(Value::Null) => None,
        Some(Value::Object(p)) => match p.get("kind").and_then(Value::as_str) {
            Some("remote") => {
                let remote = p
                    .get("remote")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or(super::HOST)?;
                let branch = p
                    .get("branch")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or(super::HOST)?;
                let set_upstream = p
                    .get("setUpstream")
                    .and_then(Value::as_bool)
                    .ok_or(super::HOST)?;
                let allowed = match p.get("allowed") {
                    None => true,
                    Some(Value::Bool(flag)) => *flag,
                    Some(_) => return Err(super::HOST),
                };
                Some(PushInfo {
                    remote,
                    branch,
                    set_upstream,
                    allowed,
                })
            }
            Some("otherName" | "noRemote" | "unknownRemote" | "localUpstream") => None,
            _ => return Err(super::HOST),
        },
        Some(_) => return Err(super::HOST),
    };

    Ok(ParsedStatus {
        branch,
        default_branch,
        oid,
        detached,
        upstream,
        remote_name,
        push,
        blocked: op_active || conflicts != 0,
    })
}

fn validate_status_pair<'a>(
    root: &Path,
    old: &'a Value,
    fresh: &'a Value,
    allow_blocked: bool,
) -> Result<(ParsedStatus<'a>, ParsedStatus<'a>), &'static str> {
    if !root.is_absolute() {
        return Err(super::HOST);
    }
    let old_s = parse_status(old, false)?;
    let fresh_s = parse_status(fresh, false)?;
    if (!allow_blocked && (old_s.blocked || fresh_s.blocked))
        || old_s.oid != fresh_s.oid
        || old_s.branch != fresh_s.branch
        || old_s.detached != fresh_s.detached
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok((old_s, fresh_s))
}

fn fetch_target<'a>(status: &ParsedStatus<'a>) -> Option<&'a str> {
    if let Some(name) = status.remote_name {
        return Some(name);
    }
    if let Some(push) = status.push.as_ref() {
        return Some(push.remote);
    }
    if let Some(up) = status.upstream.as_ref()
        && let Some((prefix, _)) = up.name.split_once('/')
        && !prefix.is_empty()
    {
        return Some(prefix);
    }
    None
}

fn known_remote(status: &ParsedStatus<'_>, branches: Option<&Value>, remote: &str) -> bool {
    if status.remote_name == Some(remote) {
        return true;
    }
    if status.push.as_ref().is_some_and(|p| p.remote == remote) {
        return true;
    }
    branches
        .and_then(|b| b.get("remotes"))
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .any(|item| item.get("name").and_then(Value::as_str) == Some(remote))
        })
}

fn parse_config_entries(output: &str) -> Vec<(&str, &str)> {
    output
        .split('\0')
        .filter(|record| !record.is_empty())
        .map(|record| record.split_once('\n').unwrap_or((record, "")))
        .collect()
}

fn last_config_value<'a>(entries: &[(&'a str, &'a str)], target: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find_map(|&(k, v)| (k == target).then_some(v))
}

fn has_remote_url(entries: &[(&str, &str)], remote: &str) -> bool {
    entries.iter().any(|&(k, _)| {
        k.strip_prefix("remote.")
            .and_then(|rest| rest.strip_suffix(".url"))
            == Some(remote)
    })
}

fn parse_local_tags<S: Fn(&str) -> bool>(output: &str, safe: &S) -> Vec<LocalTag> {
    let mut tags = Vec::new();
    for raw_line in output.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\0');
        let refname = parts.next().unwrap_or("");
        let object_type = parts.next().unwrap_or("");
        let object_name = parts.next().unwrap_or("");
        let peeled_oid = parts.next().unwrap_or("");
        let peeled_type = parts.next().unwrap_or("");
        let Some(name) = refname.strip_prefix(TAGS_PREFIX) else {
            continue;
        };
        if !is_valid_tag_name(name) || !safe(name) {
            continue;
        }
        if object_type == "commit" && super::is_oid(object_name) {
            tags.push(LocalTag {
                name: name.to_owned(),
                oid: object_name.to_owned(),
                annotated: false,
            });
        } else if object_type == "tag" && peeled_type == "commit" && super::is_oid(peeled_oid) {
            tags.push(LocalTag {
                name: name.to_owned(),
                oid: peeled_oid.to_owned(),
                annotated: true,
            });
        }
    }
    tags
}

fn exact_ref_exists(output: &str, expected_ref: &str) -> bool {
    output.split('\n').any(|raw| {
        raw.strip_suffix('\r')
            .unwrap_or(raw)
            .split_once('\0')
            .is_some_and(|(name, obj_type)| name == expected_ref && !obj_type.is_empty())
    })
}

fn parse_remote_tag_names(output: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for raw_line in output.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((_, rhs)) = line.split_once('\t') else {
            continue;
        };
        let mut ref_part = rhs.trim();
        if let Some(stripped) = ref_part.strip_suffix("^{}") {
            ref_part = stripped;
        }
        if let Some(name) = ref_part.strip_prefix(TAGS_PREFIX) {
            names.insert(name.to_owned());
        }
    }
    names
}

#[cfg(test)]
mod tests;
