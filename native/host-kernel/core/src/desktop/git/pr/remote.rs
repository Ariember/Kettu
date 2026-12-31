//! Git remote, push target, pull/merge request lookup, and canonical URL helpers.
//!
//! Mirrors `src/agent-host/git/parse.ts`, `src/agent-host/git/pull-request-target.ts`,
//! `src/shared/git.ts`, and `native/desktop/preview/live-git-pr.ts`.

use serde_json::Value;
use std::collections::HashSet;

const MAX_TAG_NAME_LENGTH: usize = 250;
const MAX_BRANCH_NAME_LENGTH: usize = 250;
const MAX_GITLAB_PATH_SEGMENTS: usize = 21;
const MAX_CHECK_RUN_URL_BYTES: usize = 2_048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GithubRepo {
    pub(super) owner: String,
    pub(super) repo: String,
}

impl GithubRepo {
    pub(super) fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub(super) fn gh_repo_arg(&self) -> String {
        format!("github.com/{}/{}", self.owner, self.repo)
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.repo.eq_ignore_ascii_case(&other.repo)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitLabRepo {
    pub(super) host: String,
    pub(super) web_origin: String,
    pub(super) glab_host: String,
    pub(super) namespace: String,
    pub(super) repo: String,
    pub(super) full_path: String,
}

impl GitLabRepo {
    pub(super) fn web_url(&self) -> String {
        format!("{}/{}", self.web_origin, self.full_path)
    }

    pub(super) fn repo_arg(&self) -> String {
        format!("{}/{}", self.web_origin, self.full_path)
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.host == other.host && self.full_path.eq_ignore_ascii_case(&other.full_path)
    }

    pub(super) fn login_command(&self, redact: &dyn Fn(&str) -> String) -> String {
        let host = self
            .glab_host
            .strip_prefix("https://")
            .or_else(|| self.glab_host.strip_prefix("http://"))
            .or_else(|| self.glab_host.strip_prefix("HTTPS://"))
            .or_else(|| self.glab_host.strip_prefix("HTTP://"))
            .unwrap_or(&self.glab_host);
        let cmd = if host.eq_ignore_ascii_case("gitlab.com") {
            "glab auth login".to_owned()
        } else {
            format!("glab auth login --hostname {host}")
        };
        if redact(&cmd) == cmd {
            cmd
        } else {
            "glab auth login".to_owned()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RemoteProvider {
    Github(GithubRepo),
    Gitlab(GitLabRepo),
}

impl RemoteProvider {
    pub(super) fn canonical_web_url(&self, redact: &dyn Fn(&str) -> String) -> Option<String> {
        match self {
            Self::Github(gh) => {
                if !is_github_login(&gh.owner) || !is_repository_name(&gh.repo) {
                    return None;
                }
                let url = format!("https://github.com/{}/{}", gh.owner, gh.repo);
                (redact(&url) == url).then_some(url)
            }
            Self::Gitlab(gl) => {
                if !is_valid_gitlab_origin(&gl.web_origin) || !is_valid_gitlab_path(&gl.full_path) {
                    return None;
                }
                let url = gl.web_url();
                if url
                    .bytes()
                    .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'@' | b'?' | b'#'))
                {
                    return None;
                }
                (redact(&url) == url).then_some(url)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PushTargetInfo {
    Remote {
        branch: String,
        set_upstream: bool,
        github: Option<GithubRepo>,
        gitlab: Option<GitLabRepo>,
    },
    OtherName {
        upstream: String,
        github: Option<GithubRepo>,
        gitlab: Option<GitLabRepo>,
    },
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PullRequestLookupHead {
    Branch { name: String, head_owner: String },
    Number(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PullRequestLookup {
    pub(super) repository: GithubRepo,
    pub(super) head: PullRequestLookupHead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MergeRequestLookup {
    pub(super) project: GitLabRepo,
    pub(super) branch: String,
    pub(super) cross_project: Option<bool>,
}

/// Parses `git config -z --list` records into `(key, value)` pairs.
pub(super) fn parse_config_entries(output: &str) -> Vec<(&str, &str)> {
    output
        .split('\0')
        .filter(|r| !r.is_empty())
        .map(|r| r.split_once('\n').unwrap_or((r, "")))
        .collect()
}

fn last_value<'a>(entries: &[(&'a str, &'a str)], target: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find_map(|&(k, v)| (k == target).then_some(v))
}

fn remote_urls<'a>(entries: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for &(key, value) in entries {
        if let Some(name) = key
            .strip_prefix("remote.")
            .and_then(|s| s.strip_suffix(".url"))
            && !name.is_empty()
            && seen.insert(name)
        {
            out.push((name, value));
        }
    }
    out
}

fn remote_names<'a>(entries: &[(&'a str, &'a str)]) -> (HashSet<&'a str>, Option<&'a str>) {
    let mut names = HashSet::new();
    let mut first = None;
    for &(key, _) in entries {
        if let Some(name) = key.strip_prefix("remote.").and_then(|r| {
            r.strip_suffix(".url")
                .or_else(|| r.strip_suffix(".pushurl"))
        }) && !name.is_empty()
            && names.insert(name)
            && first.is_none()
        {
            first = Some(name);
        }
    }
    (names, first)
}

fn rewrite_url(entries: &[(&str, &str)], url: &str, setting: &str) -> String {
    let suffix = format!(".{setting}");
    let mut base = "";
    let mut prefix = "";
    for &(key, value) in entries {
        let Some(rest) = key
            .strip_prefix("url.")
            .and_then(|s| s.strip_suffix(&suffix))
        else {
            continue;
        };
        if value.len() <= prefix.len() || !url.starts_with(value) {
            continue;
        }
        prefix = value;
        base = rest;
    }
    if prefix.is_empty() {
        url.to_owned()
    } else {
        format!("{base}{}", &url[prefix.len()..])
    }
}

#[derive(Clone, Default)]
struct RemoteRepoPair {
    github: Option<GithubRepo>,
    gitlab: Option<GitLabRepo>,
}

impl RemoteRepoPair {
    fn is_known(&self) -> bool {
        self.github.is_some() || self.gitlab.is_some()
    }

    fn same(&self, other: &Self) -> bool {
        match (&self.github, &other.github) {
            (Some(a), Some(b)) => a.same(b),
            _ => match (&self.gitlab, &other.gitlab) {
                (Some(a), Some(b)) => a.same(b),
                _ => false,
            },
        }
    }
}

fn parse_repo_pair(url: &str) -> RemoteRepoPair {
    RemoteRepoPair {
        github: parse_github_remote(url),
        gitlab: parse_standard_gitlab_remote(url),
    }
}

fn first_known(urls: &[&str]) -> RemoteRepoPair {
    for url in urls {
        let parsed = parse_repo_pair(url);
        if parsed.is_known() {
            return parsed;
        }
    }
    RemoteRepoPair::default()
}

fn config_values<'a>(entries: &[(&'a str, &'a str)], key: &str) -> Vec<&'a str> {
    let mut list = Vec::new();
    for &(k, v) in entries {
        if k == key {
            if v.is_empty() {
                list.clear();
            } else {
                list.push(v);
            }
        }
    }
    list
}

fn remote_repositories(entries: &[(&str, &str)], remote: &str) -> (RemoteRepoPair, RemoteRepoPair) {
    let url_key = format!("remote.{remote}.url");
    let push_key = format!("remote.{remote}.pushurl");
    let urls = config_values(entries, &url_key);
    let fetch = urls.first().map(|u| parse_repo_pair(u)).unwrap_or_default();
    let fetch_path = fetch
        .github
        .as_ref()
        .map(GithubRepo::slug)
        .or_else(|| fetch.gitlab.as_ref().map(|g| g.full_path.clone()));
    let is_alias = |url: &str| -> bool {
        let Some(path) = fetch_path.as_deref() else {
            return false;
        };
        let lower = url.to_ascii_lowercase();
        let trimmed = lower.trim_end_matches('/');
        let address = trimmed.strip_suffix(".git").unwrap_or(trimmed);
        let suffix = path.to_ascii_lowercase();
        address
            .strip_suffix(&suffix)
            .is_some_and(|head| head.ends_with('/') || head.ends_with(':'))
    };

    let mut pushes: Vec<RemoteRepoPair> = config_values(entries, &push_key)
        .into_iter()
        .map(|url| {
            let rewritten = rewrite_url(entries, url, "insteadof");
            let known = first_known(&[&rewritten, url]);
            if !known.is_known() && is_alias(url) {
                fetch.clone()
            } else {
                known
            }
        })
        .collect();
    if pushes.is_empty() {
        pushes = urls
            .iter()
            .filter_map(|&url| {
                let rewritten = rewrite_url(entries, url, "pushinsteadof");
                (rewritten != url).then(|| first_known(&[&rewritten, url]))
            })
            .collect();
    }
    if pushes.is_empty() {
        pushes = urls
            .iter()
            .map(|&url| {
                let rewritten = rewrite_url(entries, url, "insteadof");
                first_known(&[url, &rewritten])
            })
            .collect();
    }
    let push = pushes
        .iter()
        .find(|repo| repo.same(&fetch))
        .or_else(|| pushes.iter().find(|repo| repo.is_known()))
        .cloned()
        .unwrap_or_default();
    (fetch, push)
}

/// Resolves push target metadata (including GitHub/GitLab push repositories) from status + config.
pub(super) fn resolve_push_target_info(status: &Value, entries: &[(&str, &str)]) -> PushTargetInfo {
    let Some(push_obj) = status.get("push").and_then(Value::as_object) else {
        return PushTargetInfo::Other;
    };
    let kind = push_obj.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "remote" => {
            let Some(remote) = push_obj.get("remote").and_then(Value::as_str) else {
                return PushTargetInfo::Other;
            };
            let Some(branch) = push_obj.get("branch").and_then(Value::as_str) else {
                return PushTargetInfo::Other;
            };
            let set_upstream = push_obj
                .get("setUpstream")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (_, push_repo) = remote_repositories(entries, remote);
            PushTargetInfo::Remote {
                branch: branch.to_owned(),
                set_upstream,
                github: push_repo.github,
                gitlab: push_repo.gitlab,
            }
        }
        "otherName" => {
            let Some(upstream) = push_obj.get("upstream").and_then(Value::as_str) else {
                return PushTargetInfo::Other;
            };
            let branch = status.get("branch").and_then(Value::as_str).unwrap_or("");
            let (names, first) = remote_names(entries);
            let upstream_remote = last_value(entries, &format!("branch.{branch}.remote"));
            let remote = last_value(entries, &format!("branch.{branch}.pushremote"))
                .or_else(|| last_value(entries, "remote.pushdefault"))
                .or(upstream_remote)
                .or_else(|| {
                    if names.contains("origin") {
                        Some("origin")
                    } else if names.len() == 1 {
                        first
                    } else {
                        None
                    }
                });
            let (github, gitlab) = match remote {
                Some(r) if names.contains(r) => {
                    let (fetch, push) = remote_repositories(entries, r);
                    if push.is_known() && !push.same(&fetch) {
                        (push.github, push.gitlab)
                    } else {
                        (None, None)
                    }
                }
                _ => (None, None),
            };
            PushTargetInfo::OtherName {
                upstream: upstream.to_owned(),
                github,
                gitlab,
            }
        }
        _ => PushTargetInfo::Other,
    }
}

/// Resolves the remote provider from the wire `status` payload.
///
/// Returns `Ok(None)` when the repository has no supported GitHub/GitLab remote, or
/// `Err(super::super::HOST)` when GitLab uses custom/self-hosted settings that require Node.
pub(super) fn resolve_remote_provider(
    status: &Value,
    has_env_glab: bool,
    redact: &dyn Fn(&str) -> String,
) -> Result<Option<RemoteProvider>, &'static str> {
    if status.get("kind").and_then(Value::as_str) != Some("repo") {
        return Ok(None);
    }
    let Some(remote) = status.get("remote").and_then(Value::as_object) else {
        return Ok(None);
    };
    let provider = remote.get("provider").and_then(Value::as_str);
    match provider {
        Some("github") => {
            let Some(gh) = remote.get("github").and_then(Value::as_object) else {
                return Ok(None);
            };
            let Some(repo) = sanitize_github_repo(
                gh.get("owner").and_then(Value::as_str),
                gh.get("repo").and_then(Value::as_str),
                redact,
            ) else {
                return Ok(None);
            };
            Ok(Some(RemoteProvider::Github(repo)))
        }
        Some("gitlab") => {
            if has_env_glab {
                return Err(super::super::HOST);
            }
            let web_url = remote
                .get("webUrl")
                .and_then(Value::as_str)
                .ok_or(super::super::HOST)?;
            let Some(gl) = parse_standard_gitlab_remote(web_url) else {
                return Err(super::super::HOST);
            };
            Ok(Some(RemoteProvider::Gitlab(gl)))
        }
        _ => Ok(None),
    }
}

fn resolve_gh_base_repository(entries: &[(&str, &str)]) -> Option<GithubRepo> {
    let rank = |name: &str| -> u8 {
        if name.eq_ignore_ascii_case("upstream") {
            0
        } else if name.eq_ignore_ascii_case("github") {
            1
        } else if name.eq_ignore_ascii_case("origin") {
            2
        } else {
            3
        }
    };
    let mut remotes: Vec<(&str, GithubRepo)> = remote_urls(entries)
        .into_iter()
        .filter_map(|(name, url)| parse_github_remote(url).map(|gh| (name, gh)))
        .collect();
    remotes.sort_by_key(|(name, _)| rank(name));
    for (name, github) in &remotes {
        if let Some(resolved) = last_value(entries, &format!("remote.{name}.gh-resolved")) {
            if resolved == "base" {
                return Some(github.clone());
            }
            let stripped = resolved
                .strip_prefix("github.com/")
                .or_else(|| resolved.strip_prefix("GITHUB.COM/"))
                .unwrap_or(resolved);
            if let Some((owner, repo)) = stripped.split_once('/')
                && !repo.contains('/')
                && is_safe_slug(owner)
                && is_safe_slug(repo)
            {
                return Some(GithubRepo {
                    owner: owner.to_owned(),
                    repo: repo.to_owned(),
                });
            }
        }
    }
    remotes.into_iter().next().map(|(_, gh)| gh)
}

fn tracked_request(entries: &[(&str, &str)], branch: Option<&str>) -> Option<(&'static str, u64)> {
    let branch = branch?;
    let merge = last_value(entries, &format!("branch.{branch}.merge"))?;
    let (kind, rest) = if let Some(r) = merge.strip_prefix("refs/pull/") {
        ("pull", r)
    } else {
        (
            "merge-requests",
            merge.strip_prefix("refs/merge-requests/")?,
        )
    };
    let num_str = rest.strip_suffix("/head")?;
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = num_str.parse::<u64>().ok().filter(|&n| n >= 1)?;
    Some((kind, number))
}

struct PushedBranch {
    github: Option<GithubRepo>,
    gitlab: Option<GitLabRepo>,
    branch: String,
}

fn pushed_branch_of(
    status: &Value,
    remote_provider: &RemoteProvider,
    push_info: &PushTargetInfo,
) -> Option<PushedBranch> {
    match push_info {
        PushTargetInfo::Remote {
            branch,
            github,
            gitlab,
            ..
        } => Some(PushedBranch {
            github: github.clone(),
            gitlab: gitlab.clone(),
            branch: branch.clone(),
        }),
        PushTargetInfo::OtherName {
            upstream,
            github,
            gitlab,
        } => {
            let remote_name = status
                .get("remote")
                .and_then(|r| r.get("name"))
                .and_then(Value::as_str)?;
            let prefix = format!("{remote_name}/");
            let branch = upstream.strip_prefix(&prefix)?;
            let elsewhere = github.is_some() || gitlab.is_some();
            let (gh, gl) = if elsewhere {
                (github.clone(), gitlab.clone())
            } else {
                match remote_provider {
                    RemoteProvider::Github(g) => (Some(g.clone()), None),
                    RemoteProvider::Gitlab(g) => (None, Some(g.clone())),
                }
            };
            Some(PushedBranch {
                github: gh,
                gitlab: gl,
                branch: branch.to_owned(),
            })
        }
        PushTargetInfo::Other => None,
    }
}

pub(super) fn pull_request_lookups(
    status: &Value,
    own: &GithubRepo,
    push_info: &PushTargetInfo,
    entries: &[(&str, &str)],
) -> Vec<PullRequestLookup> {
    let branch = status.get("branch").and_then(Value::as_str);
    if let Some((_, number)) = tracked_request(entries, branch) {
        return vec![PullRequestLookup {
            repository: own.clone(),
            head: PullRequestLookupHead::Number(number),
        }];
    }
    let parent = resolve_gh_base_repository(entries).filter(|p| !p.same(own));
    let provider = RemoteProvider::Github(own.clone());
    let Some(pushed) = pushed_branch_of(status, &provider, push_info) else {
        return Vec::new();
    };
    let Some(head_gh) = pushed.github else {
        return Vec::new();
    };
    let mut lookups = Vec::new();
    for repo in std::iter::once(own).chain(parent.as_ref()) {
        lookups.push(PullRequestLookup {
            repository: repo.clone(),
            head: PullRequestLookupHead::Branch {
                name: pushed.branch.clone(),
                head_owner: head_gh.owner.clone(),
            },
        });
    }
    lookups
}

pub(super) fn merge_request_lookup(
    status: &Value,
    project: &GitLabRepo,
    push_info: &PushTargetInfo,
    entries: &[(&str, &str)],
) -> Option<MergeRequestLookup> {
    let branch = status.get("branch").and_then(Value::as_str)?;
    let oid = status.get("oid").and_then(Value::as_str)?;
    if oid.is_empty() || status.get("detached").and_then(Value::as_bool) != Some(false) {
        return None;
    }
    let provider = RemoteProvider::Gitlab(project.clone());
    let pushed = pushed_branch_of(status, &provider, push_info);
    let (target_branch, mut cross_project) = match pushed {
        Some(PushedBranch {
            gitlab: Some(gl),
            branch: pushed_branch,
            ..
        }) => (pushed_branch, Some(!project.same(&gl))),
        _ => (branch.to_owned(), None),
    };
    if tracked_request(entries, Some(branch)).is_some() {
        cross_project = None;
    }
    Some(MergeRequestLookup {
        project: project.clone(),
        branch: target_branch,
        cross_project,
    })
}

fn parse_github_remote(url: &str) -> Option<GithubRepo> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let (host, path) = if let Some((_, rest)) = split_scheme_url(trimmed) {
        let (authority, path) = rest
            .find('/')
            .map_or((rest, ""), |i| (&rest[..i], &rest[i..]));
        let no_user = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = match no_user.rfind(':') {
            Some(i) if no_user[i + 1..].bytes().all(|b| b.is_ascii_digit()) => &no_user[..i],
            _ => no_user,
        };
        (host, path)
    } else {
        let (before, after) = trimmed.split_once(':')?;
        if after.is_empty()
            || after.starts_with("//")
            || before.contains('/')
            || before.contains('\\')
        {
            return None;
        }
        let host = match before.split_once('@') {
            Some((u, h)) if !u.is_empty() && !h.is_empty() && !h.contains('@') => h,
            None if !before.is_empty() => before,
            _ => return None,
        };
        (host, after)
    };
    let lower = host.to_ascii_lowercase();
    if !matches!(
        lower.as_str(),
        "github.com" | "www.github.com" | "ssh.github.com"
    ) {
        return None;
    }
    let s = path.strip_prefix('/').unwrap_or(path);
    let s = s.strip_suffix('/').unwrap_or(s);
    let (owner, raw_repo) = s.split_once('/')?;
    if raw_repo.contains('/') {
        return None;
    }
    let repo = raw_repo.strip_suffix(".git").unwrap_or(raw_repo);
    if !is_safe_slug(owner) || !is_safe_slug(repo) {
        return None;
    }
    Some(GithubRepo {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}

fn parse_standard_gitlab_remote(url: &str) -> Option<GitLabRepo> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let (host, path, scheme) = if let Some((scheme, rest)) = split_scheme_url(trimmed) {
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("ssh") {
            return None;
        }
        let (authority, path) = rest
            .find('/')
            .map_or((rest, ""), |i| (&rest[..i], &rest[i..]));
        if authority.ends_with(':') {
            return None;
        }
        let no_user = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let (host, port) = match no_user.rfind(':') {
            Some(i) if no_user[i + 1..].bytes().all(|b| b.is_ascii_digit()) => {
                (&no_user[..i], Some(&no_user[i + 1..]))
            }
            _ => (no_user, None),
        };
        if scheme.eq_ignore_ascii_case("https") && port.is_some() {
            return None;
        }
        (host, path, Some(scheme))
    } else {
        let b = trimmed.as_bytes();
        if (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'/' | b'\\'))
            || trimmed.contains('\\')
            || trimmed.starts_with(['/', '.', ':'])
        {
            return None;
        }
        let (before, after) = trimmed.split_once(':')?;
        if after.is_empty() || after.starts_with("//") || before.contains('/') {
            return None;
        }
        let host = match before.split_once('@') {
            Some((u, h)) if !u.is_empty() && !h.is_empty() && !h.contains('@') => h,
            None if !before.is_empty() => before,
            _ => return None,
        };
        (host, after, None)
    };
    let lower = host.to_ascii_lowercase();
    if !matches!(
        lower.as_str(),
        "gitlab.com" | "www.gitlab.com" | "altssh.gitlab.com"
    ) {
        return None;
    }
    let _ = scheme;
    if path.contains('?') || path.contains('#') || path.contains("//") {
        return None;
    }
    let s = path.strip_prefix('/').unwrap_or(path);
    let s = s.strip_suffix('/').unwrap_or(s);
    let segs: Vec<&str> = s.split('/').collect();
    if !(2..=MAX_GITLAB_PATH_SEGMENTS).contains(&segs.len()) {
        return None;
    }
    let mut normalized = Vec::with_capacity(segs.len());
    for (idx, &raw) in segs.iter().enumerate() {
        let is_last = idx + 1 == segs.len();
        let has_git_ext =
            |v: &str| v.len() >= 4 && v.as_bytes()[v.len() - 4..].eq_ignore_ascii_case(b".git");
        let seg = if is_last && has_git_ext(raw) {
            &raw[..raw.len() - 4]
        } else {
            raw
        };
        if !is_valid_gitlab_segment(seg) || (!is_last && has_git_ext(seg)) {
            return None;
        }
        normalized.push(seg);
    }
    let repo = (*normalized.last()?).to_owned();
    let namespace = normalized[..normalized.len() - 1].join("/");
    let full_path = format!("{namespace}/{repo}");
    Some(GitLabRepo {
        host: "gitlab.com".to_owned(),
        web_origin: "https://gitlab.com".to_owned(),
        glab_host: "gitlab.com".to_owned(),
        namespace,
        repo,
        full_path,
    })
}

fn split_scheme_url(raw: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = raw.split_once("://")?;
    let first = scheme.as_bytes().first()?;
    if !first.is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
    {
        return None;
    }
    Some((scheme, rest))
}

fn sanitize_github_repo(
    owner: Option<&str>,
    repo: Option<&str>,
    redact: &dyn Fn(&str) -> String,
) -> Option<GithubRepo> {
    let owner = owner?;
    let repo = repo?;
    if !is_github_login(owner) || !is_repository_name(repo) {
        return None;
    }
    if redact(owner) != owner || redact(repo) != repo {
        return None;
    }
    Some(GithubRepo {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}

pub(super) fn is_safe_slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_github_login(s: &str) -> bool {
    let b = s.strip_suffix("[bot]").unwrap_or(s).as_bytes();
    (1..=100).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

pub(super) fn is_repository_name(name: &str) -> bool {
    let b = name.as_bytes();
    name != "."
        && name != ".."
        && (1..=100).contains(&b.len())
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_' || b[0] == b'.')
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

pub(super) fn is_valid_gitlab_segment(seg: &str) -> bool {
    let b = seg.as_bytes();
    !seg.is_empty()
        && !matches!(seg, "." | ".." | "-")
        && !seg.ends_with('.')
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'+' | b'-'))
}

pub(super) fn is_valid_gitlab_origin(origin: &str) -> bool {
    let Some((scheme, rest)) = split_scheme_url(origin) else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return false;
    }
    if rest.is_empty() || rest.contains('/') {
        return false;
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (rest, None),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return false;
    }
    port.is_none_or(|p| (1..=5).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn is_valid_gitlab_path(path: &str) -> bool {
    let segs: Vec<&str> = path.split('/').collect();
    segs.len() >= 2
        && segs.iter().all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
}

pub(super) fn is_valid_tag_name(name: &str) -> bool {
    is_valid_ref_name(name, MAX_TAG_NAME_LENGTH)
}

pub(super) fn is_valid_branch_name(name: &str) -> bool {
    is_valid_ref_name(name, MAX_BRANCH_NAME_LENGTH)
}

fn is_valid_ref_name(name: &str, max_u16_len: usize) -> bool {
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

pub(super) fn parse_github_pr_url(url: &str) -> Option<(String, String, u64)> {
    let rest = url.strip_prefix("https://github.com/")?;
    let mut parts = rest.split('/');
    let (Some(owner), Some(repo), Some("pull"), Some(num_str), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return None;
    };
    if !is_safe_slug(owner)
        || !is_safe_slug(repo)
        || num_str.is_empty()
        || !num_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let number = num_str.parse::<u64>().ok().filter(|&n| n >= 1)?;
    Some((owner.to_owned(), repo.to_owned(), number))
}

pub(super) fn canonical_check_run_url(
    raw: Option<&str>,
    repo_web_url: Option<&str>,
    redact: &dyn Fn(&str) -> String,
) -> Option<String> {
    let raw = raw?;
    let repo_url = repo_web_url?;
    if raw.is_empty() || raw.len() > MAX_CHECK_RUN_URL_BYTES {
        return None;
    }
    if raw
        .bytes()
        .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'?' | b'#' | b'\\'))
    {
        return None;
    }
    let (scheme, rest) = split_scheme_url(raw)?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let slash = rest.find('/')?;
    let authority = &rest[..slash];
    let path = &rest[slash..];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if path.split('/').any(|s| matches!(s, "." | "..")) {
        return None;
    }
    let lower_auth = authority.to_ascii_lowercase();
    let normalized_auth = lower_auth.strip_suffix(":443").unwrap_or(&lower_auth);
    let href = format!("https://{normalized_auth}{path}");
    let prefix = format!("{repo_url}/");
    if !href.starts_with(&prefix) {
        return None;
    }
    (redact(&href) == href).then_some(href)
}

pub(super) fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}
