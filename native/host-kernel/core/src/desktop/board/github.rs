//! GitHub pull request, issue, and stack lookups and wire projections for the
//! native desktop board service.
//!
//! Mirrors `src/agent-host/git/github.ts`, `src/shared/autofix.ts`, and
//! `native/desktop/preview/live-board.ts`.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::{
    GitHubRefKind, MAX_TITLE_CHARS, ParsedGitHubRefUrl, parse_github_ref_url_str,
    sanitize_board_text,
};

const GH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_GH_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_GIT_CONFIG_BYTES: u64 = 1024 * 1024;
const GITHUB_STACKS_API_VERSION: &str = "2026-03-10";

const PULL_REQUEST_FIELDS: &str = "number,title,state,isDraft,isCrossRepository,url,headRefName,baseRefName,headRefOid,reviewDecision,reviewRequests,latestReviews,mergeStateStatus,statusCheckRollup,updatedAt,author,createdAt,mergedAt,closedAt,additions,deletions,changedFiles";

const ISSUE_QUERY: &str = "query($owner: String!, $repo: String!, $number: Int!) { \
repository(owner: $owner, name: $repo) { \
issueOrPullRequest(number: $number) { \
__typename \
... on Issue { \
url number title state stateReason status { name } createdAt closedAt \
author { __typename login ... on User { name } } \
labels(first: 3) { totalCount nodes { name color } } \
comments { totalCount } \
closedByPullRequestsReferences(first: 1, includeClosedPrs: true) { \
nodes { url number state isDraft } } } \
... on PullRequest { url } } } }";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestInfo {
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub cross_repository: bool,
    pub head: String,
    pub base: String,
    pub head_oid: Option<String>,
    pub checks_state: String,
    pub checks_passed: u64,
    pub checks_failed: u64,
    pub checks_pending: u64,
    pub checks_runs_count: usize,
    pub review: Option<String>,
    pub mergeable: String,
    pub additions: u64,
    pub deletions: u64,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueInfo {
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub labels: Vec<String>,
    pub comments: u64,
    pub closed_by_number: Option<u64>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackInfo {
    pub url: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: String,
    pub base: String,
    pub item_count: usize,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceLookup {
    Pull(PullRequestInfo),
    Issue(IssueInfo),
    Stack(StackInfo),
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueOrRedirect {
    Issue(IssueInfo),
    PullRedirect(ParsedGitHubRefUrl),
}

/// Strict backend & UI admission gate for PR AutoFix (matches `src/shared/autofix.ts`).
pub fn is_auto_fix_eligible(pr: &PullRequestInfo) -> bool {
    if pr.state != "open" || pr.cross_repository {
        return false;
    }
    if pr.checks_state == "pending" || pr.checks_state == "failing" {
        return true;
    }
    if pr.review.as_deref() == Some("changes_requested") {
        return true;
    }
    if pr.checks_runs_count > 0 && pr.review.as_deref() == Some("review_required") {
        return true;
    }
    false
}

pub fn project_pull_request_ref(url: &str, pr: &PullRequestInfo) -> Value {
    json!({
        "kind": "pull",
        "url": url,
        "title": sanitize_board_text(&pr.title, false, MAX_TITLE_CHARS),
        "number": pr.number,
        "state": pr.state,
        "head": sanitize_board_text(&pr.head, false, 120),
        "base": sanitize_board_text(&pr.base, false, 120),
        "additions": pr.additions,
        "deletions": pr.deletions,
        "checksState": pr.checks_state,
        "checksPassed": pr.checks_passed,
        "checksFailed": pr.checks_failed,
        "checksPending": pr.checks_pending,
        "review": pr.review,
        "mergeable": pr.mergeable,
        "autoFixEligible": is_auto_fix_eligible(pr),
        "updatedAt": pr.updated_at,
    })
}

pub fn project_issue_ref(url: &str, issue: &IssueInfo) -> Value {
    let labels: Vec<String> = issue
        .labels
        .iter()
        .take(3)
        .map(|name| sanitize_board_text(name, false, 40))
        .filter(|name| !name.is_empty())
        .collect();
    json!({
        "kind": "issue",
        "url": url,
        "title": sanitize_board_text(&issue.title, false, MAX_TITLE_CHARS),
        "number": issue.number,
        "state": issue.state,
        "labels": labels,
        "comments": issue.comments,
        "closedByNumber": issue.closed_by_number,
        "updatedAt": issue.updated_at,
    })
}

pub fn project_stack_ref(url: &str, stack: &StackInfo) -> Value {
    json!({
        "kind": "stack",
        "url": url,
        "title": sanitize_board_text(&stack.title, false, MAX_TITLE_CHARS),
        "number": stack.number,
        "state": stack.state,
        "base": sanitize_board_text(&stack.base, false, 120),
        "itemCount": stack.item_count,
        "updatedAt": stack.updated_at,
    })
}

pub fn project_reference_lookup(url: &str, found: &ReferenceLookup) -> Value {
    match found {
        ReferenceLookup::Pull(pr) => project_pull_request_ref(url, pr),
        ReferenceLookup::Issue(issue) => project_issue_ref(url, issue),
        ReferenceLookup::Stack(stack) => project_stack_ref(url, stack),
        ReferenceLookup::Unavailable { reason } => json!({
            "kind": "unavailable",
            "url": url,
            "unavailableReason": reason,
        }),
    }
}

pub fn fetch_pull_request(parsed: &ParsedGitHubRefUrl) -> Result<PullRequestInfo, &'static str> {
    if parsed.kind != GitHubRefKind::Pull
        || matches!(parsed.owner.as_str(), "." | "..")
        || matches!(parsed.repo.as_str(), "." | "..")
    {
        return Err("invalid_request");
    }
    let stdout = run_gh(&["pr", "view", &parsed.url, "--json", PULL_REQUEST_FIELDS])?;
    let raw: Value = serde_json::from_str(&stdout).map_err(|_| "request_failed")?;
    map_pull_request_json(&raw)
}

pub fn fetch_reference(parsed: &ParsedGitHubRefUrl) -> Result<ReferenceLookup, &'static str> {
    if matches!(parsed.owner.as_str(), "." | "..") || matches!(parsed.repo.as_str(), "." | "..") {
        return Err("invalid_request");
    }
    match parsed.kind {
        GitHubRefKind::Pull => Ok(ReferenceLookup::Pull(fetch_pull_request(parsed)?)),
        GitHubRefKind::Issues => {
            let query_arg = format!("query={ISSUE_QUERY}");
            let owner_arg = format!("owner={}", parsed.owner);
            let repo_arg = format!("repo={}", parsed.repo);
            let num_arg = format!("number={}", parsed.number);
            let stdout = run_gh(&[
                "api",
                "graphql",
                "--hostname",
                "github.com",
                "-f",
                &query_arg,
                "-f",
                &owner_arg,
                "-f",
                &repo_arg,
                "-F",
                &num_arg,
            ])?;
            let raw: Value = serde_json::from_str(&stdout).map_err(|_| "request_failed")?;
            match map_issue_json(&raw, parsed)? {
                IssueOrRedirect::Issue(issue) => Ok(ReferenceLookup::Issue(issue)),
                IssueOrRedirect::PullRedirect(pr_url) => {
                    Ok(ReferenceLookup::Pull(fetch_pull_request(&pr_url)?))
                }
            }
        }
        GitHubRefKind::Stack => {
            let api_ver = format!("X-GitHub-Api-Version: {GITHUB_STACKS_API_VERSION}");
            let endpoint = format!(
                "repos/{}/{}/stacks/{}",
                parsed.owner, parsed.repo, parsed.number
            );
            let stdout = run_gh(&[
                "api",
                "--hostname",
                "github.com",
                "-H",
                "Accept: application/vnd.github+json",
                "-H",
                &api_ver,
                &endpoint,
            ])?;
            let raw: Value = serde_json::from_str(&stdout).map_err(|_| "request_failed")?;
            Ok(ReferenceLookup::Stack(map_stack_json(&raw, parsed)?))
        }
    }
}

pub fn map_pull_request_json(raw: &Value) -> Result<PullRequestInfo, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    let url = str_field(obj, "url");
    let parsed = parse_github_ref_url_str(url)?;
    if parsed.kind != GitHubRefKind::Pull {
        return Err("request_failed");
    }
    let state = match str_field(obj, "state").to_ascii_uppercase().as_str() {
        "MERGED" => "merged",
        "CLOSED" => "closed",
        _ => {
            if obj.get("isDraft").and_then(Value::as_bool) == Some(true) {
                "draft"
            } else {
                "open"
            }
        }
    };
    let (checks_state, checks_passed, checks_failed, checks_pending, checks_runs_count) =
        summarize_checks(obj.get("statusCheckRollup"));
    let review = match str_field(obj, "reviewDecision")
        .to_ascii_uppercase()
        .as_str()
    {
        "APPROVED" => Some("approved".to_owned()),
        "CHANGES_REQUESTED" => Some("changes_requested".to_owned()),
        "REVIEW_REQUIRED" => Some("review_required".to_owned()),
        _ => None,
    };
    let mergeable = match str_field(obj, "mergeStateStatus")
        .to_ascii_uppercase()
        .as_str()
    {
        "CLEAN" | "HAS_HOOKS" | "UNSTABLE" => "clean",
        "DIRTY" => "conflicting",
        "BLOCKED" | "BEHIND" | "DRAFT" => "blocked",
        _ => "unknown",
    };
    let head_oid = str_field(obj, "headRefOid");
    Ok(PullRequestInfo {
        url: parsed.url,
        owner: parsed.owner,
        repo: parsed.repo,
        number: parsed.number,
        title: str_field(obj, "title").to_owned(),
        state: state.to_owned(),
        cross_repository: obj.get("isCrossRepository").and_then(Value::as_bool) == Some(true),
        head: str_field(obj, "headRefName").to_owned(),
        base: str_field(obj, "baseRefName").to_owned(),
        head_oid: (!head_oid.is_empty()).then(|| head_oid.to_owned()),
        checks_state: checks_state.to_owned(),
        checks_passed,
        checks_failed,
        checks_pending,
        checks_runs_count,
        review,
        mergeable: mergeable.to_owned(),
        additions: u64_count(obj.get("additions")),
        deletions: u64_count(obj.get("deletions")),
        updated_at: time_field(obj, "updatedAt").unwrap_or(0),
    })
}

pub fn map_issue_json(
    raw: &Value,
    expected: &ParsedGitHubRefUrl,
) -> Result<IssueOrRedirect, &'static str> {
    if expected.kind != GitHubRefKind::Issues {
        return Err("invalid_request");
    }
    let item = raw
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("repository"))
        .and_then(Value::as_object)
        .and_then(|r| r.get("issueOrPullRequest"))
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    let typename = str_field(item, "__typename");
    if typename == "PullRequest" {
        let pull_url = format!(
            "https://github.com/{}/{}/pull/{}",
            expected.owner, expected.repo, expected.number
        );
        return Ok(IssueOrRedirect::PullRedirect(parse_github_ref_url_str(
            &pull_url,
        )?));
    }
    if typename != "Issue" {
        return Err("request_failed");
    }
    let closed = str_field(item, "state").eq_ignore_ascii_case("CLOSED");
    let reason = str_field(item, "stateReason").to_ascii_uppercase();
    let state = if !closed {
        "open"
    } else if reason == "NOT_PLANNED" || reason == "DUPLICATE" {
        "not_planned"
    } else {
        "completed"
    };
    let mut labels = Vec::new();
    if let Some(nodes) = item
        .get("labels")
        .and_then(Value::as_object)
        .and_then(|l| l.get("nodes"))
        .and_then(Value::as_array)
    {
        for node in nodes.iter().take(3) {
            if let Some(name) = node.get("name").and_then(Value::as_str)
                && !name.is_empty()
            {
                labels.push(name.to_owned());
            }
        }
    }
    let comments = item
        .get("comments")
        .and_then(Value::as_object)
        .map(|c| u64_count(c.get("totalCount")))
        .unwrap_or(0);
    let closed_by_number = if closed {
        item.get("closedByPullRequestsReferences")
            .and_then(Value::as_object)
            .and_then(|r| r.get("nodes"))
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
            .and_then(|node| {
                let node_url = str_field(node, "url");
                let parsed = parse_github_ref_url_str(node_url).ok()?;
                if parsed.kind != GitHubRefKind::Pull {
                    return None;
                }
                node.get("number").and_then(Value::as_u64)
            })
    } else {
        None
    };
    let closed_at = if closed {
        time_field(item, "closedAt")
    } else {
        None
    };
    let created_at = time_field(item, "createdAt").unwrap_or(0);
    Ok(IssueOrRedirect::Issue(IssueInfo {
        url: expected.url.clone(),
        owner: expected.owner.clone(),
        repo: expected.repo.clone(),
        number: expected.number,
        title: str_field(item, "title").to_owned(),
        state: state.to_owned(),
        labels,
        comments,
        closed_by_number,
        updated_at: closed_at.unwrap_or(created_at),
    }))
}

pub fn map_stack_json(
    raw: &Value,
    expected: &ParsedGitHubRefUrl,
) -> Result<StackInfo, &'static str> {
    if expected.kind != GitHubRefKind::Stack {
        return Err("invalid_request");
    }
    let obj = raw.as_object().ok_or("request_failed")?;
    if let Some(prs) = obj.get("pull_requests")
        && !prs.is_null()
        && !prs.is_array()
    {
        return Err("request_failed");
    }
    let has_shape = obj.get("pull_requests").is_some_and(Value::is_array)
        || obj.get("open").is_some_and(Value::is_boolean)
        || obj.get("state").is_some_and(Value::is_string)
        || obj.get("base").is_some_and(Value::is_object);
    if !has_shape {
        return Err("request_failed");
    }
    let mut seen = std::collections::HashSet::new();
    let mut all_done = true;
    let mut item_count = 0usize;
    if let Some(arr) = obj.get("pull_requests").and_then(Value::as_array) {
        for entry in arr {
            let Some(item) = entry.as_object() else {
                continue;
            };
            let Some(num) = item
                .get("number")
                .and_then(Value::as_u64)
                .filter(|&n| n >= 1)
            else {
                continue;
            };
            if !seen.insert(num) {
                continue;
            }
            item_count += 1;
            let merged = item.get("merged") == Some(&Value::Bool(true))
                || time_field(item, "merged_at").is_some()
                || time_field(item, "mergedAt").is_some();
            let st = str_field(item, "state").to_ascii_uppercase();
            if !merged && st != "MERGED" && st != "CLOSED" {
                all_done = false;
            }
        }
    }
    let state = match str_field(obj, "state").to_ascii_lowercase().as_str() {
        "closed" => "closed",
        "open" => "open",
        _ => match obj.get("open").and_then(Value::as_bool) {
            Some(true) => "open",
            Some(false) => "closed",
            None => {
                if item_count > 0 && all_done {
                    "closed"
                } else {
                    "open"
                }
            }
        },
    };
    let base = match obj.get("base") {
        Some(Value::Object(b)) => str_field(b, "ref").trim().to_owned(),
        Some(Value::String(s)) => s.trim().to_owned(),
        _ => String::new(),
    };
    let title = {
        let t = str_field(obj, "title").trim();
        if !t.is_empty() {
            t.to_owned()
        } else {
            str_field(obj, "name").trim().to_owned()
        }
    };
    let updated_at = time_field(obj, "updated_at")
        .or_else(|| time_field(obj, "updatedAt"))
        .unwrap_or(0);
    Ok(StackInfo {
        url: expected.url.clone(),
        owner: expected.owner.clone(),
        repo: expected.repo.clone(),
        number: expected.number,
        title,
        state: state.to_owned(),
        base,
        item_count,
        updated_at,
    })
}

/// Verifies that the local Git repository's `origin` remote points to GitHub `owner/repo`
/// without spawning any subprocesses or executing repo hooks.
pub fn verify_origin_matches_github_repo(
    project_path: &Path,
    owner: &str,
    repo: &str,
) -> Result<bool, &'static str> {
    let Some(config_path) = resolve_git_config_path(project_path) else {
        return Ok(false);
    };
    let Ok(meta) = fs::symlink_metadata(&config_path) else {
        return Ok(false);
    };
    if super::is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_GIT_CONFIG_BYTES {
        return Ok(false);
    }
    let Ok(raw) = fs::read_to_string(&config_path) else {
        return Ok(false);
    };
    let Some(origin_url) = parse_origin_url(&raw) else {
        return Ok(false);
    };
    let Some((remote_owner, remote_repo)) = parse_github_remote_owner_repo(&origin_url) else {
        return Ok(false);
    };
    Ok(remote_owner.eq_ignore_ascii_case(owner) && remote_repo.eq_ignore_ascii_case(repo))
}

fn resolve_git_config_path(project_path: &Path) -> Option<PathBuf> {
    let mut current = project_path.to_path_buf();
    for _ in 0..64 {
        let dot_git = current.join(".git");
        if let Ok(meta) = fs::symlink_metadata(&dot_git)
            && !super::is_symlink_or_reparse(&meta)
        {
            if meta.is_dir() {
                return Some(dot_git.join("config"));
            }
            if meta.is_file() && meta.len() <= 4096 {
                let text = fs::read_to_string(&dot_git).ok()?;
                let raw_dir = text.trim().strip_prefix("gitdir:")?.trim();
                let git_dir = if Path::new(raw_dir).is_absolute() {
                    PathBuf::from(raw_dir)
                } else {
                    current.join(raw_dir)
                };
                // Worktree gitdirs have a `commondir` file pointing to the main repo git dir.
                let commondir_file = git_dir.join("commondir");
                if let Ok(cm) = fs::symlink_metadata(&commondir_file)
                    && !super::is_symlink_or_reparse(&cm)
                    && cm.is_file()
                    && cm.len() <= 4096
                    && let Ok(rel) = fs::read_to_string(&commondir_file)
                {
                    let rel = rel.trim();
                    if !rel.is_empty() {
                        let common = if Path::new(rel).is_absolute() {
                            PathBuf::from(rel)
                        } else {
                            git_dir.join(rel)
                        };
                        let common_cfg = common.join("config");
                        if common_cfg.is_file() {
                            return Some(common_cfg);
                        }
                    }
                }
                return Some(git_dir.join("config"));
            }
        }
        if !current.pop() {
            break;
        }
    }
    None
}

fn parse_origin_url(config: &str) -> Option<String> {
    let mut in_origin = false;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = line[1..line.len() - 1].trim();
            in_origin = header.eq_ignore_ascii_case("remote \"origin\"");
            continue;
        }
        if in_origin
            && let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("url")
        {
            let value = v.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

pub(crate) fn parse_github_remote_owner_repo(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    let rest = if let Some(after) = trimmed.strip_prefix("https://") {
        let after = after
            .split_once('@')
            .map_or(after, |(_, host_path)| host_path);
        after
            .strip_prefix("github.com/")
            .or_else(|| after.strip_prefix("GITHUB.COM/"))?
    } else if let Some(after) = trimmed.strip_prefix("ssh://") {
        let after = after
            .split_once('@')
            .map_or(after, |(_, host_path)| host_path);
        after
            .strip_prefix("github.com/")
            .or_else(|| after.strip_prefix("github.com:22/"))?
    } else if let Some(after) = trimmed.strip_prefix("git@github.com:") {
        after
    } else {
        return None;
    };
    let clean = rest
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or(rest.trim_end_matches('/'));
    let (owner, repo) = clean.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

fn summarize_checks(rollup: Option<&Value>) -> (&'static str, u64, u64, u64, usize) {
    let (mut passed, mut failed, mut pending, mut runs) = (0u64, 0u64, 0u64, 0usize);
    if let Some(items) = rollup.and_then(Value::as_array) {
        for raw in items {
            let Some(item) = raw.as_object() else {
                continue;
            };
            runs += 1;
            let is_status_ctx = str_field(item, "__typename") == "StatusContext"
                || (!item.contains_key("status") && item.contains_key("state"));
            if is_status_ctx {
                match str_field(item, "state").to_ascii_uppercase().as_str() {
                    "SUCCESS" => passed += 1,
                    "FAILURE" | "ERROR" => failed += 1,
                    _ => pending += 1,
                }
            } else if !str_field(item, "status").eq_ignore_ascii_case("COMPLETED") {
                pending += 1;
            } else {
                match str_field(item, "conclusion").to_ascii_uppercase().as_str() {
                    "SUCCESS" | "NEUTRAL" | "SKIPPED" => passed += 1,
                    "" => pending += 1,
                    _ => failed += 1,
                }
            }
        }
    }
    let state = if failed > 0 {
        "failing"
    } else if pending > 0 {
        "pending"
    } else if passed > 0 {
        "passing"
    } else {
        "none"
    };
    (state, passed, failed, pending, runs)
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> &'a str {
    obj.get(key).and_then(Value::as_str).unwrap_or("")
}

fn u64_count(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

fn time_field(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key)
        .and_then(Value::as_str)
        .and_then(parse_iso8601_ms)
}

fn parse_iso8601_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let b = s.as_bytes();
    if !b.is_ascii()
        || b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let minute: u32 = s[14..16].parse().ok()?;
    let second: u32 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut idx = 19usize;
    let mut millis = 0i64;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let frac_start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == frac_start {
            return None;
        }
        let mut mul = 100i64;
        for ch in s[frac_start..idx].bytes().take(3) {
            millis += i64::from(ch - b'0') * mul;
            mul /= 10;
        }
    }
    let tz = &s[idx..];
    let offset_secs: i64 = if tz.eq_ignore_ascii_case("Z") {
        0
    } else if tz.len() == 6 && matches!(tz.as_bytes()[0], b'+' | b'-') && tz.as_bytes()[3] == b':' {
        let sign = if tz.as_bytes()[0] == b'+' { 1 } else { -1 };
        let th: i64 = tz[1..3].parse().ok()?;
        let tm: i64 = tz[4..6].parse().ok()?;
        if th > 23 || tm > 59 {
            return None;
        }
        sign * (th * 3600 + tm * 60)
    } else if tz.len() == 5 && matches!(tz.as_bytes()[0], b'+' | b'-') {
        let sign = if tz.as_bytes()[0] == b'+' { 1 } else { -1 };
        let th: i64 = tz[1..3].parse().ok()?;
        let tm: i64 = tz[3..5].parse().ok()?;
        if th > 23 || tm > 59 {
            return None;
        }
        sign * (th * 3600 + tm * 60)
    } else {
        return None;
    };
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second.min(59)))?
        .checked_sub(offset_secs)?;
    let total_ms = secs.checked_mul(1_000)?.checked_add(millis)?;
    (total_ms > 0).then_some(total_ms as u64)
}

fn resolve_gh_executable() -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    let is_windows = cfg!(windows);
    let exts: Vec<String> = if is_windows {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.starts_with('.') {
                    s.to_owned()
                } else {
                    format!(".{s}")
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    for dir in std::env::split_paths(&path_env) {
        if !dir.is_absolute() {
            continue;
        }
        if is_windows {
            for ext in &exts {
                let candidate = dir.join(format!("gh{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        } else {
            let candidate = dir.join("gh");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn run_gh(args: &[&str]) -> Result<String, &'static str> {
    if args.iter().any(|a| a.contains('\0')) {
        return Err("invalid_request");
    }
    let exe = resolve_gh_executable().ok_or("request_failed")?;
    let safe_cwd = exe
        .parent()
        .filter(|d| d.is_dir())
        .ok_or("request_failed")?;
    let mut cmd = Command::new(&exe);
    cmd.current_dir(safe_cwd)
        .args(args)
        .env("GH_HOST", "github.com")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("NO_COLOR", "1")
        .env("LC_ALL", "C")
        .env_remove("GH_REPO")
        .env_remove("GH_DEBUG")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.env("NoDefaultCurrentDirectoryInExePath", "1")
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|_| "request_failed")?;
    let stdout_pipe = child.stdout.take().ok_or("request_failed")?;
    let stderr_pipe = child.stderr.take().ok_or("request_failed")?;

    let (tx_out, rx_out) = mpsc::channel();
    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stdout_pipe.take((MAX_GH_STDOUT_BYTES + 1) as u64);
        let _ = limited.read_to_end(&mut buf);
        let _ = tx_out.send(buf);
    });
    let (tx_err, rx_err) = mpsc::channel();
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        let mut limited = stderr_pipe.take(64 * 1024);
        let _ = limited.read_to_end(&mut buf);
        let _ = tx_err.send(buf);
    });

    let deadline = Instant::now() + GH_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err("request_failed");
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err("request_failed");
            }
        }
    };

    let _ = out_handle.join();
    let _ = err_handle.join();
    let stdout = rx_out.recv().map_err(|_| "request_failed")?;
    let stderr = rx_err.recv().unwrap_or_default();
    if stdout.len() > MAX_GH_STDOUT_BYTES {
        return Err("request_failed");
    }
    if !status.success() {
        let diag = String::from_utf8_lossy(&stderr).to_ascii_lowercase();
        return Err(
            if status.code() == Some(4)
                || diag.contains("http 401")
                || diag.contains("auth login")
                || diag.contains("not logged in")
            {
                "auth_required"
            } else {
                "request_failed"
            },
        );
    }
    String::from_utf8(stdout).map_err(|_| "request_failed")
}
