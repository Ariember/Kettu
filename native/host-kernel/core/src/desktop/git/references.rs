//! Native desktop GitHub reference search and avatar fetching (`searchReferences`, `avatarUrl`,
//! `commitAvatar`).
//!
//! Mirrors `native/desktop/preview/live-git.ts`, `native/desktop/preview/live-git-pr.ts`,
//! `src/agent-host/git/gh.ts`, `src/agent-host/git/github.ts`, `src/agent-host/git/reference-store.ts`,
//! and `src/host-services/avatars.ts`.

mod avatar;

use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::Path;
use std::time::Instant;

use avatar::AvatarStore;

const MAX_REF_QUERY_CHARS: usize = 120;
const REFERENCE_QUERY_MAX: usize = 100;
const MAX_REF_REPOS: usize = 6;
const MAX_REF_ITEMS: usize = 50;
const MAX_REPO_REF_ITEMS: usize = 60;
const MAX_REF_TITLE_CHARS: usize = 300;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const REF_RECENT_CACHE_MS: u64 = 60_000;
const REF_SEARCH_CACHE_MS: u64 = 5 * 60_000;
const REF_FAILURE_CACHE_MS: u64 = 10_000;
const REF_SEARCH_CACHE_SIZE: usize = 100;

const RECENT_REFERENCES_QUERY: &str = "query($owner: String!, $repo: String!) { \
repository(owner: $owner, name: $repo) { \
issues(first: 25, orderBy: {field: UPDATED_AT, direction: DESC}) { \
nodes { __typename number title url state stateReason updatedAt } } \
pullRequests(first: 25, orderBy: {field: UPDATED_AT, direction: DESC}) { \
nodes { __typename number title url state isDraft updatedAt } } } }";

const SEARCH_TEXT_REFERENCES_QUERY: &str = "query($searchQuery: String!) { \
search(query: $searchQuery, type: ISSUE, first: 25) { \
nodes { __typename \
... on Issue { number title url state stateReason updatedAt } \
... on PullRequest { number title url state isDraft updatedAt } } } }";

const SEARCH_NUMBER_REFERENCES_QUERY: &str = "query($owner: String!, $repo: String!, $number: Int!, $searchQuery: String!) { \
repository(owner: $owner, name: $repo) { \
issueOrPullRequest(number: $number) { __typename \
... on Issue { number title url state stateReason updatedAt } \
... on PullRequest { number title url state isDraft updatedAt } } } \
search(query: $searchQuery, type: ISSUE, first: 20) { \
nodes { __typename \
... on Issue { number title url state stateReason updatedAt } \
... on PullRequest { number title url state isDraft updatedAt } } } }";

/// Simple bounded LRU cache preserving insertion/access order without extra dependencies.
pub(super) struct LruCache<K, V> {
    entries: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K, V> Default for LruCache<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<K: Eq + Hash + Clone, V> LruCache<K, V> {
    pub(super) fn get(&mut self, key: &K) -> Option<&V> {
        if self.entries.contains_key(key) {
            self.order.retain(|existing| existing != key);
            self.order.push_back(key.clone());
            self.entries.get(key)
        } else {
            None
        }
    }

    pub(super) fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    pub(super) fn insert(&mut self, key: K, value: V, max_entries: usize) {
        if max_entries == 0 {
            return;
        }
        self.order.retain(|existing| existing != &key);
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
        while self.entries.len() > max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    pub(super) fn remove(&mut self, key: &K) -> Option<V> {
        let removed = self.entries.remove(key);
        if removed.is_some() {
            self.order.retain(|existing| existing != key);
        }
        removed
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GitHubRepo {
    owner: String,
    repo: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReferenceItem {
    kind: &'static str,
    owner: String,
    repo: String,
    number: u64,
    title: String,
    url: String,
    state: &'static str,
    updated_at: u64,
}

impl ReferenceItem {
    fn to_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "owner": self.owner,
            "repo": self.repo,
            "number": self.number,
            "title": self.title,
            "url": self.url,
            "state": self.state,
            "updatedAt": self.updated_at,
        })
    }
}

#[derive(Clone, Debug)]
enum RepoSearchOutcome {
    Ok(Vec<ReferenceItem>),
    Unavailable(&'static str),
}

#[derive(Clone, Debug)]
struct CachedSearch {
    at_ms: u64,
    outcome: RepoSearchOutcome,
}

#[derive(Default)]
pub(super) struct References {
    clock: Option<Instant>,
    search_cache: LruCache<String, CachedSearch>,
    avatars: AvatarStore,
}

impl References {
    fn now_ms(&mut self) -> u64 {
        let origin = *self.clock.get_or_insert_with(Instant::now);
        u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    pub(super) fn search(
        &mut self,
        root: &Path,
        data: &Value,
        authorized: &[Value],
    ) -> Result<Value, &'static str> {
        let now_ms = self.now_ms();
        self.search_with(
            root,
            data,
            authorized,
            now_ms,
            super::HOST,
            &mut |dir, tool, args, input| super::command::forge(dir, tool, args, input),
            &super::redact,
        )
    }

    pub(super) fn avatar(
        &mut self,
        root: &Path,
        data: &Value,
        avatars: Option<&HashMap<String, String>>,
    ) -> Result<Value, &'static str> {
        let now_ms = self.now_ms();
        self.avatar_with(
            root,
            data,
            avatars,
            now_ms,
            super::HOST,
            &mut |dir, tool, args, input| super::command::forge(dir, tool, args, input),
            &mut |dir, url| super::command::avatar(dir, url),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn search_with<F, R>(
        &mut self,
        root: &Path,
        data: &Value,
        authorized: &[Value],
        now_ms: u64,
        host_code: &'static str,
        forge: &mut F,
        redact: &R,
    ) -> Result<Value, &'static str>
    where
        F: FnMut(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
        R: Fn(&str) -> String,
    {
        let parsed_req = validate_search_request(data, redact)?;
        let repos = sanitize_and_dedupe_authorized(authorized, redact);

        let targets: Vec<GitHubRepo> = if let Some((owner, repo)) = parsed_req.explicit_repo {
            let Some(matched) = repos
                .into_iter()
                .find(|r| r.owner.eq_ignore_ascii_case(owner) && r.repo.eq_ignore_ascii_case(repo))
            else {
                return Err("operation_restricted");
            };
            vec![matched]
        } else {
            if repos.is_empty() {
                return Ok(json!({
                    "kind": "ok",
                    "items": [],
                    "partialFailure": false,
                }));
            }
            repos.into_iter().take(MAX_REF_REPOS).collect()
        };

        let trimmed = parsed_req.query.trim();
        let normalized = truncate_utf16(trimmed, REFERENCE_QUERY_MAX);
        let mut merged: Vec<ReferenceItem> = Vec::new();
        let mut seen_urls: HashSet<String> = HashSet::new();
        let mut ok_count = 0usize;
        let mut first_unavailable: Option<&'static str> = None;

        for target in &targets {
            let outcome =
                self.search_one_repo(root, target, normalized, now_ms, host_code, forge, redact)?;
            match outcome {
                RepoSearchOutcome::Ok(items) => {
                    ok_count += 1;
                    for item in items {
                        if seen_urls.insert(item.url.clone()) {
                            merged.push(item);
                        }
                    }
                }
                RepoSearchOutcome::Unavailable(reason) => {
                    if first_unavailable.is_none() {
                        first_unavailable = Some(reason);
                    }
                }
            }
        }

        if ok_count == 0
            && let Some(reason) = first_unavailable
        {
            return Ok(json!({
                "kind": "unavailable",
                "reason": reason,
            }));
        }

        merged.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.number.cmp(&a.number))
        });
        let items: Vec<Value> = merged
            .into_iter()
            .take(MAX_REF_ITEMS)
            .map(|item| item.to_json())
            .collect();
        let partial_failure = ok_count > 0 && ok_count < targets.len();
        Ok(json!({
            "kind": "ok",
            "items": items,
            "partialFailure": partial_failure,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn search_one_repo<F, R>(
        &mut self,
        root: &Path,
        target: &GitHubRepo,
        normalized_query: &str,
        now_ms: u64,
        host_code: &'static str,
        forge: &mut F,
        redact: &R,
    ) -> Result<RepoSearchOutcome, &'static str>
    where
        F: FnMut(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
        R: Fn(&str) -> String,
    {
        let cache_key = format!(
            "{}/{}\0{}",
            target.owner.to_ascii_lowercase(),
            target.repo.to_ascii_lowercase(),
            normalized_query.to_ascii_lowercase()
        );
        if let Some(cached) = self.search_cache.peek(&cache_key) {
            let ttl = match cached.outcome {
                RepoSearchOutcome::Ok(_) if normalized_query.is_empty() => REF_RECENT_CACHE_MS,
                RepoSearchOutcome::Ok(_) => REF_SEARCH_CACHE_MS,
                RepoSearchOutcome::Unavailable(_) => REF_FAILURE_CACHE_MS,
            };
            if now_ms.saturating_sub(cached.at_ms) < ttl {
                let outcome = cached.outcome.clone();
                let _ = self.search_cache.get(&cache_key);
                return Ok(outcome);
            }
        }

        let outcome =
            query_github_references(root, target, normalized_query, host_code, forge, redact)?;
        self.search_cache.insert(
            cache_key,
            CachedSearch {
                at_ms: now_ms,
                outcome: outcome.clone(),
            },
            REF_SEARCH_CACHE_SIZE,
        );
        Ok(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn avatar_with<F, A>(
        &mut self,
        root: &Path,
        data: &Value,
        avatars: Option<&HashMap<String, String>>,
        now_ms: u64,
        host_code: &'static str,
        forge: &mut F,
        fetch_avatar: &mut A,
    ) -> Result<Value, &'static str>
    where
        F: FnMut(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
        A: FnMut(&Path, &str) -> Result<Vec<u8>, &'static str>,
    {
        match data.get("action").and_then(Value::as_str) {
            Some("avatarUrl") => {
                self.avatars
                    .handle_avatar_url(root, data, now_ms, host_code, forge, fetch_avatar)
            }
            Some("commitAvatar") => self.avatars.handle_commit_avatar(
                root,
                data,
                avatars,
                now_ms,
                host_code,
                fetch_avatar,
            ),
            _ => Err("invalid_request"),
        }
    }
}

struct SearchRequest<'a> {
    query: &'a str,
    explicit_repo: Option<(&'a str, &'a str)>,
}

fn validate_search_request<'a, R>(
    data: &'a Value,
    redact: &R,
) -> Result<SearchRequest<'a>, &'static str>
where
    R: Fn(&str) -> String,
{
    let obj = data.as_object().ok_or("invalid_request")?;
    if obj.get("action").and_then(Value::as_str) != Some("searchReferences")
        || obj.get("project").and_then(Value::as_str).is_none()
        || !obj.contains_key("query")
    {
        return Err("invalid_request");
    }
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "action" | "project" | "query" | "owner" | "repo" | "version" | "handle"
        ) {
            return Err("invalid_request");
        }
    }

    let query = obj
        .get("query")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if utf16_len(query) > MAX_REF_QUERY_CHARS || query.contains('\0') || redact(query) != query {
        return Err("invalid_request");
    }

    let explicit_repo = if obj.contains_key("owner") || obj.contains_key("repo") {
        let owner = obj
            .get("owner")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        let repo = obj
            .get("repo")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if !is_github_login(owner) || !is_repository_name(repo) {
            return Err("invalid_request");
        }
        Some((owner, repo))
    } else {
        None
    };

    if let Some(handle_val) = obj.get("handle")
        && !handle_val.is_null()
    {
        let handle = handle_val.as_str().ok_or("invalid_request")?;
        if !is_valid_repo_handle(handle) {
            return Err("invalid_request");
        }
    }

    Ok(SearchRequest {
        query,
        explicit_repo,
    })
}

fn sanitize_and_dedupe_authorized<R>(authorized: &[Value], redact: &R) -> Vec<GitHubRepo>
where
    R: Fn(&str) -> String,
{
    let mut repos = Vec::new();
    let mut seen = HashSet::new();
    for entry in authorized {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(owner) = obj.get("owner").and_then(Value::as_str) else {
            continue;
        };
        let Some(repo) = obj.get("repo").and_then(Value::as_str) else {
            continue;
        };
        if !is_github_login(owner)
            || !is_repository_name(repo)
            || redact(owner) != owner
            || redact(repo) != repo
        {
            continue;
        }
        let key = format!(
            "{}/{}",
            owner.to_ascii_lowercase(),
            repo.to_ascii_lowercase()
        );
        if seen.insert(key) {
            repos.push(GitHubRepo {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
            });
        }
    }
    repos
}

enum SearchQueryPlan {
    Recent(Vec<String>),
    Text(Vec<String>),
    Number {
        exact_and_search: Vec<String>,
        text_fallback: Vec<String>,
    },
}

fn build_search_query_plan(owner: &str, repo: &str, normalized_query: &str) -> SearchQueryPlan {
    let recent = || {
        vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "--hostname".to_owned(),
            "github.com".to_owned(),
            "-f".to_owned(),
            format!("query={RECENT_REFERENCES_QUERY}"),
            "-f".to_owned(),
            format!("owner={owner}"),
            "-f".to_owned(),
            format!("repo={repo}"),
        ]
    };

    if normalized_query.is_empty() {
        return SearchQueryPlan::Recent(recent());
    }
    let sanitized = sanitize_reference_search_terms(normalized_query);
    if sanitized.is_empty() {
        return SearchQueryPlan::Recent(recent());
    }
    let search_query = format!("repo:{owner}/{repo} {sanitized} in:title");
    let text_args = vec![
        "api".to_owned(),
        "graphql".to_owned(),
        "--hostname".to_owned(),
        "github.com".to_owned(),
        "-f".to_owned(),
        format!("query={SEARCH_TEXT_REFERENCES_QUERY}"),
        "-f".to_owned(),
        format!("searchQuery={search_query}"),
    ];
    if let Some(number) = parse_positive_reference_number(normalized_query) {
        let exact_and_search = vec![
            "api".to_owned(),
            "graphql".to_owned(),
            "--hostname".to_owned(),
            "github.com".to_owned(),
            "-f".to_owned(),
            format!("query={SEARCH_NUMBER_REFERENCES_QUERY}"),
            "-f".to_owned(),
            format!("owner={owner}"),
            "-f".to_owned(),
            format!("repo={repo}"),
            "-F".to_owned(),
            format!("number={number}"),
            "-f".to_owned(),
            format!("searchQuery={search_query}"),
        ];
        SearchQueryPlan::Number {
            exact_and_search,
            text_fallback: text_args,
        }
    } else {
        SearchQueryPlan::Text(text_args)
    }
}

fn query_github_references<F, R>(
    root: &Path,
    target: &GitHubRepo,
    normalized_query: &str,
    host_code: &'static str,
    forge: &mut F,
    redact: &R,
) -> Result<RepoSearchOutcome, &'static str>
where
    F: FnMut(&Path, &str, &[&str], Option<&[u8]>) -> Result<String, &'static str>,
    R: Fn(&str) -> String,
{
    let plan = build_search_query_plan(&target.owner, &target.repo, normalized_query);
    let stdout = match plan {
        SearchQueryPlan::Recent(args) | SearchQueryPlan::Text(args) => {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            match forge(root, "gh", &arg_refs, None) {
                Ok(out) => out,
                Err(err) if err == host_code => return Err(host_code),
                Err(err) => return Ok(RepoSearchOutcome::Unavailable(map_forge_unavailable(err))),
            }
        }
        SearchQueryPlan::Number {
            exact_and_search,
            text_fallback,
        } => {
            let exact_refs: Vec<&str> = exact_and_search.iter().map(String::as_str).collect();
            match forge(root, "gh", &exact_refs, None) {
                Ok(out) => out,
                Err(err) if err == host_code => return Err(host_code),
                Err("tool_missing") => return Ok(RepoSearchOutcome::Unavailable("gh-missing")),
                Err("auth_required") => return Ok(RepoSearchOutcome::Unavailable("gh-signed-out")),
                Err("timeout") => return Ok(RepoSearchOutcome::Unavailable("timeout")),
                // GitHub GraphQL exits non-zero when `issueOrPullRequest(number:)` is NOT_FOUND
                // even though title search matches may exist; retry with the title-only query.
                Err(_) => {
                    let fallback_refs: Vec<&str> =
                        text_fallback.iter().map(String::as_str).collect();
                    match forge(root, "gh", &fallback_refs, None) {
                        Ok(out) => out,
                        Err(err) if err == host_code => return Err(host_code),
                        Err(err) => {
                            return Ok(RepoSearchOutcome::Unavailable(map_forge_unavailable(err)));
                        }
                    }
                }
            }
        }
    };

    let Ok(payload) = serde_json::from_str::<Value>(&stdout) else {
        return Ok(RepoSearchOutcome::Unavailable("failed"));
    };
    match map_repository_references(&payload, &target.owner, &target.repo, redact) {
        Some(items) => Ok(RepoSearchOutcome::Ok(items)),
        None => Ok(RepoSearchOutcome::Unavailable("failed")),
    }
}

fn map_forge_unavailable(err: &str) -> &'static str {
    match err {
        "tool_missing" => "gh-missing",
        "auth_required" => "gh-signed-out",
        "timeout" => "timeout",
        _ => "failed",
    }
}

fn is_only_missing_number_lookup(payload: &serde_json::Map<String, Value>) -> bool {
    let Some(errors) = payload.get("errors").and_then(Value::as_array) else {
        return false;
    };
    if errors.is_empty() {
        return false;
    }
    errors.iter().all(|entry| {
        let Some(err) = entry.as_object() else {
            return false;
        };
        if err.get("type").and_then(Value::as_str) != Some("NOT_FOUND") {
            return false;
        }
        let Some(path) = err.get("path").and_then(Value::as_array) else {
            return false;
        };
        path.len() == 2
            && path[0].as_str() == Some("repository")
            && path[1].as_str() == Some("issueOrPullRequest")
    })
}

fn map_repository_references<R>(
    raw: &Value,
    expected_owner: &str,
    expected_repo: &str,
    redact: &R,
) -> Option<Vec<ReferenceItem>>
where
    R: Fn(&str) -> String,
{
    let root = raw.as_object()?;
    if let Some(errors) = root.get("errors") {
        let empty_errors = errors.as_array().is_some_and(Vec::is_empty);
        if !empty_errors && !is_only_missing_number_lookup(root) {
            return None;
        }
    }
    let data = root.get("data")?.as_object()?;
    let mut nodes: Vec<&Value> = Vec::new();
    if let Some(repository) = data.get("repository").and_then(Value::as_object) {
        if let Some(exact) = repository.get("issueOrPullRequest")
            && !exact.is_null()
        {
            nodes.push(exact);
        }
        if let Some(issue_nodes) = repository
            .get("issues")
            .and_then(Value::as_object)
            .and_then(|v| v.get("nodes"))
            .and_then(Value::as_array)
        {
            nodes.extend(issue_nodes.iter());
        }
        if let Some(pr_nodes) = repository
            .get("pullRequests")
            .and_then(Value::as_object)
            .and_then(|v| v.get("nodes"))
            .and_then(Value::as_array)
        {
            nodes.extend(pr_nodes.iter());
        }
    }
    if let Some(search_nodes) = data
        .get("search")
        .and_then(Value::as_object)
        .and_then(|v| v.get("nodes"))
        .and_then(Value::as_array)
    {
        nodes.extend(search_nodes.iter());
    }

    let mut by_number: HashMap<u64, ReferenceItem> = HashMap::new();
    for node in nodes {
        if let Some(item) = map_reference_node(node, expected_owner, expected_repo, redact) {
            by_number.entry(item.number).or_insert(item);
        }
    }
    let mut items: Vec<ReferenceItem> = by_number.into_values().collect();
    items.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.number.cmp(&a.number))
    });
    items.truncate(MAX_REPO_REF_ITEMS);
    Some(items)
}

fn map_reference_node<R>(
    raw: &Value,
    expected_owner: &str,
    expected_repo: &str,
    redact: &R,
) -> Option<ReferenceItem>
where
    R: Fn(&str) -> String,
{
    let obj = raw.as_object()?;
    let url = obj.get("url")?.as_str()?;
    let parsed = parse_github_reference_url(url)?;
    if !parsed.owner.eq_ignore_ascii_case(expected_owner)
        || !parsed.repo.eq_ignore_ascii_case(expected_repo)
    {
        return None;
    }
    if redact(parsed.owner) != parsed.owner || redact(parsed.repo) != parsed.repo {
        return None;
    }
    if let Some(raw_number) = obj.get("number")
        && !raw_number.is_null()
        && raw_number.as_u64() != Some(parsed.number)
    {
        return None;
    }

    let raw_title = obj.get("title")?.as_str()?.trim();
    if raw_title.is_empty() {
        return None;
    }
    let redacted_title = redact(raw_title);
    let title = truncate_utf16(&redacted_title, MAX_REF_TITLE_CHARS).to_owned();
    let updated_at = parse_updated_at(obj.get("updatedAt"));

    let typename = obj.get("__typename").and_then(Value::as_str).unwrap_or("");
    let kind = if typename == "PullRequest" || (typename.is_empty() && parsed.kind == "pull") {
        "pull"
    } else if typename == "Issue" || (typename.is_empty() && parsed.kind == "issue") {
        "issue"
    } else {
        return None;
    };

    let state = if kind == "pull" {
        parse_pull_request_state(obj)?
    } else {
        parse_issue_state(obj)?
    };

    let segment = if kind == "pull" { "pull" } else { "issues" };
    let canonical_url = format!(
        "https://github.com/{}/{}/{segment}/{}",
        parsed.owner, parsed.repo, parsed.number
    );
    if redact(&canonical_url) != canonical_url {
        return None;
    }

    Some(ReferenceItem {
        kind,
        owner: parsed.owner.to_owned(),
        repo: parsed.repo.to_owned(),
        number: parsed.number,
        title,
        url: canonical_url,
        state,
        updated_at,
    })
}

fn parse_pull_request_state(obj: &serde_json::Map<String, Value>) -> Option<&'static str> {
    let state = obj.get("state").and_then(Value::as_str).unwrap_or("");
    if state.eq_ignore_ascii_case("MERGED") {
        Some("merged")
    } else if state.eq_ignore_ascii_case("CLOSED") {
        Some("closed")
    } else if state.is_empty() || state.eq_ignore_ascii_case("OPEN") {
        let is_draft = obj.get("isDraft").and_then(Value::as_bool) == Some(true);
        Some(if is_draft { "draft" } else { "open" })
    } else {
        None
    }
}

fn parse_issue_state(obj: &serde_json::Map<String, Value>) -> Option<&'static str> {
    let state = obj.get("state").and_then(Value::as_str).unwrap_or("");
    if state.eq_ignore_ascii_case("CLOSED") {
        let reason = obj.get("stateReason").and_then(Value::as_str).unwrap_or("");
        if reason.eq_ignore_ascii_case("NOT_PLANNED") || reason.eq_ignore_ascii_case("DUPLICATE") {
            Some("not_planned")
        } else {
            Some("completed")
        }
    } else if state.is_empty() || state.eq_ignore_ascii_case("OPEN") {
        Some("open")
    } else {
        None
    }
}

struct ParsedGitHubRef<'a> {
    kind: &'static str,
    owner: &'a str,
    repo: &'a str,
    number: u64,
}

fn parse_github_reference_url(url: &str) -> Option<ParsedGitHubRef<'_>> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let segment = parts.next()?;
    let num_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let kind = match segment {
        "pull" => "pull",
        "issues" => "issue",
        _ => return None,
    };
    if !is_github_login(owner) || !is_repository_name(repo) {
        return None;
    }
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = num_str.parse::<u64>().ok()?;
    if !(1..=MAX_SAFE_INTEGER).contains(&number) {
        return None;
    }
    Some(ParsedGitHubRef {
        kind,
        owner,
        repo,
        number,
    })
}

fn sanitize_reference_search_terms(query: &str) -> String {
    let bounded = truncate_utf16(query, REFERENCE_QUERY_MAX);
    let cleaned: String = bounded
        .chars()
        .map(|ch| {
            let code = ch as u32;
            if code <= 0x1f || code == 0x7f || matches!(ch, '"' | '\\' | ':') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .map(|term| format!("\"{term}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_positive_reference_number(trimmed: &str) -> Option<u64> {
    let bytes = trimmed.as_bytes();
    if !(1..=9).contains(&bytes.len())
        || !(b'1'..=b'9').contains(&bytes[0])
        || !bytes[1..].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

fn parse_updated_at(value: Option<&Value>) -> u64 {
    let Some(val) = value else {
        return 0;
    };
    if let Some(s) = val.as_str() {
        return parse_iso8601_millis(s).unwrap_or(0);
    }
    if let Some(n) = val.as_u64() {
        return n;
    }
    0
}

/// Parses RFC 3339 / ISO-8601 timestamps into positive Unix epoch milliseconds.
/// Returns `None` for invalid timestamps or dates at/before the Unix epoch (e.g. `0001-01-01`).
fn parse_iso8601_millis(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year = parse_ascii_u32(&b[0..4])? as i64;
    let month = parse_ascii_u32(&b[5..7])?;
    let day = parse_ascii_u32(&b[8..10])?;
    let hour = parse_ascii_u32(&b[11..13])?;
    let minute = parse_ascii_u32(&b[14..16])?;
    let second = parse_ascii_u32(&b[17..19])?;

    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let clamped_sec = second.min(59);

    let mut pos = 19;
    let mut millis = 0i64;
    if pos < b.len() && b[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        let mut scale = 100i64;
        while pos < b.len() && b[pos].is_ascii_digit() {
            if scale > 0 {
                millis += i64::from(b[pos] - b'0') * scale;
                scale /= 10;
            }
            pos += 1;
        }
        if pos == frac_start {
            return None;
        }
    }

    let tz = &b[pos..];
    let offset_secs: i64 = match tz {
        [b'Z'] | [b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] | [sign @ (b'+' | b'-'), h1, h2, m1, m2] => {
            let off_h = parse_ascii_u32(&[*h1, *h2])?;
            let off_m = parse_ascii_u32(&[*m1, *m2])?;
            if off_h > 23 || off_m > 59 {
                return None;
            }
            let mag = i64::from(off_h) * 3_600 + i64::from(off_m) * 60;
            if *sign == b'+' { mag } else { -mag }
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(clamped_sec))?
        .checked_sub(offset_secs)?;
    let total_ms = secs.checked_mul(1_000)?.checked_add(millis)?;
    (total_ms > 0).then_some(total_ms as u64)
}

fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut acc = 0u32;
    for &b in bytes {
        acc = acc.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(acc)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Matches `@shared/git` `GITHUB_LOGIN = /^[A-Za-z0-9][\w-]{0,99}(?:\[bot\])?$/`.
pub(super) fn is_github_login(s: &str) -> bool {
    let base = s.strip_suffix("[bot]").unwrap_or(s);
    let bytes = base.as_bytes();
    (1..=100).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Matches `@shared/git` `isRepositoryName`.
fn is_repository_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    name != "."
        && name != ".."
        && (1..=100).contains(&bytes.len())
        && (bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_' || bytes[0] == b'.')
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_valid_repo_handle(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn truncate_utf16(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        let next = units + ch.len_utf16();
        if next > max_units {
            return &s[..idx];
        }
        units = next;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_redact(input: &str) -> String {
        input.replace("hidden-secret", "<redacted>")
    }

    fn ok_auth_repos() -> Vec<Value> {
        vec![
            json!({"owner": "octo", "repo": "kettu"}),
            json!({"owner": "OCTO", "repo": "KETTU"}),
            json!({"owner": "-invalid", "repo": "bad"}),
        ]
    }

    #[test]
    fn parses_iso8601_timestamps_and_rejects_invalid_or_epoch_zero() {
        assert_eq!(
            parse_iso8601_millis("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(
            parse_iso8601_millis("2026-01-01T08:00:00.25+08:00"),
            Some(1_767_225_600_250)
        );
        assert_eq!(parse_iso8601_millis("1970-01-01T00:00:00Z"), None);
        assert_eq!(parse_iso8601_millis("0001-01-01T00:00:00Z"), None);
        assert_eq!(parse_iso8601_millis("2023-02-29T00:00:00Z"), None);
        assert_eq!(parse_iso8601_millis("not-a-date"), None);
    }

    #[test]
    fn sanitizes_search_terms_and_prevents_qualifier_injection() {
        assert_eq!(
            sanitize_reference_search_terms("fix \"login\": bug\\path\x07"),
            "\"fix\" \"login\" \"bug\" \"path\""
        );
        assert_eq!(sanitize_reference_search_terms("::: \"\" \\\\"), "");
    }

    #[test]
    fn search_validates_fields_authorization_and_redaction() {
        let root = PathBuf::from("/repo");
        let auth = ok_auth_repos();
        let mut refs = References::default();

        for bad in [
            json!({"action": "searchReferences", "project": "/repo", "query": "a".repeat(121)}),
            json!({"action": "searchReferences", "project": "/repo", "query": "bad\0"}),
            json!({"action": "searchReferences", "project": "/repo", "query": "token=hidden-secret"}),
            json!({"action": "searchReferences", "project": "/repo", "query": "", "owner": "-bad", "repo": "kettu"}),
            json!({"action": "searchReferences", "project": "/repo", "query": "", "owner": "octo"}),
            json!({"action": "searchReferences", "project": "/repo", "query": "", "handle": "not-32-hex"}),
            json!({"action": "searchReferences", "project": "/repo", "query": "", "extra": 1}),
        ] {
            let res = refs.search_with(
                &root,
                &bad,
                &auth,
                1_000,
                "needs_host",
                &mut |_, _, _, _| unreachable!("gh must not run on invalid input"),
                &test_redact,
            );
            assert_eq!(res, Err("invalid_request"), "expected invalid for {bad}");
        }

        // Unauthorized explicit repo returns operation_restricted.
        let unauth = refs.search_with(
            &root,
            &json!({"action": "searchReferences", "project": "/repo", "query": "", "owner": "other", "repo": "unauthorized"}),
            &auth,
            1_000,
            "needs_host",
            &mut |_, _, _, _| unreachable!("gh must not run for unauthorized repo"),
            &test_redact,
        );
        assert_eq!(unauth, Err("operation_restricted"));

        // Empty authorized list returns clean empty ok when no explicit repo is requested.
        let empty = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": ""}),
                &[],
                1_000,
                "needs_host",
                &mut |_, _, _, _| unreachable!(),
                &test_redact,
            )
            .expect("empty ok");
        assert_eq!(
            empty,
            json!({"kind": "ok", "items": [], "partialFailure": false})
        );
    }

    #[test]
    fn search_maps_graphql_filters_provenance_redacts_titles_and_caches_recent() {
        let root = PathBuf::from("/repo");
        let auth = ok_auth_repos();
        let mut refs = References::default();
        let mut calls = 0usize;

        let payload = json!({
            "data": {
                "repository": {
                    "issues": {
                        "nodes": [
                            {
                                "__typename": "Issue",
                                "number": 10,
                                "title": "Older issue",
                                "url": "https://github.com/octo/kettu/issues/10",
                                "state": "OPEN",
                                "stateReason": null,
                                "updatedAt": "2026-01-01T00:00:00Z"
                            },
                            {
                                "__typename": "Issue",
                                "number": 11,
                                "title": "Completed issue",
                                "url": "https://github.com/octo/kettu/issues/11",
                                "state": "CLOSED",
                                "stateReason": "COMPLETED",
                                "updatedAt": "2026-01-03T00:00:00Z"
                            },
                            {
                                "__typename": "Issue",
                                "number": 12,
                                "title": "Not planned issue",
                                "url": "https://github.com/octo/kettu/issues/12",
                                "state": "CLOSED",
                                "stateReason": "NOT_PLANNED",
                                "updatedAt": "2026-01-02T00:00:00Z"
                            },
                            {
                                "__typename": "Issue",
                                "number": 13,
                                "title": "Cross-repo spoofed issue must be dropped",
                                "url": "https://github.com/evil/other/issues/13",
                                "state": "OPEN",
                                "updatedAt": "2026-01-05T00:00:00Z"
                            },
                            {
                                "__typename": "Issue",
                                "number": 14,
                                "title": "Invalid state must be dropped",
                                "url": "https://github.com/octo/kettu/issues/14",
                                "state": "BOGUS",
                                "updatedAt": "2026-01-05T00:00:00Z"
                            }
                        ]
                    },
                    "pullRequests": {
                        "nodes": [
                            {
                                "__typename": "PullRequest",
                                "number": 42,
                                "title": "Newer PR token=hidden-secret",
                                "url": "https://github.com/octo/kettu/pull/42",
                                "state": "MERGED",
                                "isDraft": false,
                                "updatedAt": "2026-01-04T00:00:00Z"
                            },
                            {
                                "__typename": "PullRequest",
                                "number": 43,
                                "title": "Draft PR",
                                "url": "https://github.com/octo/kettu/pull/43",
                                "state": "OPEN",
                                "isDraft": true,
                                "updatedAt": "2026-01-04T12:00:00Z"
                            }
                        ]
                    }
                }
            }
        });

        let res1 = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": ""}),
                &auth,
                10_000,
                "needs_host",
                &mut |_, tool, args, input| {
                    calls += 1;
                    assert_eq!(tool, "gh");
                    assert_eq!(&args[..4], ["api", "graphql", "--hostname", "github.com"]);
                    assert!(args.contains(&"owner=octo"));
                    assert!(args.contains(&"repo=kettu"));
                    assert!(input.is_none());
                    Ok(payload.to_string())
                },
                &test_redact,
            )
            .expect("recent search");
        assert_eq!(calls, 1);
        assert_eq!(res1["kind"], "ok");
        assert_eq!(res1["partialFailure"], false);
        let items = res1["items"].as_array().expect("items array");
        let summary: Vec<(&str, u64, &str, &str)> = items
            .iter()
            .map(|i| {
                (
                    i["kind"].as_str().unwrap(),
                    i["number"].as_u64().unwrap(),
                    i["url"].as_str().unwrap(),
                    i["state"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("pull", 43, "https://github.com/octo/kettu/pull/43", "draft"),
                (
                    "pull",
                    42,
                    "https://github.com/octo/kettu/pull/42",
                    "merged"
                ),
                (
                    "issue",
                    11,
                    "https://github.com/octo/kettu/issues/11",
                    "completed"
                ),
                (
                    "issue",
                    12,
                    "https://github.com/octo/kettu/issues/12",
                    "not_planned"
                ),
                (
                    "issue",
                    10,
                    "https://github.com/octo/kettu/issues/10",
                    "open"
                ),
            ]
        );
        assert_eq!(items[1]["title"], "Newer PR token=<redacted>");

        // Within 60s recent cache: does not invoke gh again.
        let res2 = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": "   "}),
                &auth,
                10_000 + REF_RECENT_CACHE_MS - 1,
                "needs_host",
                &mut |_, _, _, _| unreachable!("must hit 60s recent cache"),
                &test_redact,
            )
            .expect("cached recent");
        assert_eq!(res2, res1);

        // After 60s TTL expires, queries gh again.
        let _ = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": ""}),
                &auth,
                10_000 + REF_RECENT_CACHE_MS,
                "needs_host",
                &mut |_, _, _, _| {
                    calls += 1;
                    Ok(payload.to_string())
                },
                &test_redact,
            )
            .expect("refreshed recent");
        assert_eq!(calls, 2);
    }

    #[test]
    fn search_number_falls_back_to_text_search_and_accepts_partial_not_found() {
        let root = PathBuf::from("/repo");
        let auth = vec![json!({"owner": "octo", "repo": "kettu"})];
        let mut refs = References::default();
        let mut seen_queries: Vec<Vec<String>> = Vec::new();

        // Missing exact number exits non-zero -> falls back to title search query.
        let res = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": "99999"}),
                &auth,
                1_000,
                "needs_host",
                &mut |_, _, args, _| {
                    seen_queries.push(args.iter().map(|s| (*s).to_owned()).collect());
                    if seen_queries.len() == 1 {
                        assert!(args.contains(&"number=99999"));
                        Err("request_failed")
                    } else {
                        assert!(
                            args.iter()
                                .any(|a| a.contains("repo:octo/kettu \"99999\" in:title"))
                        );
                        Ok(json!({
                            "data": {
                                "search": {
                                    "nodes": [{
                                        "__typename": "Issue",
                                        "number": 7,
                                        "title": "Mention 99999 in title",
                                        "url": "https://github.com/octo/kettu/issues/7",
                                        "state": "OPEN",
                                        "updatedAt": "2026-02-01T00:00:00Z"
                                    }]
                                }
                            }
                        })
                        .to_string())
                    }
                },
                &test_redact,
            )
            .expect("number fallback");
        assert_eq!(seen_queries.len(), 2);
        assert_eq!(res["items"].as_array().unwrap().len(), 1);
        assert_eq!(res["items"][0]["number"], 7);

        // Partial GraphQL response with ONLY issueOrPullRequest NOT_FOUND is accepted;
        // any other GraphQL error fails closed.
        let partial_ok = json!({
            "data": {
                "repository": { "issueOrPullRequest": null },
                "search": {
                    "nodes": [{
                        "__typename": "PullRequest",
                        "number": 8,
                        "title": "PR mentioning 888",
                        "url": "https://github.com/octo/kettu/pull/8",
                        "state": "OPEN",
                        "isDraft": false,
                        "updatedAt": "2026-02-02T00:00:00Z"
                    }]
                }
            },
            "errors": [{
                "type": "NOT_FOUND",
                "path": ["repository", "issueOrPullRequest"],
                "message": "Could not resolve"
            }]
        });
        let mapped = map_repository_references(&partial_ok, "octo", "kettu", &test_redact)
            .expect("partial NOT_FOUND accepted");
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].number, 8);

        let partial_bad = json!({
            "data": { "repository": null },
            "errors": [{
                "type": "FORBIDDEN",
                "path": ["repository"],
                "message": "SAML required"
            }]
        });
        assert!(map_repository_references(&partial_bad, "octo", "kettu", &test_redact).is_none());
    }

    #[test]
    fn search_merges_multiple_repos_caps_at_six_and_reports_partial_and_total_unavailable() {
        let root = PathBuf::from("/repo");
        let mut auth = Vec::new();
        for i in 1..=8 {
            auth.push(json!({"owner": "octo", "repo": format!("repo-{i}")}));
        }
        let mut refs = References::default();
        let mut queried = Vec::new();

        // Repo 1 succeeds, repo 2 fails -> merged ok with partialFailure=true, max 6 repos queried.
        let res = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": "bug"}),
                &auth,
                1_000,
                "needs_host",
                &mut |_, _, args, _| {
                    let sq = args
                        .iter()
                        .find_map(|a| a.strip_prefix("searchQuery="))
                        .unwrap()
                        .to_owned();
                    queried.push(sq.clone());
                    if sq.contains("repo:octo/repo-2 ") {
                        return Err("request_failed");
                    }
                    let num: u64 = queried.len() as u64;
                    let repo_name = format!("repo-{num}");
                    Ok(json!({
                        "data": {
                            "search": {
                                "nodes": [{
                                    "__typename": "Issue",
                                    "number": num,
                                    "title": format!("Bug in {repo_name}"),
                                    "url": format!("https://github.com/octo/{repo_name}/issues/{num}"),
                                    "state": "OPEN",
                                    "updatedAt": format!("2026-01-0{num}T00:00:00Z")
                                }]
                            }
                        }
                    })
                    .to_string())
                },
                &test_redact,
            )
            .expect("merged multi-repo");
        assert_eq!(queried.len(), MAX_REF_REPOS);
        assert_eq!(res["kind"], "ok");
        assert_eq!(res["partialFailure"], true);
        let items = res["items"].as_array().unwrap();
        assert_eq!(items.len(), 5);
        assert_eq!(items[0]["repo"], "repo-6");
        assert_eq!(items[4]["repo"], "repo-1");

        // All targets fail -> returns first unavailable reason cleanly.
        let unavail = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": "offline"}),
                &[json!({"owner": "octo", "repo": "repo-1"})],
                2_000,
                "needs_host",
                &mut |_, _, _, _| Err("auth_required"),
                &test_redact,
            )
            .expect("unavailable response");
        assert_eq!(
            unavail,
            json!({"kind": "unavailable", "reason": "gh-signed-out"})
        );

        // Unavailable result is cached for 10s, then retries and succeeds.
        let still_unavail = refs
            .search_with(
                &root,
                &json!({"action": "searchReferences", "project": "/repo", "query": "offline"}),
                &[json!({"owner": "octo", "repo": "repo-1"})],
                2_000 + REF_FAILURE_CACHE_MS - 1,
                "needs_host",
                &mut |_, _, _, _| unreachable!("must hit 10s unavailable backoff"),
                &test_redact,
            )
            .expect("cached unavailable");
        assert_eq!(still_unavail, unavail);

        // Explicit repo beyond the 6-repo default cap still matches authorized list.
        let explicit_7 = refs
            .search_with(
                &root,
                &json!({
                    "action": "searchReferences",
                    "project": "/repo",
                    "owner": "OCTO",
                    "repo": "REPO-7",
                    "query": "Bug",
                    "version": 3,
                    "handle": "0123456789abcdef0123456789abcdef"
                }),
                &auth,
                20_000,
                "needs_host",
                &mut |_, _, args, _| {
                    assert!(
                        args.iter()
                            .any(|a| a.contains("repo:octo/repo-7 \"Bug\" in:title"))
                    );
                    Ok(json!({
                        "data": {
                            "search": {
                                "nodes": [{
                                    "__typename": "Issue",
                                    "number": 77,
                                    "title": "Repo 7 bug",
                                    "url": "https://github.com/octo/repo-7/issues/77",
                                    "state": "OPEN",
                                    "updatedAt": "2026-03-01T00:00:00Z"
                                }]
                            }
                        }
                    })
                    .to_string())
                },
                &test_redact,
            )
            .expect("explicit 7th repo");
        assert_eq!(explicit_7["items"][0]["number"], 77);

        // Non-empty query cache is case-insensitive and lasts 5 minutes.
        let cached_7 = refs
            .search_with(
                &root,
                &json!({
                    "action": "searchReferences",
                    "project": "/repo",
                    "owner": "octo",
                    "repo": "repo-7",
                    "query": "bug"
                }),
                &auth,
                20_000 + REF_SEARCH_CACHE_MS - 1,
                "needs_host",
                &mut |_, _, _, _| unreachable!("must hit 5m search cache"),
                &test_redact,
            )
            .expect("cached 7th repo");
        assert_eq!(cached_7, explicit_7);

        // needs_host from forge propagates cleanly.
        let host_err = refs.search_with(
            &root,
            &json!({"action": "searchReferences", "project": "/repo", "query": "fallback"}),
            &[json!({"owner": "octo", "repo": "repo-1"})],
            30_000,
            "needs_host",
            &mut |_, _, _, _| Err("needs_host"),
            &test_redact,
        );
        assert_eq!(host_err, Err("needs_host"));
    }

    #[test]
    fn lru_cache_promotes_on_get_and_evicts_oldest() {
        let mut cache = LruCache::default();
        cache.insert("a".to_owned(), 1u32, 2);
        cache.insert("b".to_owned(), 2u32, 2);
        assert_eq!(cache.get(&"a".to_owned()), Some(&1));
        cache.insert("c".to_owned(), 3u32, 2);
        assert_eq!(cache.peek(&"a".to_owned()), Some(&1));
        assert_eq!(cache.peek(&"b".to_owned()), None);
        assert_eq!(cache.peek(&"c".to_owned()), Some(&3));
    }

    #[test]
    fn avatar_dispatcher_rejects_unknown_action() {
        let root = PathBuf::from("/repo");
        let mut refs = References::default();
        let res = refs.avatar_with(
            &root,
            &json!({"action": "other", "project": "/repo"}),
            None,
            0,
            "needs_host",
            &mut |_, _, _, _| unreachable!(),
            &mut |_, _| unreachable!(),
        );
        assert_eq!(res, Err("invalid_request"));
    }
}
