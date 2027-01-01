//! Git remote, push target, pull/merge request lookup, and canonical URL helpers.
//!
//! Mirrors `src/agent-host/git/parse.ts`, `src/agent-host/git/pull-request-target.ts`,
//! `src/shared/git.ts`, and `native/desktop/preview/live-git-pr.ts`.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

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
pub(in crate::desktop::git) struct GitLabRepo {
    pub(in crate::desktop::git) host: String,
    pub(in crate::desktop::git) web_origin: String,
    pub(in crate::desktop::git) glab_host: String,
    pub(in crate::desktop::git) namespace: String,
    pub(in crate::desktop::git) repo: String,
    pub(in crate::desktop::git) full_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::desktop::git) struct KnownGitlabHost {
    pub(in crate::desktop::git) host: String,
    pub(in crate::desktop::git) host_port: Option<String>,
    pub(in crate::desktop::git) web_origin: Option<String>,
    pub(in crate::desktop::git) glab_host: Option<String>,
}

impl GitLabRepo {
    pub(in crate::desktop::git) fn web_url(&self) -> String {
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

fn parse_repo_pair(url: &str, known_gitlab: &[KnownGitlabHost]) -> RemoteRepoPair {
    RemoteRepoPair {
        github: parse_github_remote(url),
        gitlab: parse_gitlab_remote(url, known_gitlab),
    }
}

fn first_known(urls: &[&str], known_gitlab: &[KnownGitlabHost]) -> RemoteRepoPair {
    for url in urls {
        let parsed = parse_repo_pair(url, known_gitlab);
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
    let known_gitlab = collect_known_gitlab_hosts(None);
    let url_key = format!("remote.{remote}.url");
    let push_key = format!("remote.{remote}.pushurl");
    let urls = config_values(entries, &url_key);
    let fetch = urls
        .first()
        .map(|u| parse_repo_pair(u, &known_gitlab))
        .unwrap_or_default();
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
            let known = first_known(&[&rewritten, url], &known_gitlab);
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
                (rewritten != url).then(|| first_known(&[&rewritten, url], &known_gitlab))
            })
            .collect();
    }
    if pushes.is_empty() {
        pushes = urls
            .iter()
            .map(|&url| {
                let rewritten = rewrite_url(entries, url, "insteadof");
                first_known(&[url, &rewritten], &known_gitlab)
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
/// Returns `Ok(None)` when the repository has no supported GitHub/GitLab remote.
pub(super) fn resolve_remote_provider(
    status: &Value,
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
            let Some(web_url) = remote.get("webUrl").and_then(Value::as_str) else {
                return Ok(None);
            };
            Ok(parse_gitlab_web_url(web_url).map(RemoteProvider::Gitlab))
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

const EXCLUDED_NON_GITLAB_HOSTS: &[&str] = &[
    "github.com",
    "bitbucket.org",
    "dev.azure.com",
    "ssh.dev.azure.com",
    "gitee.com",
    "codeberg.org",
    "sr.ht",
    "sourceforge.net",
    "source.developers.google.com",
    "launchpad.net",
    "git.launchpad.net",
];

const EXCLUDED_NON_GITLAB_SUFFIXES: &[&str] = &[
    ".github.com",
    ".bitbucket.org",
    ".visualstudio.com",
    ".gitee.com",
    ".sr.ht",
    ".sourceforge.net",
    ".sf.net",
    ".amazonaws.com",
];

fn is_excluded_non_gitlab_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    EXCLUDED_NON_GITLAB_HOSTS.contains(&lower.as_str())
        || EXCLUDED_NON_GITLAB_SUFFIXES
            .iter()
            .any(|suffix| lower.ends_with(suffix))
}

fn is_default_gitlab_host(host: &str) -> bool {
    host.split(['.', '-'])
        .any(|part| part.eq_ignore_ascii_case("gitlab"))
}

fn canonical_gitlab_host(host: &str) -> String {
    let lower = host.to_ascii_lowercase();
    if matches!(lower.as_str(), "www.gitlab.com" | "altssh.gitlab.com") {
        "gitlab.com".to_owned()
    } else {
        lower
    }
}

fn is_valid_hostname(host: &str) -> bool {
    if host.len() <= 1 {
        return false;
    }
    if host.starts_with('[') && host.ends_with(']') {
        let inner = &host[1..host.len() - 1];
        return !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'));
    }
    host.split('.').all(|label| {
        let b = label.as_bytes();
        !b.is_empty()
            && b[0].is_ascii_alphanumeric()
            && b[b.len() - 1].is_ascii_alphanumeric()
            && b.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'-')
    })
}

fn parse_valid_port(port: &str) -> Option<&str> {
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = port.parse::<u16>().ok()?;
    (n >= 1).then_some(port)
}

fn split_host_and_port(authority: &str) -> Option<(&str, Option<&str>)> {
    let no_user = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if no_user.is_empty() {
        return None;
    }
    if let Some(rest) = no_user.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &no_user[..=end + 1];
        let tail = &rest[end + 1..];
        if tail.is_empty() {
            return Some((host, None));
        }
        let port = tail.strip_prefix(':')?;
        return Some((host, Some(parse_valid_port(port)?)));
    }
    match no_user.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Some((host, Some(parse_valid_port(port)?))),
        Some(_) => None,
        None => Some((no_user, None)),
    }
}

pub(in crate::desktop::git) fn parse_known_gitlab_host(raw: &str) -> Option<KnownGitlabHost> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let (has_scheme, scheme, rest) = if let Some((s, r)) = split_scheme_url(trimmed) {
        if !s.eq_ignore_ascii_case("https") && !s.eq_ignore_ascii_case("http") {
            return None;
        }
        (
            true,
            if s.eq_ignore_ascii_case("http") {
                "http"
            } else {
                "https"
            },
            r,
        )
    } else {
        (false, "https", trimmed)
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let (raw_host, port) = split_host_and_port(authority)?;
    let host = canonical_gitlab_host(raw_host);
    if !is_valid_hostname(&host) || is_excluded_non_gitlab_host(&host) {
        return None;
    }
    let host_port = port.map(|p| format!("{host}:{p}"));
    let (web_origin, glab_host) = if has_scheme || port.is_some() {
        let origin = format!("{scheme}://{}", host_port.as_deref().unwrap_or(&host));
        let gh = if scheme == "https" && port.is_none() {
            host.clone()
        } else {
            origin.clone()
        };
        (Some(origin), Some(gh))
    } else {
        (None, None)
    };
    Some(KnownGitlabHost {
        host,
        host_port,
        web_origin,
        glab_host,
    })
}

fn parse_glab_config_hosts(yaml: &str) -> Vec<KnownGitlabHost> {
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |entry: Option<KnownGitlabHost>| {
        if let Some(e) = entry {
            let key = format!("{}\0{}", e.host, e.host_port.as_deref().unwrap_or(""));
            if seen.insert(key) {
                results.push(e);
            }
        }
    };

    let unquote = |raw: &str| -> String {
        let s = raw.trim();
        let no_comment = if !s.starts_with(['"', '\'']) {
            s.split('#').next().unwrap_or(s).trim()
        } else {
            s
        };
        if no_comment.len() >= 2
            && ((no_comment.starts_with('"') && no_comment.ends_with('"'))
                || (no_comment.starts_with('\'') && no_comment.ends_with('\'')))
        {
            no_comment[1..no_comment.len() - 1].trim().to_owned()
        } else {
            no_comment.to_owned()
        }
    };

    let mut in_hosts = false;
    let mut hosts_indent = 0usize;
    let mut current_host_key: Option<(String, usize, Option<String>, Option<String>)> = None;

    let flush_current = |cur: &mut Option<(String, usize, Option<String>, Option<String>)>,
                         push: &mut dyn FnMut(Option<KnownGitlabHost>)| {
        let Some((raw_key, _, proto_opt, api_host_opt)) = cur.take() else {
            return;
        };
        let Some(base) = parse_known_gitlab_host(&raw_key) else {
            return;
        };
        let protocol = if proto_opt
            .as_deref()
            .is_some_and(|p| p.eq_ignore_ascii_case("http"))
        {
            "http"
        } else {
            "https"
        };
        let api_host = api_host_opt.as_deref().and_then(parse_known_gitlab_host);
        let has_explicit_scheme = raw_key.trim().get(..8).is_some_and(|p| {
            p.to_ascii_lowercase().starts_with("http://")
                || p.to_ascii_lowercase().starts_with("https://")
        });
        let glab_host = if has_explicit_scheme {
            base.glab_host.clone().unwrap_or_else(|| base.host.clone())
        } else if protocol == "http" {
            format!("http://{}", base.host_port.as_deref().unwrap_or(&base.host))
        } else if let Some(ref hp) = base.host_port {
            format!("https://{hp}")
        } else {
            base.host.clone()
        };
        let web_target = api_host
            .as_ref()
            .map(|a| a.host_port.as_deref().unwrap_or(&a.host))
            .unwrap_or_else(|| base.host_port.as_deref().unwrap_or(&base.host));
        let web_origin = format!("{protocol}://{web_target}");
        push(Some(KnownGitlabHost {
            host: base.host,
            host_port: base.host_port,
            web_origin: Some(web_origin),
            glab_host: Some(glab_host),
        }));
    };

    for raw_line in yaml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.bytes().take_while(|&b| b == b' ').count();
        if in_hosts && indent <= hosts_indent {
            flush_current(&mut current_host_key, &mut push);
            in_hosts = false;
        }
        if !in_hosts {
            if let Some((k, v)) = trimmed.split_once(':') {
                let key = unquote(k);
                let val = unquote(v);
                if key == "hosts" && val.is_empty() {
                    in_hosts = true;
                    hosts_indent = indent;
                } else if key == "host" && !val.is_empty() {
                    push(parse_known_gitlab_host(&val));
                }
            }
            continue;
        }
        if let Some((_, entry_indent, ref mut proto, ref mut api_host)) = current_host_key {
            if indent > entry_indent {
                if let Some((k, v)) = trimmed.split_once(':') {
                    let key = unquote(k);
                    let val = unquote(v);
                    if key == "api_protocol" && !val.is_empty() {
                        *proto = Some(val);
                    } else if key == "api_host" && !val.is_empty() {
                        *api_host = Some(val);
                    }
                }
                continue;
            }
            flush_current(&mut current_host_key, &mut push);
        }
        if let Some(raw_key) = trimmed.strip_suffix(':') {
            let key = unquote(raw_key);
            if !key.is_empty() {
                current_host_key = Some((key, indent, None, None));
            }
        }
    }
    flush_current(&mut current_host_key, &mut push);
    results
}

pub(in crate::desktop::git) fn collect_known_gitlab_hosts(
    common_dir: Option<&Path>,
) -> Vec<KnownGitlabHost> {
    let mut hosts = Vec::new();
    for var in ["GITLAB_HOST", "GITLAB_URI"] {
        if let Ok(raw) = std::env::var(var)
            && let Some(parsed) = parse_known_gitlab_host(&raw)
        {
            hosts.push(parsed);
        }
    }
    let mut config_paths: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("GLAB_CONFIG_DIR").filter(|v| !v.is_empty()) {
        config_paths.push(PathBuf::from(dir).join("config.yml"));
    }
    if let Some(common) = common_dir {
        config_paths.push(common.join("glab-cli").join("config.yml"));
    }
    for cfg in config_paths {
        if let Ok(Some(text)) = super::super::command::read_bounded_utf8(&cfg, 256 * 1024) {
            hosts.extend(parse_glab_config_hosts(&text));
        }
    }
    hosts
}

fn parse_gitlab_path_segments(path: &str) -> Option<(String, String, String)> {
    if path.is_empty() || path.contains('?') || path.contains('#') || path.contains("//") {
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
    Some((namespace, repo, full_path))
}

/// Parses a `gitlab.com` or self-hosted GitLab remote URL (HTTPS, HTTP, SSH, or SCP),
/// matching `parseGitlabRemote` in `src/agent-host/git/parse.ts`.
pub(in crate::desktop::git) fn parse_gitlab_remote(
    url: &str,
    known_hosts: &[KnownGitlabHost],
) -> Option<GitLabRepo> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let (raw_host, raw_path, is_ssh, scheme_for_web, web_port) =
        if let Some((scheme, rest)) = split_scheme_url(trimmed) {
            let lower_scheme = scheme.to_ascii_lowercase();
            if !matches!(lower_scheme.as_str(), "http" | "https" | "ssh") {
                return None;
            }
            let path_start = rest.find(['/', '?', '#'])?;
            if !rest[path_start..].starts_with('/') {
                return None;
            }
            let authority = &rest[..path_start];
            let path = &rest[path_start..];
            if authority.trim_end().ends_with(':')
                || path.contains("//")
                || path.split('/').any(|s| matches!(s, "." | ".."))
            {
                return None;
            }
            let (host, port) = split_host_and_port(authority)?;
            let is_ssh = lower_scheme == "ssh";
            let scheme_for_web = if lower_scheme == "http" {
                "http"
            } else {
                "https"
            };
            let web_port = if is_ssh { None } else { port };
            (host, path, is_ssh, scheme_for_web, web_port)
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
            if after.is_empty()
                || after.starts_with("//")
                || before.contains('/')
                || after.contains("//")
                || after.split('/').any(|s| matches!(s, "." | ".."))
            {
                return None;
            }
            let host = match before.split_once('@') {
                Some((u, h)) if !u.is_empty() && !h.is_empty() && !h.contains('@') => h,
                None if !before.is_empty() => before,
                _ => return None,
            };
            (host, after, true, "https", None)
        };

    let host = canonical_gitlab_host(raw_host);
    if !is_valid_hostname(&host) || is_excluded_non_gitlab_host(&host) {
        return None;
    }

    let mut by_host: HashMap<&str, &KnownGitlabHost> = HashMap::new();
    let mut by_host_port: HashMap<String, &KnownGitlabHost> = HashMap::new();
    for item in known_hosts {
        if is_excluded_non_gitlab_host(&item.host) {
            continue;
        }
        by_host.entry(item.host.as_str()).or_insert(item);
        if let Some(ref hp) = item.host_port {
            by_host_port.entry(hp.to_ascii_lowercase()).or_insert(item);
        }
    }
    let matched_known = web_port
        .and_then(|p| by_host_port.get(&format!("{host}:{p}")).copied())
        .or_else(|| by_host.get(host.as_str()).copied());
    if !is_default_gitlab_host(&host) && matched_known.is_none() {
        return None;
    }

    let (namespace, repo, full_path) = parse_gitlab_path_segments(raw_path)?;
    let (web_origin, glab_host) = if !is_ssh {
        let host_with_port = match web_port {
            Some(p) => format!("{host}:{p}"),
            None => host.clone(),
        };
        let origin = format!("{scheme_for_web}://{host_with_port}");
        let gh = if scheme_for_web == "https" && web_port.is_none() {
            host.clone()
        } else {
            origin.clone()
        };
        (origin, gh)
    } else {
        let origin = matched_known
            .and_then(|k| k.web_origin.clone())
            .unwrap_or_else(|| format!("https://{host}"));
        let gh = matched_known
            .and_then(|k| k.glab_host.clone())
            .unwrap_or_else(|| host.clone());
        (origin, gh)
    };

    Some(GitLabRepo {
        host,
        web_origin,
        glab_host,
        namespace,
        repo,
        full_path,
    })
}

/// Parses a GitLab web URL from an already-classified `provider: "gitlab"` status entry.
/// Accepts custom domains without requiring `"gitlab"` in the hostname.
pub(super) fn parse_gitlab_web_url(web_url: &str) -> Option<GitLabRepo> {
    let known = parse_known_gitlab_host(web_url)?;
    parse_gitlab_remote(web_url, &[known])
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
