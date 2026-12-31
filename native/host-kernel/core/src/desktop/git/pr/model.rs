//! Pull request / merge request models, CLI JSON mappers, and wire projections.
//!
//! Mirrors `src/agent-host/git/github.ts`, `src/agent-host/git/gitlab.ts`,
//! `src/shared/git.ts`, and `native/desktop/preview/live-git-pr.ts`.

use super::remote::{
    GitLabRepo, GithubRepo, PushTargetInfo, RemoteProvider, canonical_check_run_url, is_safe_slug,
    is_valid_branch_name, is_valid_gitlab_origin, is_valid_gitlab_path, is_valid_gitlab_segment,
    is_valid_tag_name, parse_github_pr_url,
};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub(super) const MAX_PR_TITLE_CHARS: usize = 256;
pub(super) const MAX_PR_BODY_CHARS: usize = 65_536;
pub(super) const MAX_PR_RUNS: usize = 20;
const MAX_BASE_CHOICES: usize = 100;

pub(super) const PULL_REQUEST_FIELDS: &str = "number,title,state,isDraft,isCrossRepository,url,headRefName,baseRefName,headRefOid,reviewDecision,reviewRequests,latestReviews,mergeStateStatus,statusCheckRollup,updatedAt,author,createdAt,mergedAt,closedAt,additions,deletions,changedFiles";
pub(super) const PULL_REQUEST_LIST_FIELDS: &str =
    "number,state,isDraft,url,headRefName,headRepositoryOwner,updatedAt";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HostingProvider {
    Github,
    Gitlab,
}

impl HostingProvider {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Gitlab => "gitlab",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

impl PrState {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Draft => "draft",
            Self::Merged => "merged",
            Self::Closed => "closed",
        }
    }

    pub(super) fn is_live(self) -> bool {
        matches!(self, Self::Open | Self::Draft)
    }

    pub(super) fn is_done(self) -> bool {
        matches!(self, Self::Merged | Self::Closed)
    }

    fn priority(self) -> u8 {
        match self {
            Self::Open => 3,
            Self::Draft => 2,
            Self::Merged => 1,
            Self::Closed => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CheckOutcome {
    Failed,
    Pending,
    Passed,
}

impl CheckOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Pending => "pending",
            Self::Passed => "passed",
        }
    }

    fn order(self) -> u8 {
        match self {
            Self::Failed => 0,
            Self::Pending => 1,
            Self::Passed => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChecksState {
    None,
    Pending,
    Passing,
    Failing,
}

impl ChecksState {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Passing => "passing",
            Self::Failing => "failing",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CheckRun {
    pub(super) name: String,
    pub(super) outcome: CheckOutcome,
    pub(super) url: Option<String>,
    pub(super) started_at: Option<u64>,
    pub(super) completed_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChecksSummary {
    pub(super) state: ChecksState,
    pub(super) unknown: bool,
    pub(super) passed: u64,
    pub(super) failed: u64,
    pub(super) pending: u64,
    pub(super) runs: Vec<CheckRun>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrReview {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

impl PrReview {
    fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::ChangesRequested => "changes_requested",
            Self::ReviewRequired => "review_required",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrMergeable {
    Clean,
    Conflicting,
    Blocked,
    Unknown,
}

impl PrMergeable {
    fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Conflicting => "conflicting",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PrAuthor {
    pub(super) login: String,
    pub(super) bot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PullRequest {
    pub(super) provider: HostingProvider,
    pub(super) url: String,
    pub(super) owner: String,
    pub(super) repo: String,
    pub(super) number: u64,
    pub(super) title: String,
    pub(super) state: PrState,
    pub(super) head: String,
    pub(super) base: String,
    pub(super) head_oid: Option<String>,
    pub(super) checks: ChecksSummary,
    pub(super) review: Option<PrReview>,
    pub(super) mergeable: PrMergeable,
    pub(super) updated_at: u64,
    pub(super) author: Option<PrAuthor>,
    pub(super) created_at: u64,
    pub(super) merged_at: Option<u64>,
    pub(super) closed_at: Option<u64>,
    pub(super) additions: u64,
    pub(super) deletions: u64,
    pub(super) changed_files: u64,
}

impl PullRequest {
    pub(super) fn is_ready_to_merge(&self) -> bool {
        self.state == PrState::Open
            && !self.checks.unknown
            && matches!(self.checks.state, ChecksState::Passing | ChecksState::None)
            && self.mergeable == PrMergeable::Clean
            && !matches!(
                self.review,
                Some(PrReview::ReviewRequired | PrReview::ChangesRequested)
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    pub(super) fn from_str(s: &str) -> Option<Self> {
        match s {
            "squash" => Some(Self::Squash),
            "merge" => Some(Self::Merge),
            "rebase" => Some(Self::Rebase),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MergeBlocker {
    NotOpen,
    Draft,
    Conflicts,
    ChecksFailed,
    ChecksPending,
    ChecksUnknown,
    ChangesRequested,
    ReviewRequired,
    Discussions,
    Behind,
    Permission,
    Queued,
    Queue,
    Methods,
    Blocked,
    Unknown,
}

impl MergeBlocker {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::NotOpen => "notOpen",
            Self::Draft => "draft",
            Self::Conflicts => "conflicts",
            Self::ChecksFailed => "checksFailed",
            Self::ChecksPending => "checksPending",
            Self::ChecksUnknown => "checksUnknown",
            Self::ChangesRequested => "changesRequested",
            Self::ReviewRequired => "reviewRequired",
            Self::Discussions => "discussions",
            Self::Behind => "behind",
            Self::Permission => "permission",
            Self::Queued => "queued",
            Self::Queue => "queue",
            Self::Methods => "methods",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MergeOptions {
    pub(super) url: String,
    pub(super) head_oid: Option<String>,
    pub(super) base: String,
    pub(super) methods: Vec<MergeMethod>,
    pub(super) default_method: Option<MergeMethod>,
    pub(super) blocker: Option<MergeBlocker>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PrExpected {
    pub(super) head_branch: String,
    pub(super) head_oid: String,
    pub(super) base_repo: String,
    pub(super) head_repo: String,
    pub(super) head_ref: String,
}

impl PrExpected {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "headBranch": self.head_branch,
            "headOid": self.head_oid,
            "baseRepo": self.base_repo,
            "headRepo": self.head_repo,
            "headRef": self.head_ref,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrBlockReason {
    GitlabReadOnly,
    Stale,
    OperationInProgress,
    Detached,
    NotPublished,
    OutOfSync,
}

impl PrBlockReason {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::GitlabReadOnly => "gitlabReadOnly",
            Self::Stale => "stale",
            Self::OperationInProgress => "operationInProgress",
            Self::Detached => "detached",
            Self::NotPublished => "notPublished",
            Self::OutOfSync => "outOfSync",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum GhAuthStatus {
    Ready,
    SignedOut {
        invalid_token_variable: Option<&'static str>,
    },
    Transient {
        has_credentials: bool,
    },
}

/// Parses an RFC 3339 / ISO 8601 timestamp into positive Unix milliseconds.
///
/// Rejects `0001-01-01` and any timestamp at or before Unix epoch, matching `timeOf`.
pub(super) fn parse_iso8601_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let b = s.as_bytes();
    if !b.is_ascii()
        || b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
    {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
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
    let max_day = days_in_month(year, month);
    if day > max_day {
        return None;
    }

    let mut idx = 19usize;
    let mut millis: i64 = 0;
    if idx < b.len() && b[idx] == b'.' {
        idx += 1;
        let frac_start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac = &s[frac_start..idx];
        if frac.is_empty() {
            return None;
        }
        let mut mul = 100i64;
        for ch in frac.bytes().take(3) {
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

    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second.min(59)))?
        .checked_sub(offset_secs)?;
    let total_ms = secs.checked_mul(1_000)?.checked_add(millis)?;
    (total_ms > 0).then_some(total_ms as u64)
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> &'a str {
    obj.get(key).and_then(Value::as_str).unwrap_or("")
}

fn time_field(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key)
        .and_then(Value::as_str)
        .and_then(parse_iso8601_ms)
}

fn u64_count(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

fn positive_int(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    if let Some(n) = value.as_u64() {
        return (n >= 1).then_some(n);
    }
    if let Some(s) = value.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            return trimmed.parse::<u64>().ok().filter(|&n| n >= 1);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// GitHub auth status and PR mappers
// ---------------------------------------------------------------------------

fn token_variable_of(source: Option<&str>) -> Option<&'static str> {
    match source {
        Some("GH_TOKEN") => Some("GH_TOKEN"),
        Some("GITHUB_TOKEN") => Some("GITHUB_TOKEN"),
        _ => None,
    }
}

fn invalid_token_variable(
    active_ready: bool,
    active_source: Option<&str>,
    entries: &[(bool, Option<&str>)],
) -> Option<&'static str> {
    if active_ready {
        return None;
    }
    let var = token_variable_of(active_source)?;
    let has_stored_ready = entries
        .iter()
        .any(|&(ready, source)| ready && token_variable_of(source).is_none());
    has_stored_ready.then_some(var)
}

fn looks_transient_gh_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "unexpected eof",
        "connection reset",
        "connection refused",
        "broken pipe",
        "timed out",
        "i/o timeout",
        "tls handshake timeout",
        "context deadline exceeded",
        "client.timeout",
        "no such host",
        "temporary failure in name resolution",
        "network is unreachable",
        "host is unreachable",
        "no route to host",
        "dial tcp",
        "proxyconnect",
        "error connecting to",
        "econnreset",
        "econnrefused",
        "etimedout",
        "enotfound",
        "eai_again",
        "ehostunreach",
        "enetunreach",
        "http 5",
        "internal server error",
        "bad gateway",
        "service unavailable",
        "gateway timeout",
        "too many requests",
        "http 429",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn looks_genuine_gh_auth_failure(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "gh auth login",
        "no oauth token",
        "populate the gh_token",
        "failed to find host",
        "http 401",
        "401 unauthorized",
        "bad credentials",
        "requires authentication",
        "authentication failed",
        "not authenticated",
        "token is invalid",
        "token expired",
        "token revoked",
        "invalid token",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub(super) fn classify_gh_auth_json(stdout: &str) -> Option<GhAuthStatus> {
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    let hosts = parsed.get("hosts")?.as_object()?;
    let host_entry = hosts
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("github.com"))
        .map(|(_, v)| v);
    let Some(entries_val) = host_entry.and_then(Value::as_array) else {
        return Some(GhAuthStatus::SignedOut {
            invalid_token_variable: None,
        });
    };
    let entries: Vec<&Map<String, Value>> =
        entries_val.iter().filter_map(Value::as_object).collect();
    if entries.is_empty() {
        return Some(GhAuthStatus::SignedOut {
            invalid_token_variable: None,
        });
    }
    let active = entries
        .iter()
        .copied()
        .find(|e| e.get("active").and_then(Value::as_bool) == Some(true))
        .unwrap_or(entries[0]);
    let login = active
        .get("login")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let source = active
        .get("tokenSource")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let has_credentials = login.is_some() || source.is_some();
    match str_field(active, "state") {
        "success" => Some(GhAuthStatus::Ready),
        "error" => {
            let err_text = str_field(active, "error");
            if looks_transient_gh_error(err_text) {
                Some(GhAuthStatus::Transient { has_credentials })
            } else if looks_genuine_gh_auth_failure(err_text) {
                let summarized: Vec<(bool, Option<&str>)> = entries
                    .iter()
                    .map(|e| {
                        (
                            str_field(e, "state") == "success",
                            e.get("tokenSource")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty()),
                        )
                    })
                    .collect();
                Some(GhAuthStatus::SignedOut {
                    invalid_token_variable: invalid_token_variable(false, source, &summarized),
                })
            } else {
                Some(GhAuthStatus::Transient { has_credentials })
            }
        }
        _ => Some(GhAuthStatus::Transient { has_credentials }),
    }
}

pub(super) fn classify_gh_auth_plain(stdout: &str) -> GhAuthStatus {
    let mut accounts: Vec<(bool, Option<&str>, bool)> = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Logged in to ")
            .or_else(|| trimmed.find("Logged in to ").map(|i| &trimmed[i + 13..]))
        {
            let source = extract_paren_source(rest);
            accounts.push((true, source, false));
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Failed to log in to ").or_else(|| {
            trimmed
                .find("Failed to log in to ")
                .map(|i| &trimmed[i + 20..])
        }) {
            let source = extract_paren_source(rest);
            accounts.push((false, source, false));
            continue;
        }
        if trimmed.contains("Active account: true")
            && let Some(last) = accounts.last_mut()
        {
            last.2 = true;
        }
    }
    if let Some(&(ready, source, _)) = accounts.iter().find(|a| a.2) {
        if ready {
            return GhAuthStatus::Ready;
        }
        let summarized: Vec<(bool, Option<&str>)> =
            accounts.iter().map(|&(r, s, _)| (r, s)).collect();
        return GhAuthStatus::SignedOut {
            invalid_token_variable: invalid_token_variable(false, source, &summarized),
        };
    }
    if accounts.iter().any(|a| a.0) {
        return GhAuthStatus::Ready;
    }
    if looks_transient_gh_error(stdout) {
        return GhAuthStatus::Transient {
            has_credentials: !accounts.is_empty(),
        };
    }
    if looks_genuine_gh_auth_failure(stdout) {
        return GhAuthStatus::SignedOut {
            invalid_token_variable: None,
        };
    }
    // Exit 0 with non-empty plain output from `gh auth status` means signed in.
    if !stdout.trim().is_empty() {
        GhAuthStatus::Ready
    } else {
        GhAuthStatus::Transient {
            has_credentials: false,
        }
    }
}

fn extract_paren_source(rest: &str) -> Option<&str> {
    let open = rest.rfind('(')?;
    let close = rest[open + 1..].find(')')?;
    let inside = rest[open + 1..open + 1 + close].trim();
    (!inside.is_empty()).then_some(inside)
}

fn github_pr_state(obj: &Map<String, Value>) -> PrState {
    match str_field(obj, "state").to_ascii_uppercase().as_str() {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => {
            if obj.get("isDraft").and_then(Value::as_bool) == Some(true) {
                PrState::Draft
            } else {
                PrState::Open
            }
        }
    }
}

fn is_status_context(item: &Map<String, Value>) -> bool {
    str_field(item, "__typename") == "StatusContext"
        || (!item.contains_key("status") && item.contains_key("state"))
}

fn github_check_outcome(item: &Map<String, Value>) -> CheckOutcome {
    if is_status_context(item) {
        return match str_field(item, "state").to_ascii_uppercase().as_str() {
            "SUCCESS" => CheckOutcome::Passed,
            "FAILURE" | "ERROR" => CheckOutcome::Failed,
            _ => CheckOutcome::Pending,
        };
    }
    if !str_field(item, "status").eq_ignore_ascii_case("COMPLETED") {
        return CheckOutcome::Pending;
    }
    match str_field(item, "conclusion").to_ascii_uppercase().as_str() {
        "SUCCESS" | "NEUTRAL" | "SKIPPED" => CheckOutcome::Passed,
        "" => CheckOutcome::Pending,
        _ => CheckOutcome::Failed,
    }
}

fn github_check_name(item: &Map<String, Value>) -> String {
    if is_status_context(item) {
        let ctx = str_field(item, "context");
        return if ctx.is_empty() {
            "status".to_owned()
        } else {
            ctx.to_owned()
        };
    }
    let name = str_field(item, "name");
    let base = if name.is_empty() { "check" } else { name };
    let workflow = str_field(item, "workflowName");
    if !workflow.is_empty() && workflow != base {
        format!("{workflow} / {base}")
    } else {
        base.to_owned()
    }
}

fn https_url(value: Option<&Value>) -> Option<String> {
    let url = value.and_then(Value::as_str)?;
    url.starts_with("https://").then(|| url.to_owned())
}

fn summarize_github_checks(rollup: Option<&Value>) -> ChecksSummary {
    let (mut passed, mut failed, mut pending) = (0u64, 0u64, 0u64);
    let mut runs = Vec::new();
    if let Some(items) = rollup.and_then(Value::as_array) {
        for raw in items {
            let Some(item) = raw.as_object() else {
                continue;
            };
            let outcome = github_check_outcome(item);
            match outcome {
                CheckOutcome::Passed => passed += 1,
                CheckOutcome::Failed => failed += 1,
                CheckOutcome::Pending => pending += 1,
            }
            let url_key = if is_status_context(item) {
                "targetUrl"
            } else {
                "detailsUrl"
            };
            runs.push(CheckRun {
                name: github_check_name(item),
                outcome,
                url: https_url(item.get(url_key)),
                started_at: time_field(item, "startedAt").or_else(|| time_field(item, "createdAt")),
                completed_at: time_field(item, "completedAt"),
            });
        }
    }
    runs.sort_by(|a, b| {
        a.outcome
            .order()
            .cmp(&b.outcome.order())
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.name.cmp(&b.name))
    });
    let state = if failed > 0 {
        ChecksState::Failing
    } else if pending > 0 {
        ChecksState::Pending
    } else if passed > 0 {
        ChecksState::Passing
    } else {
        ChecksState::None
    };
    ChecksSummary {
        state,
        unknown: false,
        passed,
        failed,
        pending,
        runs,
    }
}

fn github_review(value: Option<&Value>) -> Option<PrReview> {
    match value
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase()
        .as_str()
    {
        "APPROVED" => Some(PrReview::Approved),
        "CHANGES_REQUESTED" => Some(PrReview::ChangesRequested),
        "REVIEW_REQUIRED" => Some(PrReview::ReviewRequired),
        _ => None,
    }
}

fn github_mergeable(value: Option<&Value>) -> PrMergeable {
    match value
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase()
        .as_str()
    {
        "CLEAN" | "HAS_HOOKS" | "UNSTABLE" => PrMergeable::Clean,
        "DIRTY" => PrMergeable::Conflicting,
        "BLOCKED" | "BEHIND" | "DRAFT" => PrMergeable::Blocked,
        _ => PrMergeable::Unknown,
    }
}

fn github_author(value: Option<&Value>) -> Option<PrAuthor> {
    let obj = value.and_then(Value::as_object)?;
    let raw_login = str_field(obj, "login");
    if raw_login.is_empty() {
        return None;
    }
    if let Some(slug) = raw_login.strip_prefix("app/")
        && !slug.is_empty()
    {
        return Some(PrAuthor {
            login: format!("{slug}[bot]"),
            bot: true,
        });
    }
    Some(PrAuthor {
        login: raw_login.to_owned(),
        bot: obj.get("is_bot").and_then(Value::as_bool) == Some(true),
    })
}

pub(super) fn map_github_pull_request(raw: &Value) -> Result<PullRequest, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    let url = str_field(obj, "url");
    let (owner, repo, number) = parse_github_pr_url(url).ok_or("request_failed")?;
    let head_oid = str_field(obj, "headRefOid");
    Ok(PullRequest {
        provider: HostingProvider::Github,
        url: url.to_owned(),
        owner,
        repo,
        number,
        title: str_field(obj, "title").to_owned(),
        state: github_pr_state(obj),
        head: str_field(obj, "headRefName").to_owned(),
        base: str_field(obj, "baseRefName").to_owned(),
        head_oid: (!head_oid.is_empty()).then(|| head_oid.to_owned()),
        checks: summarize_github_checks(obj.get("statusCheckRollup")),
        review: github_review(obj.get("reviewDecision")),
        mergeable: github_mergeable(obj.get("mergeStateStatus")),
        updated_at: time_field(obj, "updatedAt").unwrap_or(0),
        author: github_author(obj.get("author")),
        created_at: time_field(obj, "createdAt").unwrap_or(0),
        merged_at: time_field(obj, "mergedAt"),
        closed_at: time_field(obj, "closedAt"),
        additions: u64_count(obj.get("additions")),
        deletions: u64_count(obj.get("deletions")),
        changed_files: u64_count(obj.get("changedFiles")),
    })
}

/// Picks the best matching PR URL from `gh pr list --json ...` for `branch` / `head_owner`.
pub(super) fn pick_github_pr_url_from_list(
    raw: &Value,
    branch: &str,
    head_owner: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let items = raw.as_array().ok_or("request_failed")?;
    let mut best: Option<(PrState, u64, u64, String)> = None;
    for entry in items {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if str_field(obj, "headRefName") != branch {
            continue;
        }
        if let Some(expected_owner) = head_owner {
            let entry_owner = obj
                .get("headRepositoryOwner")
                .and_then(Value::as_object)
                .map(|o| str_field(o, "login"))
                .unwrap_or("");
            if !entry_owner.eq_ignore_ascii_case(expected_owner) {
                continue;
            }
        }
        let url = str_field(obj, "url");
        let Some((_, _, number)) = parse_github_pr_url(url) else {
            continue;
        };
        let state = github_pr_state(obj);
        let updated_at = time_field(obj, "updatedAt").unwrap_or(0);
        let replace = match &best {
            None => true,
            Some((b_state, b_updated, b_num, _)) => {
                (state.priority(), updated_at, number) > (b_state.priority(), *b_updated, *b_num)
            }
        };
        if replace {
            best = Some((state, updated_at, number, url.to_owned()));
        }
    }
    Ok(best.map(|(_, _, _, url)| url))
}

pub(super) fn pull_request_url_in(output: &str) -> Option<String> {
    output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| parse_github_pr_url(line).is_some())
        .map(str::to_owned)
}

// ---------------------------------------------------------------------------
// GitLab MR mappers
// ---------------------------------------------------------------------------

fn http_or_https_url(value: Option<&Value>) -> Option<String> {
    let raw = value.and_then(Value::as_str)?.trim();
    if raw.is_empty() || raw.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(raw.to_owned())
}

pub(super) fn parse_gitlab_mr_url(url: &str) -> Option<(String, String, u64)> {
    let safe = http_or_https_url(Some(&Value::String(url.to_owned())))?;
    let rest = safe
        .strip_prefix("https://")
        .or_else(|| safe.strip_prefix("http://"))?;
    let slash = rest.find('/')?;
    let path_and_more = &rest[slash..];
    let path = path_and_more.split(['?', '#']).next()?;
    let trimmed = path.trim_end_matches('/');
    let (prefix, num_str) = trimmed.rsplit_once("/merge_requests/")?;
    let project_path = prefix.strip_suffix("/-").unwrap_or(prefix);
    let project_path = project_path.strip_prefix('/')?;
    let segments: Vec<&str> = project_path.split('/').collect();
    if segments.len() < 2 || !segments.iter().all(|s| is_valid_gitlab_segment(s)) {
        return None;
    }
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = num_str.parse::<u64>().ok().filter(|&n| n >= 1)?;
    let repo = (*segments.last()?).to_owned();
    let owner = segments[..segments.len() - 1].join("/");
    Some((owner, repo, number))
}

fn referenced_gitlab_project(
    obj: &Map<String, Value>,
    parts: &(String, String, u64),
) -> (String, String) {
    let full = obj
        .get("references")
        .and_then(Value::as_object)
        .map(|r| str_field(r, "full"))
        .unwrap_or("");
    if let Some((path, num_str)) = full.rsplit_once('!')
        && num_str.parse::<u64>().ok() == Some(parts.2)
        && let Some((owner, repo)) = path.rsplit_once('/')
        && !owner.is_empty()
        && !repo.is_empty()
        && format!("/{}/{}", parts.0, parts.1).ends_with(&format!("/{owner}/{repo}"))
    {
        return (owner.to_owned(), repo.to_owned());
    }
    (parts.0.clone(), parts.1.clone())
}

pub(super) fn is_matching_mr_payload(raw: &Value, expected_iid: u64) -> bool {
    let Some(obj) = raw.as_object() else {
        return false;
    };
    let iid_val = obj.get("iid");
    let iid = positive_int(iid_val);
    if iid_val.is_some_and(|v| !v.is_null()) && iid.is_none() {
        return false;
    }
    if iid.is_some_and(|n| n != expected_iid) {
        return false;
    }
    let raw_url = str_field(obj, "web_url").trim();
    if !raw_url.is_empty() {
        return parse_gitlab_mr_url(raw_url).is_some_and(|(_, _, n)| n == expected_iid);
    }
    iid == Some(expected_iid)
}

pub(super) fn has_mr_pipeline_field(raw: &Value) -> bool {
    raw.as_object()
        .is_some_and(|obj| obj.contains_key("head_pipeline") || obj.contains_key("pipeline"))
}

pub(super) fn merge_mr_payloads(list_item: &Value, view_item: &Value) -> Value {
    let mut merged = list_item.as_object().cloned().unwrap_or_default();
    if has_mr_pipeline_field(view_item) {
        merged.remove("head_pipeline");
        merged.remove("pipeline");
    }
    if let Some(view_obj) = view_item.as_object() {
        for (k, v) in view_obj {
            merged.insert(k.clone(), v.clone());
        }
    }
    Value::Object(merged)
}

fn gitlab_mr_state(obj: &Map<String, Value>, title: &str) -> PrState {
    match str_field(obj, "state").to_ascii_lowercase().as_str() {
        "merged" => PrState::Merged,
        "closed" => PrState::Closed,
        _ => {
            if let Some(draft) = obj.get("draft").and_then(Value::as_bool) {
                return if draft { PrState::Draft } else { PrState::Open };
            }
            if let Some(wip) = obj.get("work_in_progress").and_then(Value::as_bool) {
                return if wip { PrState::Draft } else { PrState::Open };
            }
            let lower = title.to_ascii_lowercase();
            let draft_prefix = lower.starts_with("draft:")
                || lower.starts_with("[draft]")
                || lower.starts_with("wip:")
                || lower.starts_with("[wip]");
            if draft_prefix {
                PrState::Draft
            } else {
                PrState::Open
            }
        }
    }
}

fn empty_checks(unknown: bool) -> ChecksSummary {
    ChecksSummary {
        state: ChecksState::None,
        unknown,
        passed: 0,
        failed: 0,
        pending: 0,
        runs: Vec::new(),
    }
}

fn pending_pipeline_checks(pipeline: Option<&Map<String, Value>>) -> ChecksSummary {
    let run = CheckRun {
        name: "Pipeline".to_owned(),
        outcome: CheckOutcome::Pending,
        url: pipeline.and_then(|p| http_or_https_url(p.get("web_url"))),
        started_at: pipeline
            .and_then(|p| time_field(p, "started_at").or_else(|| time_field(p, "created_at"))),
        completed_at: pipeline.and_then(|p| time_field(p, "finished_at")),
    };
    ChecksSummary {
        state: ChecksState::Pending,
        unknown: false,
        passed: 0,
        failed: 0,
        pending: 1,
        runs: vec![run],
    }
}

fn pick_pipeline_payload(obj: &Map<String, Value>) -> Option<&Map<String, Value>> {
    let head = obj.get("head_pipeline").and_then(Value::as_object);
    let legacy = obj.get("pipeline").and_then(Value::as_object);
    if let Some(h) = head
        && !str_field(h, "status").trim().is_empty()
    {
        return Some(h);
    }
    if let Some(l) = legacy
        && !str_field(l, "status").trim().is_empty()
    {
        return Some(l);
    }
    head.or(legacy)
}

fn summarize_gitlab_checks(
    obj: &Map<String, Value>,
    state: PrState,
    pipeline_confirmed: bool,
) -> ChecksSummary {
    let live = state.is_live();
    let detailed = str_field(obj, "detailed_merge_status")
        .trim()
        .to_ascii_lowercase();
    if let Some(pipeline) = pick_pipeline_payload(obj) {
        let status = str_field(pipeline, "status").trim().to_ascii_lowercase();
        let outcome = match status.as_str() {
            "success" => Some(CheckOutcome::Passed),
            "failed" | "canceled" | "cancelled" => Some(CheckOutcome::Failed),
            "running"
            | "pending"
            | "created"
            | "waiting_for_resource"
            | "waiting_for_callback"
            | "preparing"
            | "scheduled"
            | "canceling"
            | "cancelling" => Some(CheckOutcome::Pending),
            "skipped" | "manual" => {
                return if detailed == "ci_still_running" {
                    pending_pipeline_checks(Some(pipeline))
                } else {
                    empty_checks(false)
                };
            }
            _ => None,
        };
        let Some(outcome) = outcome else {
            return if detailed == "ci_still_running" {
                pending_pipeline_checks(Some(pipeline))
            } else {
                empty_checks(live)
            };
        };
        let run = CheckRun {
            name: "Pipeline".to_owned(),
            outcome,
            url: http_or_https_url(pipeline.get("web_url")),
            started_at: time_field(pipeline, "started_at")
                .or_else(|| time_field(pipeline, "created_at")),
            completed_at: time_field(pipeline, "finished_at"),
        };
        return ChecksSummary {
            state: match outcome {
                CheckOutcome::Failed => ChecksState::Failing,
                CheckOutcome::Pending => ChecksState::Pending,
                CheckOutcome::Passed => ChecksState::Passing,
            },
            unknown: false,
            passed: u64::from(outcome == CheckOutcome::Passed),
            failed: u64::from(outcome == CheckOutcome::Failed),
            pending: u64::from(outcome == CheckOutcome::Pending),
            runs: vec![run],
        };
    }
    if detailed == "ci_still_running" {
        return pending_pipeline_checks(None);
    }
    if !pipeline_confirmed || (!obj.contains_key("head_pipeline") && !obj.contains_key("pipeline"))
    {
        return empty_checks(live);
    }
    empty_checks(false)
}

fn gitlab_review(obj: &Map<String, Value>) -> Option<PrReview> {
    match str_field(obj, "detailed_merge_status")
        .to_ascii_lowercase()
        .as_str()
    {
        "requested_changes" => Some(PrReview::ChangesRequested),
        "not_approved" => Some(PrReview::ReviewRequired),
        _ => None,
    }
}

fn gitlab_mergeable(obj: &Map<String, Value>, checks_unknown: bool) -> PrMergeable {
    if obj.get("has_conflicts").and_then(Value::as_bool) == Some(true) {
        return PrMergeable::Conflicting;
    }
    let is_draft = obj.get("draft").and_then(Value::as_bool) == Some(true)
        || obj.get("work_in_progress").and_then(Value::as_bool) == Some(true);
    let detailed = str_field(obj, "detailed_merge_status")
        .trim()
        .to_ascii_lowercase();
    if !detailed.is_empty() {
        return match detailed.as_str() {
            "conflict" => PrMergeable::Conflicting,
            "mergeable" => {
                if is_draft {
                    PrMergeable::Blocked
                } else if checks_unknown {
                    PrMergeable::Unknown
                } else {
                    PrMergeable::Clean
                }
            }
            "checking" | "unchecked" | "preparing" | "merge_status_checking" => {
                PrMergeable::Unknown
            }
            "draft_status"
            | "not_approved"
            | "ci_must_pass"
            | "ci_still_running"
            | "discussions_not_resolved"
            | "blocked_status"
            | "broken_status"
            | "need_rebase"
            | "requested_changes"
            | "not_open"
            | "policies_denied"
            | "jira_association_missing"
            | "commits_status"
            | "approvals_syncing"
            | "external_status_checks"
            | "status_checks_must_pass"
            | "title_regex"
            | "locked_paths"
            | "locked_lfs_files"
            | "merge_time"
            | "security_policy_violations"
            | "merge_request_blocked" => PrMergeable::Blocked,
            _ => PrMergeable::Unknown,
        };
    }
    match str_field(obj, "merge_status").to_ascii_lowercase().as_str() {
        "cannot_be_merged" => PrMergeable::Conflicting,
        "can_be_merged" => {
            if is_draft {
                PrMergeable::Blocked
            } else if checks_unknown {
                PrMergeable::Unknown
            } else {
                PrMergeable::Clean
            }
        }
        _ => PrMergeable::Unknown,
    }
}

fn gitlab_author(value: Option<&Value>) -> Option<PrAuthor> {
    let obj = value.and_then(Value::as_object)?;
    let login = str_field(obj, "username");
    let login = if login.is_empty() {
        str_field(obj, "login")
    } else {
        login
    };
    if login.is_empty() {
        return None;
    }
    Some(PrAuthor {
        login: login.to_owned(),
        bot: obj.get("bot").and_then(Value::as_bool) == Some(true),
    })
}

fn parse_changes_count(value: Option<&Value>) -> u64 {
    let Some(value) = value else {
        return 0;
    };
    if let Some(n) = value.as_u64() {
        return n;
    }
    if let Some(s) = value.as_str() {
        let digits: String = s
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return digits.parse::<u64>().unwrap_or(0);
        }
    }
    0
}

pub(super) fn map_gitlab_merge_request(
    raw: &Value,
    remote: Option<&GitLabRepo>,
    pipeline_confirmed: bool,
) -> Result<PullRequest, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    let url = str_field(obj, "web_url").trim();
    let parts = parse_gitlab_mr_url(url).ok_or("request_failed")?;
    let (owner, repo) = referenced_gitlab_project(obj, &parts);
    let iid = positive_int(obj.get("iid")).unwrap_or(parts.2);
    let title = str_field(obj, "title");
    let state = gitlab_mr_state(obj, title);
    let sha = str_field(obj, "sha");
    let head_oid = if !sha.is_empty() {
        Some(sha.to_owned())
    } else {
        let diff_head = obj
            .get("diff_refs")
            .and_then(Value::as_object)
            .map(|d| str_field(d, "head_sha"))
            .unwrap_or("");
        (!diff_head.is_empty()).then(|| diff_head.to_owned())
    };
    let checks = summarize_gitlab_checks(obj, state, pipeline_confirmed);
    let checks_unknown = checks.unknown;
    Ok(PullRequest {
        provider: HostingProvider::Gitlab,
        url: url.to_owned(),
        owner: if !owner.is_empty() {
            owner
        } else {
            remote.map(|r| r.namespace.clone()).unwrap_or_default()
        },
        repo: if !repo.is_empty() {
            repo
        } else {
            remote.map(|r| r.repo.clone()).unwrap_or_default()
        },
        number: iid,
        title: title.to_owned(),
        state,
        head: str_field(obj, "source_branch").to_owned(),
        base: str_field(obj, "target_branch").to_owned(),
        head_oid,
        checks,
        review: gitlab_review(obj),
        mergeable: gitlab_mergeable(obj, checks_unknown),
        updated_at: time_field(obj, "updated_at").unwrap_or(0),
        author: gitlab_author(obj.get("author")),
        created_at: time_field(obj, "created_at").unwrap_or(0),
        merged_at: time_field(obj, "merged_at"),
        closed_at: time_field(obj, "closed_at"),
        additions: 0,
        deletions: 0,
        changed_files: parse_changes_count(obj.get("changes_count")),
    })
}

pub(super) fn pick_gitlab_mr_entry<'a>(
    raw: &'a Value,
    branch: &str,
    remote: &GitLabRepo,
    cross_project: Option<bool>,
) -> Result<Option<(&'a Value, PullRequest)>, &'static str> {
    let items = raw.as_array().ok_or("request_failed")?;
    let mut best: Option<(&'a Value, PullRequest)> = None;
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let src = str_field(obj, "source_branch");
        if !src.is_empty() && src != branch {
            continue;
        }
        if let Some(expected_cross) = cross_project
            && let (Some(src_id), Some(tgt_id)) = (
                obj.get("source_project_id").and_then(Value::as_i64),
                obj.get("target_project_id").and_then(Value::as_i64),
            )
            && (src_id != tgt_id) != expected_cross
        {
            continue;
        }
        let Ok(candidate) = map_gitlab_merge_request(item, Some(remote), false) else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some((_, best_mr)) => {
                (
                    candidate.state.priority(),
                    candidate.updated_at,
                    candidate.number,
                ) > (best_mr.state.priority(), best_mr.updated_at, best_mr.number)
            }
        };
        if replace {
            best = Some((item, candidate));
        }
    }
    Ok(best)
}

// ---------------------------------------------------------------------------
// Canonical URLs and pane wire projections
// ---------------------------------------------------------------------------

pub(super) fn canonical_pr_url(
    pr: &PullRequest,
    remote: &RemoteProvider,
    redact: &dyn Fn(&str) -> String,
) -> Option<String> {
    if pr.number == 0 {
        return None;
    }
    match pr.provider {
        HostingProvider::Gitlab => {
            let RemoteProvider::Gitlab(gl) = remote else {
                return None;
            };
            if !is_valid_gitlab_origin(&gl.web_origin) || !is_valid_gitlab_path(&gl.full_path) {
                return None;
            }
            let url = format!(
                "{}/{}/-/merge_requests/{}",
                gl.web_origin, gl.full_path, pr.number
            );
            if url
                .bytes()
                .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'@' | b'?' | b'#'))
            {
                return None;
            }
            (redact(&url) == url).then_some(url)
        }
        HostingProvider::Github => {
            if !is_safe_slug(&pr.owner) || !is_safe_slug(&pr.repo) {
                return None;
            }
            let url = format!(
                "https://github.com/{}/{}/pull/{}",
                pr.owner, pr.repo, pr.number
            );
            parse_github_pr_url(&url)?;
            (redact(&url) == url).then_some(url)
        }
    }
}

pub(super) fn pull_request_for_pane(
    pr: &PullRequest,
    remote: &RemoteProvider,
    is_oid: &dyn Fn(&str) -> bool,
    redact: &dyn Fn(&str) -> String,
) -> Value {
    let done = pr.state.is_done();
    let head_oid = pr
        .head_oid
        .as_deref()
        .filter(|oid| is_oid(oid))
        .map(str::to_owned);
    let repo_web_url = remote.canonical_web_url(redact);
    let checks = if done {
        json!({
            "state": "none",
            "unknown": false,
            "passed": 0,
            "failed": 0,
            "pending": 0,
            "runs": [],
        })
    } else {
        let runs: Vec<Value> = pr
            .checks
            .runs
            .iter()
            .take(MAX_PR_RUNS)
            .map(|run| {
                json!({
                    "name": redact(&run.name),
                    "outcome": run.outcome.as_str(),
                    "startedAt": run.started_at,
                    "completedAt": run.completed_at,
                    "canonicalUrl": canonical_check_run_url(
                        run.url.as_deref(),
                        repo_web_url.as_deref(),
                        redact,
                    ),
                })
            })
            .collect();
        json!({
            "state": pr.checks.state.as_str(),
            "unknown": pr.checks.unknown,
            "passed": pr.checks.passed,
            "failed": pr.checks.failed,
            "pending": pr.checks.pending,
            "runs": runs,
        })
    };
    json!({
        "kind": "pr",
        "provider": pr.provider.as_str(),
        "number": pr.number,
        "title": redact(&pr.title),
        "state": pr.state.as_str(),
        "head": redact(&pr.head),
        "base": redact(&pr.base),
        "headOid": head_oid,
        "author": pr.author.as_ref().map(|a| redact(&a.login)),
        "authorBot": pr.author.as_ref().is_some_and(|a| a.bot),
        "review": if done { None } else { pr.review.map(PrReview::as_str) },
        "mergeable": pr.mergeable.as_str(),
        "additions": pr.additions,
        "deletions": pr.deletions,
        "changedFiles": pr.changed_files,
        "canonicalUrl": canonical_pr_url(pr, remote, redact),
        "createdAt": pr.created_at,
        "updatedAt": pr.updated_at,
        "mergedAt": pr.merged_at,
        "closedAt": pr.closed_at,
        "checks": checks,
    })
}

pub(super) fn collect_base_choices(
    status: &Value,
    branch_list: &Value,
    redact: &dyn Fn(&str) -> String,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut choices = Vec::new();
    let mut add = |candidate: Option<&str>| {
        let Some(c) = candidate else { return };
        if c.is_empty() || choices.len() >= MAX_BASE_CHOICES || seen.contains(c) {
            return;
        }
        if !is_valid_tag_name(c) || redact(c) != c {
            return;
        }
        seen.insert(c.to_owned());
        choices.push(c.to_owned());
    };
    add(status.get("defaultBranch").and_then(Value::as_str));
    let branches = branch_list
        .get("branches")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    for item in branches {
        if item.get("remote").and_then(Value::as_bool) == Some(false) {
            add(item.get("name").and_then(Value::as_str));
        }
    }
    let remote_prefix = status
        .get("remote")
        .and_then(|r| r.get("name"))
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
        .map(|n| format!("{n}/"));
    if let Some(prefix) = remote_prefix.as_deref() {
        for item in branches {
            if item.get("remote").and_then(Value::as_bool) == Some(true)
                && let Some(name) = item.get("name").and_then(Value::as_str)
                && let Some(stripped) = name.strip_prefix(prefix)
            {
                add(Some(stripped));
            }
        }
    }
    choices
}

pub(super) fn expected_from_status(
    status: &Value,
    remote_gh: &GithubRepo,
    push_info: &PushTargetInfo,
    is_oid: &dyn Fn(&str) -> bool,
    redact: &dyn Fn(&str) -> String,
) -> Option<PrExpected> {
    if status.get("detached").and_then(Value::as_bool) != Some(false) {
        return None;
    }
    let head_branch = status.get("branch").and_then(Value::as_str)?;
    let head_oid = status.get("oid").and_then(Value::as_str)?;
    if head_branch.is_empty() || !is_oid(head_oid) {
        return None;
    }
    let PushTargetInfo::Remote {
        branch: head_ref,
        github: Some(push_gh),
        ..
    } = push_info
    else {
        return None;
    };
    if !is_valid_tag_name(head_branch)
        || !is_valid_tag_name(head_ref)
        || redact(head_branch) != head_branch
        || redact(head_ref) != *head_ref
        || redact(&push_gh.owner) != push_gh.owner
        || redact(&push_gh.repo) != push_gh.repo
    {
        return None;
    }
    Some(PrExpected {
        head_branch: head_branch.to_owned(),
        head_oid: head_oid.to_owned(),
        base_repo: remote_gh.slug(),
        head_repo: push_gh.slug(),
        head_ref: head_ref.clone(),
    })
}

pub(super) fn is_cross_repo_fork_push(remote: &RemoteProvider, push_info: &PushTargetInfo) -> bool {
    let PushTargetInfo::Remote { github, gitlab, .. } = push_info else {
        return false;
    };
    match remote {
        RemoteProvider::Github(base_gh) => github.as_ref().is_some_and(|p| !p.same(base_gh)),
        RemoteProvider::Gitlab(base_gl) => gitlab.as_ref().is_some_and(|p| !p.same(base_gl)),
    }
}

pub(super) fn is_same_pr_branch(
    remote: &RemoteProvider,
    push_info: &PushTargetInfo,
    base: &str,
    head_branch: &str,
) -> bool {
    let trimmed_base = base.trim();
    let trimmed_head = head_branch.trim();
    if trimmed_base.is_empty() || trimmed_head.is_empty() {
        return false;
    }
    if is_cross_repo_fork_push(remote, push_info) {
        return false;
    }
    trimmed_base == trimmed_head
}

pub(super) fn needs_push_before_create_pr(status: &Value, push_info: &PushTargetInfo) -> bool {
    let PushTargetInfo::Remote {
        set_upstream,
        github: Some(_),
        ..
    } = push_info
    else {
        return false;
    };
    if *set_upstream {
        return true;
    }
    let Some(upstream) = status.get("upstream").and_then(Value::as_object) else {
        return true;
    };
    let ahead = upstream.get("ahead").and_then(Value::as_u64).unwrap_or(0);
    let behind = upstream.get("behind").and_then(Value::as_u64).unwrap_or(0);
    ahead > 0 && behind == 0
}

pub(super) fn create_block_reason(
    status: &Value,
    remote: &RemoteProvider,
    push_info: &PushTargetInfo,
    is_oid: &dyn Fn(&str) -> bool,
) -> Option<PrBlockReason> {
    if !matches!(remote, RemoteProvider::Github(_)) {
        return Some(PrBlockReason::GitlabReadOnly);
    }
    if status.get("kind").and_then(Value::as_str) == Some("stale") {
        return Some(PrBlockReason::Stale);
    }
    let has_op = status.get("operation").is_some_and(|v| !v.is_null());
    let conflicts = status.get("conflicts").and_then(Value::as_u64).unwrap_or(0);
    if has_op || conflicts > 0 {
        return Some(PrBlockReason::OperationInProgress);
    }
    let detached = status.get("detached").and_then(Value::as_bool) != Some(false);
    let branch_ok = status
        .get("branch")
        .and_then(Value::as_str)
        .is_some_and(|b| !b.is_empty());
    let oid_ok = status
        .get("oid")
        .and_then(Value::as_str)
        .is_some_and(is_oid);
    if detached || !branch_ok || !oid_ok {
        return Some(PrBlockReason::Detached);
    }
    if !matches!(
        push_info,
        PushTargetInfo::Remote {
            github: Some(_),
            ..
        }
    ) {
        return Some(PrBlockReason::NotPublished);
    }
    let behind = status
        .get("upstream")
        .and_then(|u| u.get("behind"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if behind > 0 {
        return Some(PrBlockReason::OutOfSync);
    }
    None
}

pub(super) fn suggest_pr_branch_name(status: &Value, existing_branches: &[&str]) -> String {
    let mut taken: HashSet<&str> = existing_branches.iter().copied().collect();
    if let Some(def) = status.get("defaultBranch").and_then(Value::as_str) {
        taken.insert(def);
    }

    let mut prefix = "feat";
    let mut slug = String::new();
    let subject = status
        .get("commits")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("subject"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !subject.is_empty() {
        let (parsed_prefix, rest) = strip_conventional_prefix(subject);
        if let Some(p) = parsed_prefix {
            prefix = p;
        }
        let mut last_dash = true;
        for ch in rest.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                last_dash = false;
            } else if !last_dash {
                slug.push('-');
                last_dash = true;
            }
            if slug.len() >= 36 {
                break;
            }
        }
        let trimmed = slug.trim_matches('-').to_owned();
        slug = trimmed;
    }

    let base_candidate = if slug.len() >= 3 {
        format!("{prefix}/{slug}")
    } else {
        "feat/changes".to_owned()
    };
    let safe_base = if is_valid_branch_name(&base_candidate) {
        base_candidate
    } else {
        "feat/changes".to_owned()
    };
    if !taken.contains(safe_base.as_str()) {
        return safe_base;
    }
    for suffix in 2..1_000 {
        let candidate = format!("{safe_base}-{suffix}");
        if !taken.contains(candidate.as_str()) && is_valid_branch_name(&candidate) {
            return candidate;
        }
    }
    format!("{safe_base}-pr")
}

fn strip_conventional_prefix(subject: &str) -> (Option<&'static str>, &str) {
    const KINDS: [&str; 10] = [
        "feat", "fix", "docs", "refactor", "chore", "test", "perf", "style", "build", "ci",
    ];
    for kind in KINDS {
        if subject.len() > kind.len()
            && subject.is_char_boundary(kind.len())
            && subject[..kind.len()].eq_ignore_ascii_case(kind)
        {
            let mut rest = &subject[kind.len()..];
            if let Some(after_open) = rest.strip_prefix('(') {
                let Some(close) = after_open.find(')') else {
                    continue;
                };
                rest = &after_open[close + 1..];
            }
            if let Some(after_bang) = rest.strip_prefix('!') {
                rest = after_bang;
            }
            if let Some(after_colon) = rest.strip_prefix(':') {
                return (Some(kind), after_colon.trim_start());
            }
        }
    }
    (None, subject)
}
