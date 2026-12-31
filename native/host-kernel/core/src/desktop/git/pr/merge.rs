//! Pull/merge request merge options evaluation and single-shot merge execution.
//!
//! Mirrors `src/agent-host/git/merge.ts` and `native/desktop/preview/live-git-pr.ts`.

use super::model::{
    HostingProvider, MergeBlocker, MergeMethod, MergeOptions, PULL_REQUEST_FIELDS, PrMergeable,
    PrReview, PrState, PullRequest, map_github_pull_request, map_gitlab_merge_request,
};
use super::remote::{GitLabRepo, percent_encode_component};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::time::Duration;

pub(super) const MERGE_RECHECK_MS: u64 = 1_500;
const MERGE_RECHECKS: usize = 2;

const MERGE_QUERY: &str = "query($owner: String!, $repo: String!, $number: Int!) {\n\
  repository(owner: $owner, name: $repo) {\n\
    squashMergeAllowed mergeCommitAllowed rebaseMergeAllowed\n\
    viewerPermission viewerDefaultMergeMethod\n\
    pullRequest(number: $number) {\n\
      headRefOid mergeStateStatus isInMergeQueue isMergeQueueEnabled\n\
      baseRef {\n\
        rules(first: 100) {\n\
          nodes {\n\
            type\n\
            parameters { ... on PullRequestParameters { allowedMergeMethods } }\n\
          }\n\
        }\n\
        branchProtectionRule { requiresLinearHistory }\n\
      }\n\
    }\n\
  }\n\
}";

#[derive(Clone, Debug)]
pub(super) struct MergeTarget {
    pub(super) provider: HostingProvider,
    pub(super) url: String,
    pub(super) owner: String,
    pub(super) repo: String,
    pub(super) number: u64,
    pub(super) gitlab: Option<GitLabRepo>,
}

#[derive(Clone, Debug)]
pub(super) struct MergeSnapshot {
    pub(super) pr: PullRequest,
    pub(super) options: MergeOptions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MergeOutcome {
    Merged(Box<PullRequest>),
    Failed {
        reason: &'static str,
        blocker: Option<MergeBlocker>,
    },
}

fn common_blocker(pr: &PullRequest) -> Option<MergeBlocker> {
    if pr.state.is_done() {
        return Some(MergeBlocker::NotOpen);
    }
    if pr.state == PrState::Draft {
        return Some(MergeBlocker::Draft);
    }
    if pr.mergeable == PrMergeable::Conflicting {
        return Some(MergeBlocker::Conflicts);
    }
    if pr.checks.state == super::model::ChecksState::Failing {
        return Some(MergeBlocker::ChecksFailed);
    }
    if pr.checks.state == super::model::ChecksState::Pending {
        return Some(MergeBlocker::ChecksPending);
    }
    if pr.review == Some(PrReview::ChangesRequested) {
        return Some(MergeBlocker::ChangesRequested);
    }
    if pr.review == Some(PrReview::ReviewRequired) {
        return Some(MergeBlocker::ReviewRequired);
    }
    None
}

fn remaining_blocker(pr: &PullRequest, methods: &[MergeMethod]) -> Option<MergeBlocker> {
    if pr.mergeable == PrMergeable::Blocked {
        return Some(MergeBlocker::Blocked);
    }
    if pr.checks.unknown {
        return Some(MergeBlocker::ChecksUnknown);
    }
    if !pr.is_ready_to_merge() || pr.head_oid.is_none() {
        return Some(MergeBlocker::Unknown);
    }
    if methods.is_empty() {
        Some(MergeBlocker::Methods)
    } else {
        None
    }
}

fn options_of(
    pr: &PullRequest,
    methods: Vec<MergeMethod>,
    preferred: Option<MergeMethod>,
    blocker: Option<MergeBlocker>,
) -> MergeOptions {
    let default_method = preferred
        .filter(|m| methods.contains(m))
        .or_else(|| methods.first().copied());
    MergeOptions {
        url: pr.url.clone(),
        head_oid: pr.head_oid.clone(),
        base: pr.base.clone(),
        methods,
        default_method,
        blocker,
    }
}

pub(super) fn sanitize_merge_options(
    raw: MergeOptions,
    expected_url: &str,
    is_oid: &dyn Fn(&str) -> bool,
    redact: &dyn Fn(&str) -> String,
) -> Option<MergeOptions> {
    if raw.base.is_empty() || redact(&raw.base) != raw.base {
        return None;
    }
    let head_oid = raw.head_oid.filter(|oid| is_oid(oid));
    let mut methods = Vec::new();
    for m in raw.methods {
        if !methods.contains(&m) {
            methods.push(m);
        }
    }
    let default_method = raw
        .default_method
        .filter(|m| methods.contains(m))
        .or_else(|| methods.first().copied());
    Some(MergeOptions {
        url: expected_url.to_owned(),
        head_oid,
        base: raw.base,
        methods,
        default_method,
        blocker: raw.blocker,
    })
}

fn github_methods(
    repository: &Map<String, Value>,
    base_ref: &Map<String, Value>,
) -> Vec<MergeMethod> {
    let mut allow_squash = repository
        .get("squashMergeAllowed")
        .and_then(Value::as_bool)
        == Some(true);
    let mut allow_merge = repository
        .get("mergeCommitAllowed")
        .and_then(Value::as_bool)
        == Some(true);
    let mut allow_rebase = repository
        .get("rebaseMergeAllowed")
        .and_then(Value::as_bool)
        == Some(true);
    let mut linear = base_ref
        .get("branchProtectionRule")
        .and_then(Value::as_object)
        .and_then(|r| r.get("requiresLinearHistory"))
        .and_then(Value::as_bool)
        == Some(true);

    if let Some(nodes) = base_ref
        .get("rules")
        .and_then(Value::as_object)
        .and_then(|r| r.get("nodes"))
        .and_then(Value::as_array)
    {
        for rule in nodes.iter().filter_map(Value::as_object) {
            if rule.get("type").and_then(Value::as_str) == Some("REQUIRED_LINEAR_HISTORY") {
                linear = true;
            }
            if let Some(methods) = rule
                .get("parameters")
                .and_then(Value::as_object)
                .and_then(|p| p.get("allowedMergeMethods"))
                .and_then(Value::as_array)
            {
                let has = |name: &str| {
                    methods
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|m| m.eq_ignore_ascii_case(name))
                };
                allow_squash &= has("squash");
                allow_merge &= has("merge");
                allow_rebase &= has("rebase");
            }
        }
    }
    if linear {
        allow_merge = false;
    }
    let mut out = Vec::with_capacity(3);
    if allow_squash {
        out.push(MergeMethod::Squash);
    }
    if allow_merge {
        out.push(MergeMethod::Merge);
    }
    if allow_rebase {
        out.push(MergeMethod::Rebase);
    }
    out
}

fn read_json_forge<F>(
    forge: &F,
    root: &Path,
    tool: &str,
    args: &[&str],
    input: Option<&[u8]>,
) -> Result<Value, &'static str>
where
    F: Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
{
    let stdout = forge(root, tool, args, input)?;
    serde_json::from_str(&stdout).map_err(|_| "request_failed")
}

fn read_github_snapshot<F>(
    forge: &F,
    root: &Path,
    target: &MergeTarget,
) -> Result<MergeSnapshot, &'static str>
where
    F: Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
{
    let view = read_json_forge(
        forge,
        root,
        "gh",
        &["pr", "view", &target.url, "--json", PULL_REQUEST_FIELDS],
        None,
    )?;
    let gql_body = serde_json::to_vec(&json!({
        "query": MERGE_QUERY,
        "variables": {
            "owner": target.owner,
            "repo": target.repo,
            "number": target.number,
        }
    }))
    .map_err(|_| "request_failed")?;
    let answer = read_json_forge(
        forge,
        root,
        "gh",
        &["api", "graphql", "--hostname", "github.com", "--input", "-"],
        Some(&gql_body),
    )?;

    let pr = map_github_pull_request(&view)?;
    let empty_map = Map::new();
    let repository = answer
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("repository"))
        .and_then(Value::as_object)
        .unwrap_or(&empty_map);
    let pull = repository
        .get("pullRequest")
        .and_then(Value::as_object)
        .unwrap_or(&empty_map);
    let base_ref = pull
        .get("baseRef")
        .and_then(Value::as_object)
        .unwrap_or(&empty_map);
    let methods = github_methods(repository, base_ref);

    let viewer_perm = repository
        .get("viewerPermission")
        .and_then(Value::as_str)
        .unwrap_or("");
    let can_write = matches!(viewer_perm, "WRITE" | "MAINTAIN" | "ADMIN");
    let gql_head_oid = pull.get("headRefOid").and_then(Value::as_str);

    let blocker = common_blocker(&pr)
        .or_else(|| {
            (pull.get("isInMergeQueue").and_then(Value::as_bool) == Some(true))
                .then_some(MergeBlocker::Queued)
        })
        .or_else(|| (!can_write).then_some(MergeBlocker::Permission))
        .or_else(|| {
            (pull.get("isMergeQueueEnabled").and_then(Value::as_bool) == Some(true))
                .then_some(MergeBlocker::Queue)
        })
        .or_else(|| {
            (pull.get("mergeStateStatus").and_then(Value::as_str) == Some("BEHIND"))
                .then_some(MergeBlocker::Behind)
        })
        .or_else(|| (gql_head_oid != pr.head_oid.as_deref()).then_some(MergeBlocker::Unknown))
        .or_else(|| remaining_blocker(&pr, &methods));

    let preferred = repository
        .get("viewerDefaultMergeMethod")
        .and_then(Value::as_str)
        .and_then(|s| MergeMethod::from_str(&s.to_ascii_lowercase()));

    Ok(MergeSnapshot {
        options: options_of(&pr, methods, preferred, blocker),
        pr,
    })
}

fn gitlab_project_api_path(target: &MergeTarget) -> String {
    let encoded = percent_encode_component(&format!("{}/{}", target.owner, target.repo));
    format!("projects/{encoded}")
}

fn gitlab_mr_api_path(target: &MergeTarget) -> String {
    format!(
        "{}/merge_requests/{}",
        gitlab_project_api_path(target),
        target.number
    )
}

fn is_on_merge_train<F>(forge: &F, root: &Path, target: &MergeTarget) -> bool
where
    F: Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
{
    let path = format!(
        "{}/merge_trains/merge_requests/{}",
        gitlab_project_api_path(target),
        target.number
    );
    let Ok(stdout) = forge(
        root,
        "glab",
        &["api", "--hostname", "gitlab.com", &path],
        None,
    ) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&stdout) else {
        return false;
    };
    matches!(
        val.get("status").and_then(Value::as_str),
        Some("idle" | "fresh" | "stale" | "merging")
    )
}

fn read_gitlab_snapshot<F>(
    forge: &F,
    root: &Path,
    target: &MergeTarget,
) -> Result<MergeSnapshot, &'static str>
where
    F: Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
{
    let mr_path = gitlab_mr_api_path(target);
    let proj_path = gitlab_project_api_path(target);
    let raw_mr = read_json_forge(
        forge,
        root,
        "glab",
        &["api", "--hostname", "gitlab.com", &mr_path],
        None,
    )?;
    let raw_proj = read_json_forge(
        forge,
        root,
        "glab",
        &["api", "--hostname", "gitlab.com", &proj_path],
        None,
    )?;
    let pr = map_gitlab_merge_request(&raw_mr, target.gitlab.as_ref(), true)?;

    let empty_map = Map::new();
    let mr_obj = raw_mr.as_object().unwrap_or(&empty_map);
    let proj_obj = raw_proj.as_object().unwrap_or(&empty_map);

    let own = if proj_obj.get("merge_method").and_then(Value::as_str) == Some("ff") {
        MergeMethod::Rebase
    } else {
        MergeMethod::Merge
    };
    let methods = match proj_obj.get("squash_option").and_then(Value::as_str) {
        Some("never") => vec![own],
        Some("always") => vec![MergeMethod::Squash],
        _ => vec![MergeMethod::Squash, own],
    };
    let squashes = mr_obj
        .get("squash_on_merge")
        .and_then(Value::as_bool)
        .or_else(|| mr_obj.get("squash").and_then(Value::as_bool))
        == Some(true);
    let trains = proj_obj
        .get("merge_trains_enabled")
        .and_then(Value::as_bool)
        == Some(true);
    let common = common_blocker(&pr);
    let queued = common.is_none() && trains && is_on_merge_train(forge, root, target);
    let detailed_blocker = match mr_obj.get("detailed_merge_status").and_then(Value::as_str) {
        Some("discussions_not_resolved") => Some(MergeBlocker::Discussions),
        Some("need_rebase") => Some(MergeBlocker::Behind),
        _ => None,
    };
    let can_merge_denied = mr_obj
        .get("user")
        .and_then(Value::as_object)
        .and_then(|u| u.get("can_merge"))
        .and_then(Value::as_bool)
        == Some(false);

    let blocker = common
        .or_else(|| queued.then_some(MergeBlocker::Queued))
        .or(detailed_blocker)
        .or_else(|| can_merge_denied.then_some(MergeBlocker::Permission))
        .or_else(|| trains.then_some(MergeBlocker::Queue))
        .or_else(|| remaining_blocker(&pr, &methods));

    let preferred = if squashes { MergeMethod::Squash } else { own };
    Ok(MergeSnapshot {
        options: options_of(&pr, methods, Some(preferred), blocker),
        pr,
    })
}

fn matches_target(pr: &PullRequest, target: &MergeTarget) -> bool {
    pr.url == target.url && pr.number == target.number
}

pub(super) fn read_merge_snapshot<F>(
    forge: &F,
    root: &Path,
    target: &MergeTarget,
    recheck_ms: u64,
) -> Result<MergeSnapshot, &'static str>
where
    F: Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
{
    let read_once = || -> Result<MergeSnapshot, &'static str> {
        let found = match target.provider {
            HostingProvider::Github => read_github_snapshot(forge, root, target)?,
            HostingProvider::Gitlab => read_gitlab_snapshot(forge, root, target)?,
        };
        if !matches_target(&found.pr, target) {
            return Err("conflict");
        }
        Ok(found)
    };
    let mut snapshot = read_once()?;
    for _ in 0..MERGE_RECHECKS {
        if snapshot.options.blocker != Some(MergeBlocker::Unknown) {
            break;
        }
        if recheck_ms > 0 {
            std::thread::sleep(Duration::from_millis(recheck_ms));
        }
        snapshot = read_once()?;
    }
    Ok(snapshot)
}

fn read_again<F>(forge: &F, root: &Path, target: &MergeTarget) -> Option<PullRequest>
where
    F: Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
{
    let pr = match target.provider {
        HostingProvider::Github => {
            let view = read_json_forge(
                forge,
                root,
                "gh",
                &["pr", "view", &target.url, "--json", PULL_REQUEST_FIELDS],
                None,
            )
            .ok()?;
            map_github_pull_request(&view).ok()?
        }
        HostingProvider::Gitlab => {
            let mr_path = gitlab_mr_api_path(target);
            let raw = read_json_forge(
                forge,
                root,
                "glab",
                &["api", "--hostname", "gitlab.com", &mr_path],
                None,
            )
            .ok()?;
            map_gitlab_merge_request(&raw, target.gitlab.as_ref(), true).ok()?
        }
    };
    matches_target(&pr, target).then_some(pr)
}

pub(super) struct Confirmation<'a> {
    pub head_oid: &'a str,
    pub base: &'a str,
    pub method: MergeMethod,
}

pub(super) fn merge_pull_request<F>(
    forge: &F,
    root: &Path,
    target: &MergeTarget,
    confirmation: Confirmation<'_>,
    recheck_ms: u64,
    now_ms: u64,
) -> MergeOutcome
where
    F: Fn(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
{
    let Confirmation {
        head_oid,
        base,
        method,
    } = confirmation;
    let snapshot = match read_merge_snapshot(forge, root, target, recheck_ms) {
        Ok(s) => s,
        Err("conflict") => {
            return MergeOutcome::Failed {
                reason: "stale",
                blocker: None,
            };
        }
        Err("auth_required") => {
            return MergeOutcome::Failed {
                reason: "permission",
                blocker: None,
            };
        }
        Err(_) => {
            return MergeOutcome::Failed {
                reason: "unconfirmed",
                blocker: None,
            };
        }
    };

    let pr = snapshot.pr;
    let confirmed = |request: &PullRequest| {
        request.url == target.url
            && request.head_oid.as_deref() == Some(head_oid)
            && request.base == base
    };
    if !confirmed(&pr) {
        return MergeOutcome::Failed {
            reason: "stale",
            blocker: None,
        };
    }
    if pr.state == PrState::Merged {
        return MergeOutcome::Merged(Box::new(pr));
    }
    if let Some(blocker) = snapshot.options.blocker {
        return MergeOutcome::Failed {
            reason: "blocked",
            blocker: Some(blocker),
        };
    }
    if !snapshot.options.methods.contains(&method) {
        return MergeOutcome::Failed {
            reason: "method",
            blocker: None,
        };
    }

    // Send the merge request exactly once; never replay after dispatch.
    let result = match target.provider {
        HostingProvider::Github => {
            let endpoint = format!(
                "repos/{}/{}/pulls/{}/merge",
                target.owner, target.repo, target.number
            );
            let Ok(payload) = serde_json::to_vec(&json!({
                "merge_method": method.as_str(),
                "sha": head_oid,
            })) else {
                return MergeOutcome::Failed {
                    reason: "unconfirmed",
                    blocker: None,
                };
            };
            forge(
                root,
                "gh",
                &[
                    "api",
                    "--hostname",
                    "github.com",
                    "--method",
                    "PUT",
                    &endpoint,
                    "--input",
                    "-",
                ],
                Some(&payload),
            )
        }
        HostingProvider::Gitlab => {
            let endpoint = format!("{}/merge", gitlab_mr_api_path(target));
            let sha_arg = format!("sha={head_oid}");
            let squash_arg = format!("squash={}", method == MergeMethod::Squash);
            forge(
                root,
                "glab",
                &[
                    "api",
                    "--hostname",
                    "gitlab.com",
                    "--method",
                    "PUT",
                    &endpoint,
                    "-f",
                    &sha_arg,
                    "-F",
                    &squash_arg,
                ],
                None,
            )
        }
    };

    if let Ok(stdout) = &result
        && let Ok(body) = serde_json::from_str::<Value>(stdout)
        && (body.get("merged").and_then(Value::as_bool) == Some(true)
            || body.get("state").and_then(Value::as_str) == Some("merged"))
    {
        let mut merged = pr;
        merged.state = PrState::Merged;
        merged.merged_at = Some(now_ms);
        return MergeOutcome::Merged(Box::new(merged));
    }

    // The platform may have completed the merge despite a transport or CLI error.
    if let Some(after) = read_again(forge, root, target) {
        if !confirmed(&after) {
            return MergeOutcome::Failed {
                reason: "stale",
                blocker: None,
            };
        }
        if after.state == PrState::Merged {
            return MergeOutcome::Merged(Box::new(after));
        }
        if let Some(blocker) = common_blocker(&after) {
            return MergeOutcome::Failed {
                reason: "blocked",
                blocker: Some(blocker),
            };
        }
    }

    if result == Err("auth_required") {
        return MergeOutcome::Failed {
            reason: "permission",
            blocker: None,
        };
    }
    MergeOutcome::Failed {
        reason: "unconfirmed",
        blocker: None,
    }
}
