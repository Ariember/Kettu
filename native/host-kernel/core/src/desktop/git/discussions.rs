//! Native desktop PR/MR review discussions and changed-file operations.
//!
//! Mirrors `prDiscussions`, `replyPrDiscussion`, `resolvePrDiscussion`, and
//! `prFiles` from `native/desktop/preview/live-git.ts`,
//! `src/agent-host/git/pull-request-actions.ts`,
//! `src/agent-host/git/pull-request-discussions.ts`, and
//! `src/agent-host/git/pull-request-details.ts`.
//!
//! Strictly scopes every request to the repository's committed branch, remote,
//! and the PR/MR URL already loaded in the active view. Verifies thread
//! ownership on the current PR/MR before dispatching any reply or resolve
//! mutation, and never replays or delegates a write after dispatch.

mod parse;

use parse::{
    PrHeadMeta, PrTarget, encode_gitlab_project_path, is_safe_git_ref_component,
    is_valid_gitlab_discussion_id, is_valid_reply_body, is_valid_thread_id, map_github_api_files,
    map_github_discussions, map_github_pr_meta, map_github_reply_result, map_github_resolve_result,
    map_gitlab_api_files, map_gitlab_discussions, map_gitlab_mr_meta, map_gitlab_note,
    map_gitlab_resolve_result, parse_github_web_url, parse_gitlab_web_url, parse_name_status_z,
    parse_numstat_z, parse_pr_url, project_pr_files, with_line_counts,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";
const AUTH_REQUIRED: &str = "auth_required";

const GITHUB_DISCUSSIONS_QUERY: &str = "\
query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      url
      reviewThreads(first: 100) {
        pageInfo { hasNextPage }
        nodes {
          id
          isResolved
          isOutdated
          path
          line
          originalLine
          startLine
          originalStartLine
          diffSide
          viewerCanReply
          viewerCanResolve
          viewerCanUnresolve
          comments(first: 50) {
            nodes {
              id
              body
              createdAt
              updatedAt
              url
              author {
                __typename
                login
                avatarUrl
                ... on User { name }
              }
            }
          }
        }
      }
    }
  }
}";

const GITHUB_PR_META_QUERY: &str = "\
query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      url
      baseRefName
      headRefName
      headRefOid
    }
  }
}";

const GITHUB_REPLY_MUTATION: &str = "\
mutation($threadId: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $threadId, body: $body }) {
    comment {
      id
      body
      createdAt
      updatedAt
      url
      author {
        __typename
        login
        avatarUrl
        ... on User { name }
      }
    }
  }
}";

const GITHUB_RESOLVE_MUTATION: &str = "\
mutation($threadId: ID!) {
  resolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}";

const GITHUB_UNRESOLVE_MUTATION: &str = "\
mutation($threadId: ID!) {
  unresolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}";

const GH_GRAPHQL_ARGS: &[&str] = &["api", "graphql", "--hostname", "github.com", "--input", "-"];

type Fields<'a> = &'a dyn Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>;
type Run<'a> = &'a dyn Fn(&Path, &[&str]) -> Result<String, &'static str>;
type Forge<'a> = &'a dyn Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>;

struct Deps<'a> {
    fields: Fields<'a>,
    run: Run<'a>,
    forge: Forge<'a>,
    is_oid: &'a dyn Fn(&str) -> bool,
    safe_text: &'a dyn Fn(&str) -> bool,
    redact: &'a dyn Fn(&str) -> String,
}

/// Handles `prDiscussions`, `replyPrDiscussion`, `resolvePrDiscussion`, and
/// `prFiles` for the active Git view.
pub(super) fn handle(
    root: &Path,
    status: &Value,
    current_url: Option<&str>,
    data: &Value,
) -> Result<Value, &'static str> {
    let deps = Deps {
        fields: &|value, req, opt| super::fields(value, req, opt),
        run: &|dir, args| super::run(dir, args),
        forge: &|dir, tool, args, input| super::command::forge(dir, tool, args, input),
        is_oid: &|s| super::is_oid(s),
        safe_text: &|s| super::safe_text(s),
        redact: &|s| super::redact(s),
    };
    handle_with(root, status, current_url, data, &deps)
}

fn handle_with(
    root: &Path,
    status: &Value,
    current_url: Option<&str>,
    data: &Value,
    deps: &Deps<'_>,
) -> Result<Value, &'static str> {
    let action = data["action"].as_str().ok_or(INVALID_REQUEST)?;
    match action {
        "prDiscussions" => {
            (deps.fields)(data, &["url"], &[])?;
            let url = data["url"].as_str().ok_or(INVALID_REQUEST)?;
            let target = resolve_target(root, status, current_url, url, deps)?;
            fetch_discussions(root, &target, deps)
        }
        "replyPrDiscussion" => {
            (deps.fields)(data, &["url", "threadId", "body"], &["confirmed"])?;
            require_optional_confirmed(data.get("confirmed"))?;
            let url = data["url"].as_str().ok_or(INVALID_REQUEST)?;
            let thread_id = data["threadId"].as_str().ok_or(INVALID_REQUEST)?;
            let body = data["body"].as_str().ok_or(INVALID_REQUEST)?;
            if !is_valid_thread_id(thread_id) || !is_valid_reply_body(body) {
                return Err(INVALID_REQUEST);
            }
            let target = resolve_target(root, status, current_url, url, deps)?;
            if matches!(target, PrTarget::GitLab { .. })
                && !is_valid_gitlab_discussion_id(thread_id)
            {
                return Err(INVALID_REQUEST);
            }
            require_thread_of(root, &target, thread_id, deps)?;
            // Never replay after mutation dispatch.
            reply_discussion(root, &target, thread_id, body, deps)
        }
        "resolvePrDiscussion" => {
            (deps.fields)(data, &["url", "threadId", "resolved"], &["confirmed"])?;
            require_optional_confirmed(data.get("confirmed"))?;
            let url = data["url"].as_str().ok_or(INVALID_REQUEST)?;
            let thread_id = data["threadId"].as_str().ok_or(INVALID_REQUEST)?;
            let resolved = data["resolved"].as_bool().ok_or(INVALID_REQUEST)?;
            if !is_valid_thread_id(thread_id) {
                return Err(INVALID_REQUEST);
            }
            let target = resolve_target(root, status, current_url, url, deps)?;
            if matches!(target, PrTarget::GitLab { .. })
                && !is_valid_gitlab_discussion_id(thread_id)
            {
                return Err(INVALID_REQUEST);
            }
            require_thread_of(root, &target, thread_id, deps)?;
            // Never replay after mutation dispatch.
            resolve_discussion(root, &target, thread_id, resolved, deps)
        }
        "prFiles" => {
            (deps.fields)(data, &["url"], &[])?;
            let url = data["url"].as_str().ok_or(INVALID_REQUEST)?;
            let target = resolve_target(root, status, current_url, url, deps)?;
            fetch_pr_files(root, status, &target, deps)
        }
        _ => Err(INVALID_REQUEST),
    }
}

fn require_optional_confirmed(value: Option<&Value>) -> Result<(), &'static str> {
    match value {
        None | Some(Value::Bool(true)) => Ok(()),
        Some(_) => Err(INVALID_REQUEST),
    }
}

fn resolve_target(
    root: &Path,
    status: &Value,
    current_url: Option<&str>,
    requested_url: &str,
    deps: &Deps<'_>,
) -> Result<PrTarget, &'static str> {
    // Validate the URL shape before authorization checks so malformed URLs fail as invalid_request.
    let target = parse_pr_url(requested_url).ok_or(INVALID_REQUEST)?;

    if !root.is_absolute() {
        return Err(OPERATION_RESTRICTED);
    }
    let status_obj = status.as_object().ok_or(OPERATION_RESTRICTED)?;
    if status_obj.get("kind").and_then(Value::as_str) != Some("repo")
        || status_obj.get("detached").and_then(Value::as_bool) != Some(false)
    {
        return Err(OPERATION_RESTRICTED);
    }
    let branch = status_obj
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(OPERATION_RESTRICTED)?;
    let oid = status_obj
        .get("oid")
        .and_then(Value::as_str)
        .filter(|s| (deps.is_oid)(s))
        .ok_or(OPERATION_RESTRICTED)?;
    if !(deps.safe_text)(branch) || oid.is_empty() {
        return Err(OPERATION_RESTRICTED);
    }

    let loaded_url = current_url
        .filter(|u| !u.is_empty())
        .ok_or(OPERATION_RESTRICTED)?;
    if requested_url != loaded_url || (deps.redact)(requested_url) != requested_url {
        return Err(OPERATION_RESTRICTED);
    }

    let remote = status_obj
        .get("remote")
        .and_then(Value::as_object)
        .ok_or(OPERATION_RESTRICTED)?;
    let provider = remote
        .get("provider")
        .and_then(Value::as_str)
        .ok_or(OPERATION_RESTRICTED)?;

    match &target {
        PrTarget::GitHub { owner, repo, .. } => {
            if provider != "github" {
                return Err(OPERATION_RESTRICTED);
            }
            let (remote_owner, remote_repo) = extract_github_remote(remote)?;
            if !owner.eq_ignore_ascii_case(&remote_owner)
                || !repo.eq_ignore_ascii_case(&remote_repo)
            {
                return Err(OPERATION_RESTRICTED);
            }
        }
        PrTarget::GitLab {
            origin, full_path, ..
        } => {
            if provider != "gitlab" {
                return Err(OPERATION_RESTRICTED);
            }
            let web_url = remote
                .get("webUrl")
                .and_then(Value::as_str)
                .ok_or(OPERATION_RESTRICTED)?;
            let (remote_origin, remote_path) =
                parse_gitlab_web_url(web_url).ok_or(OPERATION_RESTRICTED)?;
            if !origin.eq_ignore_ascii_case(&remote_origin)
                || !full_path.eq_ignore_ascii_case(&remote_path)
                || !(deps.safe_text)(origin)
                || !(deps.safe_text)(full_path)
            {
                return Err(OPERATION_RESTRICTED);
            }
        }
    }

    Ok(target)
}

fn extract_github_remote(
    remote: &serde_json::Map<String, Value>,
) -> Result<(String, String), &'static str> {
    if let Some(gh) = remote.get("github").and_then(Value::as_object)
        && let (Some(owner), Some(repo)) = (
            gh.get("owner").and_then(Value::as_str),
            gh.get("repo").and_then(Value::as_str),
        )
    {
        if let Some(web_url) = remote.get("webUrl").and_then(Value::as_str) {
            let (web_owner, web_repo) =
                parse_github_web_url(web_url).ok_or(OPERATION_RESTRICTED)?;
            if !owner.eq_ignore_ascii_case(&web_owner) || !repo.eq_ignore_ascii_case(&web_repo) {
                return Err(OPERATION_RESTRICTED);
            }
        }
        return Ok((owner.to_owned(), repo.to_owned()));
    }
    let web_url = remote
        .get("webUrl")
        .and_then(Value::as_str)
        .ok_or(OPERATION_RESTRICTED)?;
    parse_github_web_url(web_url).ok_or(OPERATION_RESTRICTED)
}

fn map_forge_error(err: &'static str) -> &'static str {
    match err {
        AUTH_REQUIRED => AUTH_REQUIRED,
        _ => REQUEST_FAILED,
    }
}

fn forge_json(
    root: &Path,
    tool: &str,
    args: &[&str],
    input: Option<&[u8]>,
    deps: &Deps<'_>,
) -> Result<Value, &'static str> {
    let stdout = (deps.forge)(root, tool, args, input).map_err(map_forge_error)?;
    serde_json::from_str(&stdout).map_err(|_| REQUEST_FAILED)
}

fn encode_json_stdin(payload: &Value) -> Result<Vec<u8>, &'static str> {
    serde_json::to_vec(payload).map_err(|_| REQUEST_FAILED)
}

fn fetch_discussions(
    root: &Path,
    target: &PrTarget,
    deps: &Deps<'_>,
) -> Result<Value, &'static str> {
    match target {
        PrTarget::GitHub {
            owner,
            repo,
            number,
            url,
        } => {
            let stdin = encode_json_stdin(&json!({
                "query": GITHUB_DISCUSSIONS_QUERY,
                "variables": {
                    "owner": owner,
                    "repo": repo,
                    "number": number,
                },
            }))?;
            let raw = forge_json(root, "gh", GH_GRAPHQL_ARGS, Some(&stdin), deps)?;
            map_github_discussions(&raw, url, deps.redact)
        }
        PrTarget::GitLab {
            host_port,
            full_path,
            number,
            url,
            ..
        } => {
            let encoded = encode_gitlab_project_path(full_path);
            let endpoint =
                format!("projects/{encoded}/merge_requests/{number}/discussions?per_page=100");
            let args = ["api", "--hostname", host_port.as_str(), endpoint.as_str()];
            let raw = forge_json(root, "glab", &args, None, deps)?;
            map_gitlab_discussions(&raw, url, deps.redact)
        }
    }
}

fn require_thread_of(
    root: &Path,
    target: &PrTarget,
    thread_id: &str,
    deps: &Deps<'_>,
) -> Result<(), &'static str> {
    let discussions = fetch_discussions(root, target, deps)?;
    let exists = discussions
        .get("threads")
        .and_then(Value::as_array)
        .is_some_and(|threads| {
            threads
                .iter()
                .any(|t| t.get("id").and_then(Value::as_str) == Some(thread_id))
        });
    if !exists {
        return Err(REQUEST_FAILED);
    }
    Ok(())
}

fn reply_discussion(
    root: &Path,
    target: &PrTarget,
    thread_id: &str,
    body: &str,
    deps: &Deps<'_>,
) -> Result<Value, &'static str> {
    match target {
        PrTarget::GitHub { .. } => {
            let stdin = encode_json_stdin(&json!({
                "query": GITHUB_REPLY_MUTATION,
                "variables": {
                    "threadId": thread_id,
                    "body": body,
                },
            }))?;
            let raw = forge_json(root, "gh", GH_GRAPHQL_ARGS, Some(&stdin), deps)?;
            map_github_reply_result(&raw, deps.redact)
        }
        PrTarget::GitLab {
            host_port,
            full_path,
            number,
            url,
            ..
        } => {
            let encoded = encode_gitlab_project_path(full_path);
            let endpoint =
                format!("projects/{encoded}/merge_requests/{number}/discussions/{thread_id}/notes");
            let stdin = encode_json_stdin(&json!({ "body": body }))?;
            let args = [
                "api",
                "--hostname",
                host_port.as_str(),
                "--method",
                "POST",
                "--header",
                "Content-Type: application/json",
                "--input",
                "-",
                endpoint.as_str(),
            ];
            let raw = forge_json(root, "glab", &args, Some(&stdin), deps)?;
            map_gitlab_note(&raw, url, deps.redact).ok_or(REQUEST_FAILED)
        }
    }
}

fn resolve_discussion(
    root: &Path,
    target: &PrTarget,
    thread_id: &str,
    resolved: bool,
    deps: &Deps<'_>,
) -> Result<Value, &'static str> {
    match target {
        PrTarget::GitHub { .. } => {
            let query = if resolved {
                GITHUB_RESOLVE_MUTATION
            } else {
                GITHUB_UNRESOLVE_MUTATION
            };
            let stdin = encode_json_stdin(&json!({
                "query": query,
                "variables": {
                    "threadId": thread_id,
                },
            }))?;
            let raw = forge_json(root, "gh", GH_GRAPHQL_ARGS, Some(&stdin), deps)?;
            map_github_resolve_result(&raw, resolved)
        }
        PrTarget::GitLab {
            host_port,
            full_path,
            number,
            ..
        } => {
            let encoded = encode_gitlab_project_path(full_path);
            let endpoint =
                format!("projects/{encoded}/merge_requests/{number}/discussions/{thread_id}");
            let stdin = encode_json_stdin(&json!({ "resolved": resolved }))?;
            let args = [
                "api",
                "--hostname",
                host_port.as_str(),
                "--method",
                "PUT",
                "--header",
                "Content-Type: application/json",
                "--input",
                "-",
                endpoint.as_str(),
            ];
            let raw = forge_json(root, "glab", &args, Some(&stdin), deps)?;
            map_gitlab_resolve_result(&raw, thread_id, resolved)
        }
    }
}

fn fetch_pr_meta(
    root: &Path,
    target: &PrTarget,
    deps: &Deps<'_>,
) -> Result<PrHeadMeta, &'static str> {
    match target {
        PrTarget::GitHub {
            owner,
            repo,
            number,
            url,
        } => {
            let stdin = encode_json_stdin(&json!({
                "query": GITHUB_PR_META_QUERY,
                "variables": {
                    "owner": owner,
                    "repo": repo,
                    "number": number,
                },
            }))?;
            let raw = forge_json(root, "gh", GH_GRAPHQL_ARGS, Some(&stdin), deps)?;
            map_github_pr_meta(&raw, url, deps.is_oid)
        }
        PrTarget::GitLab {
            host_port,
            full_path,
            number,
            url,
            ..
        } => {
            let encoded = encode_gitlab_project_path(full_path);
            let endpoint = format!("projects/{encoded}/merge_requests/{number}");
            let args = ["api", "--hostname", host_port.as_str(), endpoint.as_str()];
            let raw = forge_json(root, "glab", &args, None, deps)?;
            map_gitlab_mr_meta(&raw, url, deps.is_oid)
        }
    }
}

fn verify_commit_oid(root: &Path, rev: &str, deps: &Deps<'_>) -> Option<String> {
    if rev.is_empty() || rev.starts_with('-') || rev.contains('\0') {
        return None;
    }
    let spec = format!("{rev}^{{commit}}");
    let out = (deps.run)(root, &["rev-parse", "--verify", "--quiet", &spec]).ok()?;
    let oid = out.trim();
    (deps.is_oid)(oid).then(|| oid.to_owned())
}

fn try_local_pr_files(
    root: &Path,
    status: &Value,
    meta: &PrHeadMeta,
    deps: &Deps<'_>,
) -> Option<Value> {
    let head_candidate = meta
        .head_oid
        .as_deref()
        .and_then(|oid| verify_commit_oid(root, oid, deps))
        .or_else(|| {
            let branch = status.get("branch").and_then(Value::as_str)?;
            let status_oid = status.get("oid").and_then(Value::as_str)?;
            (meta.head_ref.as_deref() == Some(branch))
                .then(|| verify_commit_oid(root, status_oid, deps))
                .flatten()
        })?;

    let base = meta.base_ref.as_deref()?;
    let default_branch = status.get("defaultBranch").and_then(Value::as_str);
    let remote_base = status
        .get("base")
        .and_then(Value::as_object)
        .and_then(|b| b.get("name"))
        .and_then(Value::as_str)
        .filter(|s| is_safe_git_ref_component(s));
    let resolved_base = if default_branch == Some(base) {
        remote_base.unwrap_or(base)
    } else {
        base
    };

    let mut candidates = Vec::with_capacity(3);
    if let Some(remote_name) = status
        .get("remote")
        .and_then(Value::as_object)
        .and_then(|r| r.get("name"))
        .and_then(Value::as_str)
        .filter(|s| is_safe_git_ref_component(s))
    {
        candidates.push(format!("refs/remotes/{remote_name}/{base}"));
    }
    candidates.push(resolved_base.to_owned());
    candidates.push(format!("refs/heads/{base}"));

    let mut seen = HashSet::new();
    let mut base_oid = None;
    for candidate in candidates {
        if !seen.insert(candidate.clone()) || !is_safe_git_ref_component(&candidate) {
            continue;
        }
        let Some(verified) = verify_commit_oid(root, &candidate, deps) else {
            continue;
        };
        if let Ok(mb) = (deps.run)(root, &["merge-base", &verified, &head_candidate]) {
            let oid = mb.trim();
            if (deps.is_oid)(oid) {
                base_oid = Some(oid.to_owned());
                break;
            }
        }
    }
    let base_oid = base_oid?;

    let names = (deps.run)(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "-z",
            "-M",
            "--name-status",
            &base_oid,
            &head_candidate,
            "--",
        ],
    )
    .ok()?;
    let numstat = (deps.run)(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "-z",
            "-M",
            "--numstat",
            &base_oid,
            &head_candidate,
            "--",
        ],
    )
    .ok()?;
    let files = with_line_counts(parse_name_status_z(&names), &parse_numstat_z(&numstat));
    Some(project_pr_files(
        Some(&base_oid),
        Some(&head_candidate),
        files,
        deps.redact,
    ))
}

fn fetch_pr_files(
    root: &Path,
    status: &Value,
    target: &PrTarget,
    deps: &Deps<'_>,
) -> Result<Value, &'static str> {
    let meta = fetch_pr_meta(root, target, deps)?;
    if let Some(local) = try_local_pr_files(root, status, &meta, deps) {
        return Ok(local);
    }

    let head_oid = meta.head_oid.as_deref();
    match target {
        PrTarget::GitHub {
            owner,
            repo,
            number,
            ..
        } => {
            let endpoint = format!("repos/{owner}/{repo}/pulls/{number}/files?per_page=100");
            let args = ["api", "--hostname", "github.com", endpoint.as_str()];
            match (deps.forge)(root, "gh", &args, None) {
                Ok(stdout) => match serde_json::from_str::<Value>(&stdout) {
                    Ok(raw) => Ok(map_github_api_files(&raw, head_oid, deps.redact)),
                    Err(_) => {
                        Ok(json!({ "baseOid": Value::Null, "headOid": head_oid, "files": [] }))
                    }
                },
                Err(AUTH_REQUIRED) => Err(AUTH_REQUIRED),
                Err(_) => Ok(json!({ "baseOid": Value::Null, "headOid": head_oid, "files": [] })),
            }
        }
        PrTarget::GitLab {
            host_port,
            full_path,
            number,
            ..
        } => {
            let encoded = encode_gitlab_project_path(full_path);
            let endpoint = format!("projects/{encoded}/merge_requests/{number}/diffs?per_page=100");
            let args = ["api", "--hostname", host_port.as_str(), endpoint.as_str()];
            match (deps.forge)(root, "glab", &args, None) {
                Ok(stdout) => match serde_json::from_str::<Value>(&stdout) {
                    Ok(raw) => Ok(map_gitlab_api_files(&raw, head_oid, deps.redact)),
                    Err(_) => {
                        Ok(json!({ "baseOid": Value::Null, "headOid": head_oid, "files": [] }))
                    }
                },
                Err(AUTH_REQUIRED) => Err(AUTH_REQUIRED),
                Err(_) => Ok(json!({ "baseOid": Value::Null, "headOid": head_oid, "files": [] })),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type ForgeCall = (String, Vec<String>, Option<Value>);
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    const GH_URL: &str = "https://github.com/acme/repo/pull/24";
    const GL_URL: &str = "https://gitlab.example.com/team/sub/app/-/merge_requests/5";

    fn fake_oid(ch: char) -> String {
        std::iter::repeat_n(ch, 40).collect()
    }

    fn test_is_oid(s: &str) -> bool {
        (40..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    fn test_redact(s: &str) -> String {
        s.replace("ghp_secret1234567890abcd", "<redacted>")
            .replace("glpat-secret1234567890", "<redacted>")
    }

    fn test_safe_text(s: &str) -> bool {
        !s.chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            && test_redact(s) == s
    }

    fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
        let obj = data.as_object().ok_or(INVALID_REQUEST)?;
        for k in ["action", "project", "version"]
            .into_iter()
            .chain(required.iter().copied())
        {
            if !obj.contains_key(k) {
                return Err(INVALID_REQUEST);
            }
        }
        for key in obj.keys() {
            let k = key.as_str();
            if !matches!(k, "action" | "project" | "version")
                && !required.contains(&k)
                && !optional.contains(&k)
            {
                return Err(INVALID_REQUEST);
            }
        }
        Ok(())
    }

    fn test_root() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\repo")
        } else {
            PathBuf::from("/repo")
        }
    }

    fn github_status(oid: &str) -> Value {
        json!({
            "kind": "repo",
            "workspacePrefix": null,
            "branch": "feat/refund",
            "defaultBranch": "main",
            "oid": oid,
            "detached": false,
            "base": { "name": "origin/main", "ahead": 2, "behind": 0 },
            "remote": {
                "name": "origin",
                "provider": "github",
                "webUrl": "https://github.com/acme/repo",
                "github": { "owner": "acme", "repo": "repo" },
            },
        })
    }

    fn gitlab_status(oid: &str) -> Value {
        json!({
            "kind": "repo",
            "workspacePrefix": null,
            "branch": "feat/refund",
            "defaultBranch": "main",
            "oid": oid,
            "detached": false,
            "base": { "name": "origin/main", "ahead": 1, "behind": 0 },
            "remote": {
                "name": "origin",
                "provider": "gitlab",
                "webUrl": "https://gitlab.example.com/team/sub/app",
            },
        })
    }

    fn make_req(action: &str, root: &Path, extra: Value) -> Value {
        let mut map = extra.as_object().cloned().unwrap_or_default();
        map.insert("action".into(), json!(action));
        map.insert("project".into(), json!(root.to_string_lossy().as_ref()));
        map.insert("version".into(), json!(1));
        Value::Object(map)
    }

    fn gh_discussions_payload() -> String {
        let huge_body = format!(
            "{}\0tail",
            "x".repeat(parse::MAX_DISCUSSION_COMMENT_BODY_CHARS + 50)
        );
        json!({
            "data": {
                "repository": {
                    "pullRequest": {
                        "url": "https://github.com/Acme/Repo/pull/24",
                        "reviewThreads": {
                            "pageInfo": { "hasNextPage": true },
                            "nodes": [
                                {
                                    "id": "PRRT_kwDO_1",
                                    "isResolved": false,
                                    "isOutdated": false,
                                    "path": r"src\orders\refund.ts",
                                    "line": 18,
                                    "startLine": 15,
                                    "originalLine": 18,
                                    "originalStartLine": 15,
                                    "diffSide": "RIGHT",
                                    "viewerCanReply": true,
                                    "viewerCanResolve": true,
                                    "viewerCanUnresolve": false,
                                    "comments": {
                                        "nodes": [
                                            {
                                                "id": "PRRC_1",
                                                "body": "Lock order with token ghp_secret1234567890abcd  ",
                                                "createdAt": "2026-12-24T10:00:00Z",
                                                "url": "https://github.com/acme/repo/pull/24#discussion_r1",
                                                "author": {
                                                    "__typename": "User",
                                                    "login": "mia",
                                                    "name": "Mia Zhou",
                                                    "avatarUrl": "https://avatars.githubusercontent.com/u/1?v=4",
                                                },
                                            },
                                            {
                                                "id": "PRRC_2",
                                                "body": "Moving into tx.",
                                                "createdAt": "2026-12-24T10:05:00Z",
                                                "url": "https://evil.example/redirect",
                                                "author": {
                                                    "__typename": "Bot",
                                                    "login": "review-bot",
                                                    "avatarUrl": "https://evil.example/avatar.png",
                                                },
                                            },
                                        ],
                                    },
                                },
                                {
                                    "id": "PRRT_kwDO_2",
                                    "isResolved": true,
                                    "isOutdated": true,
                                    "path": "../outside.ts",
                                    "line": null,
                                    "originalLine": 9,
                                    "diffSide": "LEFT",
                                    "comments": {
                                        "nodes": [
                                            {
                                                "id": "PRRC_3",
                                                "body": huge_body,
                                                "createdAt": "2026-12-24T09:00:00Z",
                                                "url": "https://github.com/acme/repo/pull/24#discussion_r3",
                                                "author": null,
                                            },
                                        ],
                                    },
                                },
                            ],
                        },
                    },
                },
            },
        })
        .to_string()
    }

    #[test]
    fn github_discussions_parses_sanitizes_redacts_and_clips() {
        let root = test_root();
        let status = github_status(&fake_oid('a'));
        let calls: RefCell<Vec<ForgeCall>> = RefCell::new(Vec::new());
        let forge = |_dir: &Path, tool: &str, args: &[&str], input: Option<&[u8]>| {
            let parsed_in = input.and_then(|b| serde_json::from_slice::<Value>(b).ok());
            calls.borrow_mut().push((
                tool.to_owned(),
                args.iter().map(|s| (*s).to_owned()).collect(),
                parsed_in,
            ));
            Ok(gh_discussions_payload())
        };
        let run = |_: &Path, _: &[&str]| Err("unexpected git");
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };

        let req = make_req("prDiscussions", &root, json!({ "url": GH_URL }));
        let res = handle_with(&root, &status, Some(GH_URL), &req, &deps).expect("github read");

        assert_eq!(res["provider"], "github");
        assert_eq!(res["url"], GH_URL);
        assert_eq!(res["truncated"], true);
        let threads = res["threads"].as_array().expect("threads");
        assert_eq!(threads.len(), 2);

        let first = &threads[0];
        assert_eq!(first["id"], "PRRT_kwDO_1");
        assert_eq!(first["path"], "src/orders/refund.ts");
        assert_eq!(first["line"], 18);
        assert_eq!(first["startLine"], 15);
        assert_eq!(first["side"], "RIGHT");
        assert_eq!(first["canReply"], true);
        assert_eq!(first["canResolve"], true);
        assert_eq!(first["canUnresolve"], false);
        assert_eq!(
            first["comments"][0]["body"],
            "Lock order with token <redacted>"
        );
        assert_eq!(
            first["comments"][0]["author"]["avatarUrl"],
            "https://avatars.githubusercontent.com/u/1?v=4"
        );
        assert_eq!(first["comments"][1]["author"]["login"], "review-bot[bot]");
        assert!(first["comments"][1]["author"].get("avatarUrl").is_none());
        assert_eq!(first["comments"][1]["url"], Value::Null);

        let second = &threads[1];
        assert_eq!(second["path"], Value::Null);
        assert_eq!(second["side"], "LEFT");
        assert_eq!(second["line"], Value::Null);
        assert_eq!(second["originalLine"], 9);
        assert_eq!(second["resolved"], true);
        assert_eq!(second["outdated"], true);
        let clipped = second["comments"][0]["body"].as_str().expect("body");
        assert!(!clipped.contains('\0'));
        assert!(parse::utf16_len(clipped) <= parse::MAX_DISCUSSION_COMMENT_BODY_CHARS);
        assert!(clipped.ends_with('\u{2026}'));

        let recorded = calls.borrow();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "gh");
        assert_eq!(recorded[0].1, GH_GRAPHQL_ARGS);
        let stdin_json = recorded[0].2.as_ref().expect("json stdin");
        assert_eq!(stdin_json["variables"]["owner"], "acme");
        assert_eq!(stdin_json["variables"]["repo"], "repo");
        assert_eq!(stdin_json["variables"]["number"], 24);
    }

    #[test]
    fn rejects_cross_pr_urls_unauthorized_state_and_foreign_thread_ids_before_mutation() {
        let root = test_root();
        let status = github_status(&fake_oid('a'));
        let mutations: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let forge = |_dir: &Path, _tool: &str, _args: &[&str], input: Option<&[u8]>| {
            let body = input
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                .unwrap_or(Value::Null);
            let query = body["query"].as_str().unwrap_or("");
            if query.contains("reviewThreads") {
                return Ok(gh_discussions_payload());
            }
            mutations.borrow_mut().push(query.to_owned());
            Ok(json!({
                "data": {
                    "addPullRequestReviewThreadReply": {
                        "comment": {
                            "id": "PRRC_9",
                            "body": "@/etc/passwd",
                            "createdAt": "2026-12-24T12:00:00Z",
                            "url": "https://github.com/acme/repo/pull/24#discussion_r9",
                            "author": { "__typename": "User", "login": "lin", "name": "Lin" },
                        }
                    },
                    "resolveReviewThread": {
                        "thread": { "id": "PRRT_kwDO_1", "isResolved": true }
                    }
                }
            })
            .to_string())
        };
        let run = |_: &Path, _: &[&str]| Err("unexpected git");
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };

        // No loaded PR URL in view -> operation_restricted.
        let req = make_req("prDiscussions", &root, json!({ "url": GH_URL }));
        assert_eq!(
            handle_with(&root, &status, None, &req, &deps),
            Err(OPERATION_RESTRICTED)
        );

        // Different PR URL -> operation_restricted.
        let other = make_req(
            "prDiscussions",
            &root,
            json!({ "url": "https://github.com/other/repo/pull/99" }),
        );
        assert_eq!(
            handle_with(&root, &status, Some(GH_URL), &other, &deps),
            Err(OPERATION_RESTRICTED)
        );

        // Malformed URL -> invalid_request even when current_url is None.
        let bad_url = make_req(
            "prDiscussions",
            &root,
            json!({ "url": "javascript:alert(1)" }),
        );
        assert_eq!(
            handle_with(&root, &status, None, &bad_url, &deps),
            Err(INVALID_REQUEST)
        );

        // Foreign threadId must fail before any write mutation is invoked.
        let bad_reply = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_OTHER_PR", "body": "hi" }),
        );
        assert_eq!(
            handle_with(&root, &status, Some(GH_URL), &bad_reply, &deps),
            Err(REQUEST_FAILED)
        );
        let bad_resolve = make_req(
            "resolvePrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_OTHER_PR", "resolved": true }),
        );
        assert_eq!(
            handle_with(&root, &status, Some(GH_URL), &bad_resolve, &deps),
            Err(REQUEST_FAILED)
        );
        assert!(mutations.borrow().is_empty());

        // Invalid threadId / blank body / confirmed:false -> invalid_request.
        let flag_id = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "-f", "body": "hi" }),
        );
        assert_eq!(
            handle_with(&root, &status, Some(GH_URL), &flag_id, &deps),
            Err(INVALID_REQUEST)
        );
        let unconfirmed = make_req(
            "resolvePrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_kwDO_1", "resolved": true, "confirmed": false }),
        );
        assert_eq!(
            handle_with(&root, &status, Some(GH_URL), &unconfirmed, &deps),
            Err(INVALID_REQUEST)
        );

        // Own PR thread succeeds via JSON stdin (so @/etc/passwd is literal data).
        let ok_reply = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_kwDO_1", "body": "@/etc/passwd", "confirmed": true }),
        );
        let comment = handle_with(&root, &status, Some(GH_URL), &ok_reply, &deps).expect("reply");
        assert_eq!(comment["id"], "PRRC_9");
        assert_eq!(comment["body"], "@/etc/passwd");

        let ok_resolve = make_req(
            "resolvePrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_kwDO_1", "resolved": true }),
        );
        let resolved =
            handle_with(&root, &status, Some(GH_URL), &ok_resolve, &deps).expect("resolve");
        assert_eq!(resolved, json!({ "id": "PRRT_kwDO_1", "resolved": true }));
        assert_eq!(mutations.borrow().len(), 2);
    }

    #[test]
    fn write_failure_never_replays_or_delegates_to_host() {
        let root = test_root();
        let status = github_status(&fake_oid('a'));
        let write_attempts = RefCell::new(0usize);
        let forge = |_dir: &Path, _tool: &str, _args: &[&str], input: Option<&[u8]>| {
            let body = input
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                .unwrap_or(Value::Null);
            let query = body["query"].as_str().unwrap_or("");
            if query.contains("reviewThreads") {
                return Ok(gh_discussions_payload());
            }
            *write_attempts.borrow_mut() += 1;
            Err("request_failed")
        };
        let run = |_: &Path, _: &[&str]| Err("unexpected git");
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };

        let req = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_kwDO_1", "body": "Fix" }),
        );
        let err = handle_with(&root, &status, Some(GH_URL), &req, &deps).unwrap_err();
        assert_eq!(err, REQUEST_FAILED);
        assert_eq!(*write_attempts.borrow(), 1);
    }

    #[test]
    fn gitlab_discussions_reply_and_resolve_use_hostname_and_json_stdin() {
        let root = test_root();
        let status = gitlab_status(&fake_oid('b'));
        let calls: RefCell<Vec<ForgeCall>> = RefCell::new(Vec::new());
        let forge = |_dir: &Path, tool: &str, args: &[&str], input: Option<&[u8]>| {
            let parsed_in = input.and_then(|b| serde_json::from_slice::<Value>(b).ok());
            calls.borrow_mut().push((
                tool.to_owned(),
                args.iter().map(|s| (*s).to_owned()).collect(),
                parsed_in,
            ));
            if args.contains(&"POST") {
                return Ok(json!({
                    "id": 303,
                    "body": "Fixed with glpat-secret1234567890",
                    "created_at": "2026-12-24T11:00:00.250+02:00",
                    "author": { "username": "lin", "name": "Lin Chen" },
                })
                .to_string());
            }
            if args.contains(&"PUT") {
                return Ok(json!({
                    "id": "disc_1",
                    "notes": [{ "id": 101, "system": false, "resolvable": true, "resolved": true }],
                })
                .to_string());
            }
            Ok(json!([
                {
                    "id": "sys001",
                    "notes": [{ "id": 10, "system": true, "body": "marked draft", "resolvable": false }]
                },
                {
                    "id": "plain001",
                    "notes": [{ "id": 11, "system": false, "type": null, "resolvable": false, "body": "plain" }]
                },
                {
                    "id": "disc_1",
                    "notes": [
                        {
                            "id": 101,
                            "type": "DiffNote",
                            "system": false,
                            "resolvable": true,
                            "resolved": false,
                            "body": "Check lock.",
                            "created_at": "2026-12-24T10:00:00Z",
                            "author": {
                                "username": "mia",
                                "name": "Mia Zhou",
                                "avatar_url": "https://gitlab.example.com/uploads/mia.png",
                            },
                            "position": {
                                "old_path": "src/refund.ts",
                                "new_path": "src/refund.ts",
                                "old_line": null,
                                "new_line": 18,
                                "line_range": {
                                    "start": { "old_line": null, "new_line": 16 }
                                }
                            }
                        }
                    ]
                }
            ])
            .to_string())
        };
        let run = |_: &Path, _: &[&str]| Err("unexpected git");
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };

        let list = handle_with(
            &root,
            &status,
            Some(GL_URL),
            &make_req("prDiscussions", &root, json!({ "url": GL_URL })),
            &deps,
        )
        .expect("gitlab list");
        assert_eq!(list["provider"], "gitlab");
        assert_eq!(list["threads"].as_array().map(Vec::len), Some(1));
        assert_eq!(list["threads"][0]["id"], "disc_1");
        assert_eq!(list["threads"][0]["line"], 18);
        assert_eq!(list["threads"][0]["startLine"], 16);
        assert_eq!(
            list["threads"][0]["comments"][0]["url"],
            "https://gitlab.example.com/team/sub/app/-/merge_requests/5#note_101"
        );

        let reply = handle_with(
            &root,
            &status,
            Some(GL_URL),
            &make_req(
                "replyPrDiscussion",
                &root,
                json!({ "url": GL_URL, "threadId": "disc_1", "body": "@/etc/passwd" }),
            ),
            &deps,
        )
        .expect("gitlab reply");
        assert_eq!(reply["id"], "303");
        assert_eq!(reply["body"], "Fixed with <redacted>");
        assert_eq!(
            reply["url"],
            "https://gitlab.example.com/team/sub/app/-/merge_requests/5#note_303"
        );
        assert!(reply["createdAt"].as_i64().unwrap_or(0) > 0);

        let resolved = handle_with(
            &root,
            &status,
            Some(GL_URL),
            &make_req(
                "resolvePrDiscussion",
                &root,
                json!({ "url": GL_URL, "threadId": "disc_1", "resolved": true }),
            ),
            &deps,
        )
        .expect("gitlab resolve");
        assert_eq!(resolved, json!({ "id": "disc_1", "resolved": true }));

        let recorded = calls.borrow();
        let post_call = recorded
            .iter()
            .find(|(_, args, _)| args.iter().any(|a| a == "POST"))
            .expect("POST call");
        assert_eq!(post_call.0, "glab");
        assert!(post_call.1.contains(&"--hostname".to_owned()));
        assert!(post_call.1.contains(&"gitlab.example.com".to_owned()));
        assert!(post_call.1.contains(&"--input".to_owned()));
        assert!(
            post_call
                .1
                .iter()
                .any(|a| a == "projects/team%2Fsub%2Fapp/merge_requests/5/discussions/disc_1/notes")
        );
        assert_eq!(post_call.2, Some(json!({ "body": "@/etc/passwd" })));
    }

    #[test]
    fn pr_files_falls_back_to_platform_api_and_filters_unsafe_paths() {
        let root = test_root();
        let head_oid = fake_oid('c');
        let status = github_status(&head_oid);
        let forge = |_dir: &Path, tool: &str, args: &[&str], _input: Option<&[u8]>| {
            assert_eq!(tool, "gh");
            if args.contains(&"graphql") {
                return Ok(json!({
                    "data": {
                        "repository": {
                            "pullRequest": {
                                "url": GH_URL,
                                "baseRefName": "main",
                                "headRefName": "feat/refund",
                                "headRefOid": head_oid,
                            }
                        }
                    }
                })
                .to_string());
            }
            Ok(json!([
                {
                    "filename": "src/a.ts",
                    "status": "modified",
                    "additions": 4,
                    "deletions": 1,
                },
                {
                    "filename": "../escape.ts",
                    "status": "added",
                    "additions": 1,
                    "deletions": 0,
                },
                {
                    "filename": "src/new.ts",
                    "previous_filename": "src/old.ts",
                    "status": "renamed",
                    "additions": 2,
                    "deletions": 2,
                },
            ])
            .to_string())
        };
        let run = |_: &Path, _: &[&str]| Err(REQUEST_FAILED);
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };

        let req = make_req("prFiles", &root, json!({ "url": GH_URL }));
        let res = handle_with(&root, &status, Some(GH_URL), &req, &deps).expect("api fallback");
        assert_eq!(res["baseOid"], Value::Null);
        assert_eq!(res["headOid"], head_oid);
        assert_eq!(
            res["files"],
            json!([
                {
                    "path": "src/a.ts",
                    "oldPath": null,
                    "status": "modified",
                    "insertions": 4,
                    "deletions": 1,
                },
                {
                    "path": "src/new.ts",
                    "oldPath": "src/old.ts",
                    "status": "renamed",
                    "insertions": 2,
                    "deletions": 2,
                },
            ])
        );
    }

    struct TempRepo {
        dir: PathBuf,
    }

    impl TempRepo {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-git-discussions-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp repo");
            Self { dir }
        }

        fn git(&self, args: &[&str]) -> String {
            let mut cmd = Command::new("git");
            cmd.current_dir(&self.dir)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .args(args);
            let out = cmd.output().expect("spawn git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).expect("utf8 stdout")
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn pr_files_uses_local_git_objects_across_multiple_commits() {
        let repo = TempRepo::new("pr-files");
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test User"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        fs::create_dir_all(repo.dir.join("src")).expect("mkdir src");
        fs::write(repo.dir.join("src/a.ts"), "export const a = 1\n").expect("write a");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "base"]);
        let base_oid = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();

        repo.git(&["checkout", "-q", "-b", "feat/refund"]);
        fs::write(repo.dir.join("src/a.ts"), "export const a = 2\n").expect("write a2");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "first"]);

        fs::write(repo.dir.join("src/a.ts"), "export const a = 3\n").expect("write a3");
        fs::write(repo.dir.join("src/b.ts"), "export const b = 1\n").expect("write b");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "second"]);
        let head_oid = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();

        let status = github_status(&head_oid);
        let api_files_called = RefCell::new(false);
        let forge = |_dir: &Path, _tool: &str, args: &[&str], _input: Option<&[u8]>| {
            if args.contains(&"graphql") {
                return Ok(json!({
                    "data": {
                        "repository": {
                            "pullRequest": {
                                "url": GH_URL,
                                "baseRefName": "main",
                                "headRefName": "feat/refund",
                                "headRefOid": head_oid,
                            }
                        }
                    }
                })
                .to_string());
            }
            *api_files_called.borrow_mut() = true;
            Err("request_failed")
        };
        let deps = Deps {
            fields: &test_fields,
            run: &|dir, args| super::super::run(dir, args),
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };

        let req = make_req("prFiles", &repo.dir, json!({ "url": GH_URL }));
        let res = handle_with(&repo.dir, &status, Some(GH_URL), &req, &deps).expect("local files");
        assert!(!*api_files_called.borrow());
        assert_eq!(res["baseOid"], base_oid);
        assert_eq!(res["headOid"], head_oid);
        assert_eq!(
            res["files"],
            json!([
                {
                    "path": "src/a.ts",
                    "oldPath": null,
                    "status": "modified",
                    "insertions": 1,
                    "deletions": 1,
                },
                {
                    "path": "src/b.ts",
                    "oldPath": null,
                    "status": "added",
                    "insertions": 1,
                    "deletions": 0,
                },
            ])
        );
    }

    #[test]
    fn maps_forge_auth_and_tool_missing_errors_cleanly() {
        let root = test_root();
        let status = github_status(&fake_oid('a'));
        let run = |_: &Path, _: &[&str]| Err("unexpected git");

        let auth_forge = |_: &Path, _: &str, _: &[&str], _: Option<&[u8]>| Err("auth_required");
        let auth_deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &auth_forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };
        let req = make_req("prDiscussions", &root, json!({ "url": GH_URL }));
        assert_eq!(
            handle_with(&root, &status, Some(GH_URL), &req, &auth_deps),
            Err(AUTH_REQUIRED)
        );

        let missing_forge = |_: &Path, _: &str, _: &[&str], _: Option<&[u8]>| Err("tool_missing");
        let missing_deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &missing_forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };
        assert_eq!(
            handle_with(&root, &status, Some(GH_URL), &req, &missing_deps),
            Err(REQUEST_FAILED)
        );
    }

    #[test]
    fn rejects_detached_unborn_mismatched_provider_and_bad_reply_bodies() {
        let root = test_root();
        let forge = |_: &Path, _: &str, _: &[&str], _: Option<&[u8]>| Err("unexpected forge");
        let run = |_: &Path, _: &[&str]| Err("unexpected git");
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };

        let req = make_req("prDiscussions", &root, json!({ "url": GH_URL }));
        let mut detached = github_status(&fake_oid('a'));
        detached["detached"] = json!(true);
        assert_eq!(
            handle_with(&root, &detached, Some(GH_URL), &req, &deps),
            Err(OPERATION_RESTRICTED)
        );

        let mut unborn = github_status(&fake_oid('a'));
        unborn["oid"] = Value::Null;
        assert_eq!(
            handle_with(&root, &unborn, Some(GH_URL), &req, &deps),
            Err(OPERATION_RESTRICTED)
        );

        let gl_status = gitlab_status(&fake_oid('b'));
        assert_eq!(
            handle_with(&root, &gl_status, Some(GH_URL), &req, &deps),
            Err(OPERATION_RESTRICTED)
        );

        let ok_status = github_status(&fake_oid('a'));
        let blank_body = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_1", "body": "   \n\t  " }),
        );
        assert_eq!(
            handle_with(&root, &ok_status, Some(GH_URL), &blank_body, &deps),
            Err(INVALID_REQUEST)
        );

        let nul_body = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_1", "body": "hi\0there" }),
        );
        assert_eq!(
            handle_with(&root, &ok_status, Some(GH_URL), &nul_body, &deps),
            Err(INVALID_REQUEST)
        );

        let huge_body = "a".repeat(parse::MAX_DISCUSSION_REPLY_BODY_CHARS + 1);
        let too_long = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_1", "body": huge_body }),
        );
        assert_eq!(
            handle_with(&root, &ok_status, Some(GH_URL), &too_long, &deps),
            Err(INVALID_REQUEST)
        );
    }

    #[test]
    fn rejects_mismatched_returned_pr_url_and_handles_gitlab_pr_files_fallback() {
        let root = test_root();
        let gh_status = github_status(&fake_oid('a'));
        let run = |_: &Path, _: &[&str]| Err(REQUEST_FAILED);

        let wrong_url_forge = |_: &Path, _: &str, _: &[&str], _: Option<&[u8]>| {
            Ok(json!({
                "data": {
                    "repository": {
                        "pullRequest": {
                            "url": "https://github.com/other/repo/pull/99",
                            "reviewThreads": { "nodes": [] },
                        }
                    }
                }
            })
            .to_string())
        };
        let wrong_deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &wrong_url_forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };
        let req = make_req("prDiscussions", &root, json!({ "url": GH_URL }));
        assert_eq!(
            handle_with(&root, &gh_status, Some(GH_URL), &req, &wrong_deps),
            Err(REQUEST_FAILED)
        );

        let head_oid = fake_oid('d');
        let gl_status = gitlab_status(&head_oid);
        let gl_forge = |_: &Path, tool: &str, args: &[&str], _: Option<&[u8]>| {
            assert_eq!(tool, "glab");
            let endpoint = args.last().copied().unwrap_or("");
            if endpoint.ends_with("/merge_requests/5") {
                return Ok(json!({
                    "web_url": GL_URL,
                    "target_branch": "main",
                    "source_branch": "feat/refund",
                    "diff_refs": { "head_sha": head_oid },
                })
                .to_string());
            }
            if endpoint.contains("/merge_requests/5/diffs") {
                return Ok(json!([
                    { "old_path": "src/a.ts", "new_path": "src/a.ts", "new_file": true },
                    { "old_path": "src/old.ts", "new_path": "src/new.ts", "renamed_file": true },
                    { "old_path": "../bad.ts", "new_path": "../bad.ts", "deleted_file": true },
                ])
                .to_string());
            }
            Err("request_failed")
        };
        let gl_deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &gl_forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };
        let gl_req = make_req("prFiles", &root, json!({ "url": GL_URL }));
        let res = handle_with(&root, &gl_status, Some(GL_URL), &gl_req, &gl_deps)
            .expect("gitlab prFiles fallback");
        assert_eq!(res["baseOid"], Value::Null);
        assert_eq!(res["headOid"], head_oid);
        assert_eq!(
            res["files"],
            json!([
                {
                    "path": "src/a.ts",
                    "oldPath": null,
                    "status": "added",
                    "insertions": null,
                    "deletions": null,
                },
                {
                    "path": "src/new.ts",
                    "oldPath": "src/old.ts",
                    "status": "renamed",
                    "insertions": null,
                    "deletions": null,
                },
            ])
        );
    }

    #[test]
    fn parses_iso_timestamps_and_unresolves_github_threads() {
        assert_eq!(
            parse::parse_iso_timestamp_ms(Some(&json!("2026-12-24T10:00:00Z"))),
            Some(1_798_106_400_000)
        );
        assert_eq!(
            parse::parse_iso_timestamp_ms(Some(&json!("2026-12-24T12:00:00.25+02:00"))),
            Some(1_798_106_400_250)
        );
        assert_eq!(
            parse::parse_iso_timestamp_ms(Some(&json!("2026-12-24T05:00:00-0500"))),
            Some(1_798_106_400_000)
        );
        assert_eq!(
            parse::parse_iso_timestamp_ms(Some(&json!("not-a-date"))),
            None
        );

        let root = test_root();
        let status = github_status(&fake_oid('a'));
        let run = |_: &Path, _: &[&str]| Err("unexpected git");
        let forge = |_: &Path, _: &str, _: &[&str], input: Option<&[u8]>| {
            let body = input
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                .unwrap_or(Value::Null);
            let query = body["query"].as_str().unwrap_or("");
            if query.contains("reviewThreads") {
                return Ok(gh_discussions_payload());
            }
            assert!(query.contains("unresolveReviewThread"));
            Ok(json!({
                "data": {
                    "unresolveReviewThread": {
                        "thread": { "id": "PRRT_kwDO_2", "isResolved": false }
                    }
                }
            })
            .to_string())
        };
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };
        let req = make_req(
            "resolvePrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_kwDO_2", "resolved": false }),
        );
        let res = handle_with(&root, &status, Some(GH_URL), &req, &deps).expect("unresolve");
        assert_eq!(res, json!({ "id": "PRRT_kwDO_2", "resolved": false }));
    }

    #[test]
    fn subfolder_allows_discussion_reads_and_mutations() {
        let root = test_root();
        let mut status = github_status(&fake_oid('a'));
        status["workspacePrefix"] = json!("packages/app");
        let run = |_: &Path, _: &[&str]| Err("unexpected git");
        let forge = |_: &Path, _: &str, args: &[&str], input: Option<&[u8]>| {
            assert!(
                args.iter()
                    .all(|arg| !arg.contains("addPullRequestReviewThreadReply"))
            );
            let body: Value =
                serde_json::from_slice(input.expect("GraphQL request on stdin")).unwrap();
            if body["query"]
                .as_str()
                .unwrap()
                .contains("addPullRequestReviewThreadReply")
            {
                Ok(json!({
                    "data": {
                        "addPullRequestReviewThreadReply": {
                            "comment": {
                                "id": "PRRC_sub",
                                "body": "reply",
                                "author": { "login": "alice" },
                                "createdAt": "2026-04-02T00:00:00Z",
                                "url": "https://github.com/octo/app/pull/42#discussion_r9"
                            }
                        }
                    }
                })
                .to_string())
            } else {
                Ok(gh_discussions_payload())
            }
        };
        let deps = Deps {
            fields: &test_fields,
            run: &run,
            forge: &forge,
            is_oid: &test_is_oid,
            safe_text: &test_safe_text,
            redact: &test_redact,
        };
        let read_req = make_req("prDiscussions", &root, json!({ "url": GH_URL }));
        let threads =
            handle_with(&root, &status, Some(GH_URL), &read_req, &deps).expect("subfolder read");
        assert!(threads["threads"].as_array().is_some());

        let reply_req = make_req(
            "replyPrDiscussion",
            &root,
            json!({ "url": GH_URL, "threadId": "PRRT_kwDO_1", "body": "reply" }),
        );
        let reply =
            handle_with(&root, &status, Some(GH_URL), &reply_req, &deps).expect("subfolder reply");
        assert_eq!(reply["id"], "PRRC_sub");
        assert_eq!(reply["body"], "reply");
    }
}
