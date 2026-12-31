//! Native desktop pull/merge request inspection, merge, creation, and repository publishing.
//!
//! Mirrors `pr`, `mergeOptions`, `mergePr`, `createPr`, and `publishRepo` in
//! `native/desktop/preview/live-git.ts`, `native/desktop/preview/live-git-pr.ts`, and
//! `src/agent-host/git/` (`github.ts`, `gitlab.ts`, `gh.ts`, `glab.ts`, `merge.ts`,
//! `operations.ts`, `pull-request-actions.ts`, `pull-request-target.ts`).

mod merge;
mod model;
mod remote;
#[cfg(test)]
mod tests;

use merge::{
    MERGE_RECHECK_MS, MergeOutcome, MergeTarget, merge_pull_request, read_merge_snapshot,
    sanitize_merge_options,
};
use model::{
    GhAuthStatus, MAX_PR_BODY_CHARS, MAX_PR_TITLE_CHARS, MergeMethod, MergeOptions,
    PULL_REQUEST_FIELDS, PULL_REQUEST_LIST_FIELDS, PrBlockReason, PrExpected, PrState, PullRequest,
    canonical_pr_url, classify_gh_auth_json, classify_gh_auth_plain, collect_base_choices,
    create_block_reason, expected_from_status, has_mr_pipeline_field, is_matching_mr_payload,
    is_same_pr_branch, map_github_pull_request, map_gitlab_merge_request, merge_mr_payloads,
    needs_push_before_create_pr, pick_github_pr_url_from_list, pick_gitlab_mr_entry,
    pull_request_for_pane, pull_request_url_in, suggest_pr_branch_name,
};
use remote::{
    GithubRepo, PullRequestLookup, PullRequestLookupHead, PushTargetInfo, RemoteProvider,
    is_repository_name, is_valid_tag_name, merge_request_lookup, parse_config_entries,
    pull_request_lookups, resolve_push_target_info, resolve_remote_provider,
};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const AUTH_REQUIRED: &str = "auth_required";
const CONFLICT: &str = "conflict";
const REQUEST_FAILED: &str = "request_failed";
const MAX_USED_PR_TOKENS: usize = 500;

#[derive(Default)]
struct UsedTokens {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl UsedTokens {
    fn contains(&self, token: &str) -> bool {
        self.set.contains(token)
    }

    fn record(&mut self, token: String) {
        if self.set.contains(&token) {
            return;
        }
        while self.order.len() >= MAX_USED_PR_TOKENS {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            }
        }
        self.set.insert(token.clone());
        self.order.push_back(token);
    }
}

fn global_used_tokens() -> &'static Mutex<UsedTokens> {
    static USED: OnceLock<Mutex<UsedTokens>> = OnceLock::new();
    USED.get_or_init(|| Mutex::new(UsedTokens::default()))
}

#[derive(Default)]
pub(super) struct PullRequests {
    bases: HashSet<String>,
    target: Option<PrExpected>,
    create_allowed: bool,
    confirm_token: Option<String>,
    current_pr_url: Option<String>,
    current_pr_state: Option<PrState>,
    current_pr_target: Option<MergeTarget>,
    merge_options: Option<MergeOptions>,
}

impl PullRequests {
    pub(super) fn resume(&self) -> Option<Value> {
        self.create_allowed.then_some(())?;
        Some(
            json!({"expected":self.target.as_ref()?.to_json(), "bases":self.bases, "token":self.confirm_token}),
        )
    }

    pub(super) fn open_pr(&self) -> Option<Value> {
        if self.current_pr_state != Some(PrState::Open) {
            return None;
        }
        let mut seed = json!({"url":self.current_pr_url.as_ref()?});
        if let Some(options) = &self.merge_options
            && options.blocker.is_none()
            && options.head_oid.is_some()
        {
            seed["merge"] = json!({"base": options.base, "headOid": options.head_oid,
                "methods":options.methods.iter().map(|m|m.as_str()).collect::<Vec<_>>()});
        }
        Some(seed)
    }

    /// Handles `pr`, `mergeOptions`, `mergePr`, `createPr`, and `publishRepo` for a desktop view.
    pub(super) fn handle(
        &mut self,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let has_env_glab = ["GITLAB_HOST", "GITLAB_URI", "GLAB_CONFIG_DIR"]
            .iter()
            .any(|k| std::env::var_os(k).is_some());
        let env = ProdEnv { has_env_glab };
        self.handle_with(&env, root, status, data)
    }

    /// Canonical URL of the pull/merge request shown in the current view, if any.
    pub(super) fn url(&self) -> Option<&str> {
        self.current_pr_url.as_deref()
    }

    /// Whether `base` is allowed for `prDraft` on this view.
    ///
    /// Matches `live-git.ts`: unrestricted until `pr` populates `bases`, then restricted to them.
    pub(super) fn allows_base(&self, base: &str) -> bool {
        self.bases.is_empty() || self.bases.contains(base)
    }

    fn clear(&mut self) {
        self.bases.clear();
        self.target = None;
        self.create_allowed = false;
        self.confirm_token = None;
        self.current_pr_url = None;
        self.current_pr_state = None;
        self.current_pr_target = None;
        self.merge_options = None;
    }

    fn handle_with<E: PrEnv>(
        &mut self,
        env: &E,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let action = data
            .get("action")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        match action {
            "pr" => self.handle_pr(env, root, status, data),
            "mergeOptions" => self.handle_merge_options(env, root, status, data),
            "mergePr" => self.handle_merge_pr(env, root, status, data),
            "createPr" => self.handle_create_pr(env, root, status, data),
            "publishRepo" => self.handle_publish_repo(env, root, status, data),
            _ => Err(super::HOST),
        }
    }

    fn handle_pr<E: PrEnv>(
        &mut self,
        env: &E,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        env.fields(data, &[], &[])?;
        self.clear();

        let redact_fn = |s: &str| env.redact(s);
        let is_oid_fn = |s: &str| env.is_oid(s);

        let Some(remote_provider) =
            resolve_remote_provider(status, env.has_env_glab(), &redact_fn)?
        else {
            return Ok(json!({ "kind": "unsupported" }));
        };

        match &remote_provider {
            RemoteProvider::Github(gh_repo) => {
                match probe_gh_auth(env, root) {
                    GhProbe::Ready => {}
                    GhProbe::NotInstalled => {
                        return Ok(tool_unavailable(
                            "github",
                            "notInstalled",
                            "gh auth login",
                            None,
                        ));
                    }
                    GhProbe::SignedOut {
                        invalid_token_variable,
                    } => {
                        return Ok(tool_unavailable(
                            "github",
                            "signedOut",
                            "gh auth login",
                            invalid_token_variable,
                        ));
                    }
                }

                let config_raw = env.run_git(root, &["config", "-z", "--list"])?;
                let config = parse_config_entries(&config_raw);
                let push_info = resolve_push_target_info(status, &config);

                let found = if is_committed_branch(status, &is_oid_fn) {
                    let lookups = pull_request_lookups(status, gh_repo, &push_info, &config);
                    match find_current_github_pr(env, root, status, gh_repo, &lookups) {
                        Ok(pr) => pr,
                        Err("tool_missing") => {
                            return Ok(tool_unavailable(
                                "github",
                                "notInstalled",
                                "gh auth login",
                                None,
                            ));
                        }
                        Err("auth_required") => {
                            return Ok(tool_unavailable(
                                "github",
                                "signedOut",
                                "gh auth login",
                                None,
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                } else {
                    None
                };

                if let Some(pr) = found {
                    self.record_current_pr(&pr, &remote_provider, &redact_fn);
                    return Ok(pull_request_for_pane(
                        &pr,
                        &remote_provider,
                        &is_oid_fn,
                        &redact_fn,
                    ));
                }

                let branch_list = env.read_branches(root)?;
                self.build_github_none_view(
                    env,
                    status,
                    gh_repo,
                    &remote_provider,
                    &push_info,
                    &branch_list,
                )
            }
            RemoteProvider::Gitlab(gl_repo) => {
                let login_cmd = gl_repo.login_command(&redact_fn);
                match env.forge(root, "glab", &["--version"], None) {
                    Ok(_) => {}
                    Err("tool_missing") => {
                        return Ok(tool_unavailable("gitlab", "notInstalled", &login_cmd, None));
                    }
                    Err("auth_required") => {
                        return Ok(tool_unavailable("gitlab", "signedOut", &login_cmd, None));
                    }
                    Err(_) => {}
                }

                let config_raw = env.run_git(root, &["config", "-z", "--list"])?;
                let config = parse_config_entries(&config_raw);
                let push_info = resolve_push_target_info(status, &config);

                let found = if let Some(lookup) =
                    merge_request_lookup(status, gl_repo, &push_info, &config)
                {
                    match find_current_gitlab_mr(env, root, &lookup) {
                        Ok(mr) => mr,
                        Err("tool_missing") => {
                            return Ok(tool_unavailable(
                                "gitlab",
                                "notInstalled",
                                &login_cmd,
                                None,
                            ));
                        }
                        Err("auth_required") => {
                            return Ok(tool_unavailable("gitlab", "signedOut", &login_cmd, None));
                        }
                        Err(e) => return Err(e),
                    }
                } else {
                    None
                };

                if let Some(pr) = found {
                    self.record_current_pr(&pr, &remote_provider, &redact_fn);
                    return Ok(pull_request_for_pane(
                        &pr,
                        &remote_provider,
                        &is_oid_fn,
                        &redact_fn,
                    ));
                }

                Ok(build_gitlab_none_view(status, &remote_provider, &redact_fn))
            }
        }
    }

    fn record_current_pr(
        &mut self,
        pr: &PullRequest,
        remote_provider: &RemoteProvider,
        redact: &dyn Fn(&str) -> String,
    ) {
        if let Some(safe_url) = canonical_pr_url(pr, remote_provider, redact) {
            let gitlab = match remote_provider {
                RemoteProvider::Gitlab(gl) => Some(gl.clone()),
                RemoteProvider::Github(_) => None,
            };
            self.current_pr_url = Some(safe_url.clone());
            self.current_pr_state = Some(pr.state);
            self.current_pr_target = Some(MergeTarget {
                provider: pr.provider,
                url: safe_url,
                owner: pr.owner.clone(),
                repo: pr.repo.clone(),
                number: pr.number,
                gitlab,
            });
        }
    }

    fn build_github_none_view<E: PrEnv>(
        &mut self,
        env: &E,
        status: &Value,
        gh_repo: &GithubRepo,
        remote_provider: &RemoteProvider,
        push_info: &PushTargetInfo,
        branch_list: &Value,
    ) -> Result<Value, &'static str> {
        let redact_fn = |s: &str| env.redact(s);
        let is_oid_fn = |s: &str| env.is_oid(s);

        let base_choices = collect_base_choices(status, branch_list, &redact_fn);
        for base in &base_choices {
            self.bases.insert(base.clone());
        }
        let block_reason = create_block_reason(status, remote_provider, push_info, &is_oid_fn);
        let target = expected_from_status(status, gh_repo, push_info, &is_oid_fn, &redact_fn);
        let head_ref = target
            .as_ref()
            .map(|t| t.head_ref.as_str())
            .or_else(|| status.get("branch").and_then(Value::as_str))
            .unwrap_or("");
        let preferred_base = base_choices
            .iter()
            .find(|b| !is_same_pr_branch(remote_provider, push_info, b, head_ref))
            .or_else(|| base_choices.first())
            .cloned();
        let can_create = block_reason.is_none() && target.is_some() && !base_choices.is_empty();
        let confirm_token = if can_create {
            Some(env.issue_token()?)
        } else {
            None
        };
        self.target = target.clone();
        self.create_allowed = can_create;
        self.confirm_token = confirm_token.clone();

        let tracked = status.get("tracked").and_then(Value::as_u64).unwrap_or(0);
        let untracked = status.get("untracked").and_then(Value::as_u64).unwrap_or(0);
        let conflicts = status.get("conflicts").and_then(Value::as_u64).unwrap_or(0);
        let uncommitted_count = tracked.saturating_add(untracked);
        let committable_count = match status.get("files").and_then(Value::as_array) {
            Some(files)
                if !files.is_empty()
                    || status.get("omitted").and_then(Value::as_u64).unwrap_or(0) > 0 =>
            {
                let total = (files.len() as u64)
                    .saturating_add(status.get("omitted").and_then(Value::as_u64).unwrap_or(0));
                total.saturating_sub(conflicts)
            }
            _ => uncommitted_count,
        };
        let ahead_count = status
            .get("upstream")
            .and_then(|u| u.get("ahead"))
            .and_then(Value::as_u64)
            .or_else(|| {
                status
                    .get("base")
                    .and_then(|b| b.get("ahead"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(0);
        let pushes_first = can_create && needs_push_before_create_pr(status, push_info);
        let raw_default = status.get("defaultBranch").and_then(Value::as_str);
        let default_branch = raw_default.map(|d| env.redact(d));
        let is_default_branch =
            raw_default.is_some() && status.get("branch").and_then(Value::as_str) == raw_default;
        let is_stale = status.get("kind").and_then(Value::as_str) == Some("stale");
        let has_operation = status.get("operation").is_some_and(|v| !v.is_null());
        let can_guide_default = is_default_branch
            && !is_stale
            && conflicts == 0
            && !has_operation
            && (committable_count > 0 || ahead_count > 0);
        let suggested_branch = if can_guide_default {
            let local_names: Vec<&str> = branch_list
                .get("branches")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|b| b.get("remote").and_then(Value::as_bool) == Some(false))
                .filter_map(|b| b.get("name").and_then(Value::as_str))
                .collect();
            Some(env.redact(&suggest_pr_branch_name(status, &local_names)))
        } else {
            None
        };

        Ok(json!({
            "kind": "none",
            "provider": "github",
            "canCreate": can_create,
            "blockReason": block_reason.map(PrBlockReason::as_str),
            "defaultBase": preferred_base,
            "baseChoices": base_choices,
            "target": target.as_ref().map(PrExpected::to_json),
            "confirmToken": confirm_token,
            "uncommittedCount": uncommitted_count,
            "committableCount": committable_count,
            "aheadCount": ahead_count,
            "pushesFirst": pushes_first,
            "defaultBranch": default_branch,
            "isDefaultBranch": is_default_branch,
            "canGuideDefault": can_guide_default,
            "suggestedBranch": suggested_branch,
            "remoteWebUrl": remote_provider.canonical_web_url(&redact_fn),
        }))
    }

    fn handle_merge_options<E: PrEnv>(
        &mut self,
        env: &E,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        env.fields(data, &[], &[])?;
        if self.current_pr_state != Some(PrState::Open) {
            return Err(OPERATION_RESTRICTED);
        }
        let target = self.current_pr_target.clone().ok_or(OPERATION_RESTRICTED)?;
        let is_oid_fn = |s: &str| env.is_oid(s);
        let redact_fn = |s: &str| env.redact(s);

        let fresh = env.read_status(root)?;
        if !is_repo_root_status(&fresh)
            || !is_committed_branch(&fresh, &is_oid_fn)
            || fresh.get("branch") != status.get("branch")
            || fresh["remote"] != status["remote"]
        {
            return Err(CONFLICT);
        }

        let forge_fn = |r: &Path, tool: &str, args: &[&str], input: Option<&[u8]>| {
            env.forge(r, tool, args, input)
        };
        let snapshot =
            read_merge_snapshot(&forge_fn, root, &target, env.recheck_ms()).map_err(|err| {
                if err == "tool_missing" {
                    REQUEST_FAILED
                } else {
                    err
                }
            })?;
        let sanitized =
            sanitize_merge_options(snapshot.options, &target.url, &is_oid_fn, &redact_fn)
                .ok_or(REQUEST_FAILED)?;
        self.merge_options = Some(sanitized.clone());

        let methods: Vec<&str> = sanitized.methods.iter().map(|m| m.as_str()).collect();
        Ok(json!({
            "kind": "options",
            "headOid": sanitized.head_oid,
            "base": sanitized.base,
            "methods": methods,
            "defaultMethod": sanitized.default_method.map(MergeMethod::as_str),
            "blocker": sanitized.blocker.map(|b| b.as_str()),
        }))
    }

    fn handle_merge_pr<E: PrEnv>(
        &mut self,
        env: &E,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        env.fields(data, &["confirmed", "headOid", "base", "method"], &[])?;
        let confirmed = data.get("confirmed") == Some(&Value::Bool(true));
        let head_oid = data
            .get("headOid")
            .and_then(Value::as_str)
            .filter(|oid| env.is_oid(oid));
        let base = data
            .get("base")
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty() && env.redact(b) == *b && env.safe_text(b));
        let method = data
            .get("method")
            .and_then(Value::as_str)
            .and_then(MergeMethod::from_str);
        let (true, Some(head_oid), Some(base), Some(method)) = (confirmed, head_oid, base, method)
        else {
            return Err(INVALID_REQUEST);
        };

        let opts = self.merge_options.as_ref().ok_or(OPERATION_RESTRICTED)?;
        if opts.blocker.is_some()
            || opts.head_oid.as_deref() != Some(head_oid)
            || opts.base != base
            || !opts.methods.contains(&method)
        {
            return Err(OPERATION_RESTRICTED);
        }
        let target = self.current_pr_target.clone().ok_or(OPERATION_RESTRICTED)?;
        let expected_url = opts.url.clone();
        if target.url != expected_url {
            return Err(OPERATION_RESTRICTED);
        }

        // Consume view PR state before preflight so a merge request is never replayable.
        self.clear();

        if !is_repo_root_status(status) {
            return Err(OPERATION_RESTRICTED);
        }
        let fresh = env.read_status(root)?;
        if !is_repo_root_status(&fresh)
            || fresh.get("branch") != status.get("branch")
            || fresh["remote"] != status["remote"]
        {
            return Err(OPERATION_RESTRICTED);
        }
        let is_oid_fn = |s: &str| env.is_oid(s);
        let redact_fn = |s: &str| env.redact(s);
        if !is_committed_branch(&fresh, &is_oid_fn) {
            return Ok(json!({ "kind": "failed", "reason": "stale", "blocker": Value::Null }));
        }
        let Some(fresh_remote) = resolve_remote_provider(&fresh, env.has_env_glab(), &redact_fn)?
        else {
            return Ok(json!({ "kind": "failed", "reason": "stale", "blocker": Value::Null }));
        };

        let forge_fn = |r: &Path, tool: &str, args: &[&str], input: Option<&[u8]>| {
            env.forge(r, tool, args, input)
        };
        match merge_pull_request(
            &forge_fn,
            root,
            &target,
            merge::Confirmation {
                head_oid,
                base,
                method,
            },
            env.recheck_ms(),
            env.now_ms(),
        ) {
            MergeOutcome::Merged(pr) => Ok(json!({
                "kind": "merged",
                "pr": pull_request_for_pane(&pr, &fresh_remote, &is_oid_fn, &redact_fn),
            })),
            MergeOutcome::Failed { reason, blocker } => Ok(json!({
                "kind": "failed",
                "reason": reason,
                "blocker": blocker.map(|b| b.as_str()),
            })),
        }
    }

    fn handle_create_pr<E: PrEnv>(
        &mut self,
        env: &E,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        env.fields(
            data,
            &["title", "body", "base", "draft"],
            &["confirmed", "confirmToken", "expected"],
        )?;
        let redact_fn = |s: &str| env.redact(s);
        let is_oid_fn = |s: &str| env.is_oid(s);

        let validated = self.validate_create_pr_request(env, root, status, data)?;

        // Consume PR state and single-use confirmation token before preflight.
        self.clear();
        if let Some(ref token) = validated.confirm_token {
            env.record_used_token(token.clone());
        }

        if !can_write_status(status) {
            return Err(OPERATION_RESTRICTED);
        }

        let fresh = env.read_status(root)?;
        if !can_write_status(&fresh)
            || fresh.get("oid") != status.get("oid")
            || fresh.get("branch") != status.get("branch")
            || fresh.get("detached") != status.get("detached")
        {
            return Err(OPERATION_RESTRICTED);
        }

        let Some(fresh_remote) = resolve_remote_provider(&fresh, env.has_env_glab(), &redact_fn)?
        else {
            return Err(OPERATION_RESTRICTED);
        };
        let RemoteProvider::Github(ref fresh_gh) = fresh_remote else {
            return Err(OPERATION_RESTRICTED);
        };

        let config_raw = env.run_git(root, &["config", "-z", "--list"])?;
        let config = parse_config_entries(&config_raw);
        let fresh_push = resolve_push_target_info(&fresh, &config);

        if !verify_fresh_create_pr_status(
            &fresh,
            fresh_gh,
            &fresh_remote,
            &fresh_push,
            &validated.expected,
            &validated.base,
            &is_oid_fn,
            &redact_fn,
        ) {
            return Err(OPERATION_RESTRICTED);
        }

        if !matches!(probe_gh_auth(env, root), GhProbe::Ready) {
            return Err(AUTH_REQUIRED);
        }

        let lookups = pull_request_lookups(&fresh, fresh_gh, &fresh_push, &config);
        match find_current_github_pr(env, root, &fresh, fresh_gh, &lookups) {
            Ok(Some(_)) => return Err(CONFLICT),
            Ok(None) => {}
            Err("tool_missing") | Err("auth_required") => return Err(AUTH_REQUIRED),
            Err(e) => return Err(e),
        }

        let branch_list = env.read_branches(root)?;
        if !collect_base_choices(&fresh, &branch_list, &redact_fn).contains(&validated.base) {
            return Err(OPERATION_RESTRICTED);
        }

        // Push or publish the branch first when needed, using sync::push_before_pr.
        if needs_push_before_create_pr(&fresh, &fresh_push) {
            env.push_before_pr(root, &fresh)?;
            // A completed push cannot be replayed. Revalidate the destination
            // and the branch after hooks before issuing a second mutation.
            let updated = env.read_status(root).map_err(|_| REQUEST_FAILED)?;
            let config = env
                .run_git(root, &["config", "-z", "--list"])
                .map_err(|_| REQUEST_FAILED)?;
            let push = resolve_push_target_info(&updated, &parse_config_entries(&config));
            if !can_write_status(&updated)
                || updated["remote"] != fresh["remote"]
                || !verify_fresh_create_pr_status(
                    &updated,
                    fresh_gh,
                    &fresh_remote,
                    &push,
                    &validated.expected,
                    &validated.base,
                    &is_oid_fn,
                    &redact_fn,
                )
            {
                return Err(OPERATION_RESTRICTED);
            }
        }

        let gh_repo = format!("github.com/{}", validated.expected.base_repo);
        let cross_repo = !validated
            .expected
            .base_repo
            .eq_ignore_ascii_case(&validated.expected.head_repo);
        let head_owner = validated
            .expected
            .head_repo
            .split_once('/')
            .map(|(o, _)| o)
            .unwrap_or(&fresh_gh.owner);
        let gh_head = if cross_repo {
            format!("{head_owner}:{}", validated.expected.head_ref)
        } else {
            validated.expected.head_ref.clone()
        };

        let repo_arg = format!("--repo={gh_repo}");
        let head_arg = format!("--head={gh_head}");
        let base_arg = format!("--base={}", validated.base);
        let title_arg = format!("--title={}", validated.title);
        let mut args: Vec<&str> = vec!["pr", "create", &repo_arg, &head_arg, &base_arg, &title_arg];
        let stdin_bytes: Option<&[u8]> = if validated.body.is_empty() {
            args.push("--body=");
            None
        } else {
            args.push("--body-file=-");
            Some(validated.body.as_bytes())
        };
        if validated.draft {
            args.push("--draft");
        }

        match env.forge(root, "gh", &args, stdin_bytes) {
            Ok(stdout) => {
                let Some(url) = pull_request_url_in(&stdout) else {
                    return Ok(json!({ "kind": "uncertain" }));
                };
                let Ok(pr) = read_github_pr_by_url(env, root, &url) else {
                    return Ok(json!({ "kind": "uncertain" }));
                };
                if !format!("{}/{}", pr.owner, pr.repo)
                    .eq_ignore_ascii_case(&validated.expected.base_repo)
                    || pr.base != validated.base
                    || pr.head != validated.expected.head_ref
                    || pr.head_oid.as_deref() != Some(validated.expected.head_oid.as_str())
                {
                    return Ok(json!({ "kind": "uncertain" }));
                }
                Ok(json!({
                    "kind": "created",
                    "pr": pull_request_for_pane(&pr, &fresh_remote, &is_oid_fn, &redact_fn),
                    "existing": false,
                }))
            }
            Err(_) => {
                // Check if an open/draft PR already exists for the exact same head and base.
                if let Some(existing) = find_blocking_pull_request(
                    env,
                    root,
                    fresh_gh,
                    head_owner,
                    &validated.expected.head_ref,
                    &validated.base,
                ) && existing.head_oid.as_deref() == Some(validated.expected.head_oid.as_str())
                {
                    return Ok(json!({
                        "kind": "created",
                        "pr": pull_request_for_pane(&existing, &fresh_remote, &is_oid_fn, &redact_fn),
                        "existing": true,
                    }));
                }
                Ok(json!({ "kind": "uncertain" }))
            }
        }
    }

    fn validate_create_pr_request<E: PrEnv>(
        &self,
        env: &E,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<ValidatedCreatePr, &'static str> {
        if let Some(confirmed) = data.get("confirmed")
            && confirmed != &Value::Bool(true)
        {
            return Err(INVALID_REQUEST);
        }
        let confirm_token = match data.get("confirmToken") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.encode_utf16().count() >= 16 => Some(s.clone()),
            _ => return Err(INVALID_REQUEST),
        };
        let title = data
            .get("title")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let body = data
            .get("body")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let base = data
            .get("base")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let draft = data
            .get("draft")
            .and_then(Value::as_bool)
            .ok_or(INVALID_REQUEST)?;

        let trimmed_title = title.trim();
        if trimmed_title.is_empty()
            || trimmed_title.encode_utf16().count() > MAX_PR_TITLE_CHARS
            || title.contains(['\0', '\r', '\n'])
            || env.redact(title) != title
            || body.encode_utf16().count() > MAX_PR_BODY_CHARS
            || body.contains('\0')
            || env.redact(body) != body
            || !is_valid_tag_name(base)
            || env.redact(base) != base
        {
            return Err(INVALID_REQUEST);
        }

        let expected_req = match data.get("expected") {
            None | Some(Value::Null) => None,
            Some(Value::Object(obj)) => {
                if obj.len() != 5 {
                    return Err(INVALID_REQUEST);
                }
                let get_non_empty = |k: &str| {
                    obj.get(k)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or(INVALID_REQUEST)
                };
                let head_branch = get_non_empty("headBranch")?;
                let head_oid = get_non_empty("headOid")?;
                let base_repo = get_non_empty("baseRepo")?;
                let head_repo = get_non_empty("headRepo")?;
                let head_ref = get_non_empty("headRef")?;
                if !env.is_oid(head_oid) {
                    return Err(INVALID_REQUEST);
                }
                Some(PrExpected {
                    head_branch: head_branch.to_owned(),
                    head_oid: head_oid.to_owned(),
                    base_repo: base_repo.to_owned(),
                    head_repo: head_repo.to_owned(),
                    head_ref: head_ref.to_owned(),
                })
            }
            _ => return Err(INVALID_REQUEST),
        };

        if !self.create_allowed || !self.bases.contains(base) {
            return Err(OPERATION_RESTRICTED);
        }
        let target = self.target.as_ref().ok_or(OPERATION_RESTRICTED)?;

        if let Some(ref token) = confirm_token
            && (self.confirm_token.as_deref() != Some(token.as_str()) || env.is_token_used(token))
        {
            return Err(OPERATION_RESTRICTED);
        }

        if let Some(ref exp) = expected_req
            && exp != target
        {
            return Err(OPERATION_RESTRICTED);
        }

        let redact_fn = |s: &str| env.redact(s);
        let remote_provider = resolve_remote_provider(status, env.has_env_glab(), &redact_fn)
            .ok()
            .flatten();
        let config_raw = env.run_git(root, &["config", "-z", "--list"]).ok();
        let same_by_status =
            if let (Some(rp), Some(raw)) = (&remote_provider, config_raw.as_deref()) {
                let entries = parse_config_entries(raw);
                let push_info = resolve_push_target_info(status, &entries);
                is_same_pr_branch(rp, &push_info, base, &target.head_ref)
            } else {
                false
            };
        if same_by_status
            || (target.base_repo.eq_ignore_ascii_case(&target.head_repo) && target.head_ref == base)
        {
            return Err(OPERATION_RESTRICTED);
        }

        Ok(ValidatedCreatePr {
            confirm_token,
            title: trimmed_title.to_owned(),
            body: body.to_owned(),
            base: base.to_owned(),
            draft,
            expected: target.clone(),
        })
    }

    fn handle_publish_repo<E: PrEnv>(
        &mut self,
        env: &E,
        root: &Path,
        status: &Value,
        data: &Value,
    ) -> Result<Value, &'static str> {
        env.fields(data, &["confirmed", "name", "visibility"], &[])?;
        let confirmed = data.get("confirmed") == Some(&Value::Bool(true));
        let name = data
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| is_repository_name(n) && env.redact(n) == *n && env.safe_text(n));
        let visibility = data
            .get("visibility")
            .and_then(Value::as_str)
            .filter(|v| matches!(*v, "private" | "public"));
        let (true, Some(name), Some(visibility)) = (confirmed, name, visibility) else {
            return Err(INVALID_REQUEST);
        };

        let is_oid_fn = |s: &str| env.is_oid(s);
        if !can_publish_repo_status(status, &is_oid_fn) {
            return Err(OPERATION_RESTRICTED);
        }

        // Consume view PR state before preflight/dispatch.
        self.clear();

        let fresh = env.read_status(root)?;
        if !can_publish_repo_status(&fresh, &is_oid_fn)
            || fresh.get("oid") != status.get("oid")
            || fresh.get("branch") != status.get("branch")
            || fresh.get("detached") != status.get("detached")
        {
            return Err(OPERATION_RESTRICTED);
        }

        if !matches!(probe_gh_auth(env, root), GhProbe::Ready) {
            return Err(AUTH_REQUIRED);
        }

        let root_str = root.to_str().ok_or(REQUEST_FAILED)?;
        let vis_flag = if visibility == "private" {
            "--private"
        } else {
            "--public"
        };
        let source_arg = format!("--source={root_str}");
        env.forge(
            root,
            "gh",
            &[
                "repo",
                "create",
                name,
                vis_flag,
                &source_arg,
                "--remote=origin",
                "--push",
            ],
            None,
        )
        .map_err(|err| {
            if err == "tool_missing" {
                REQUEST_FAILED
            } else {
                err
            }
        })?;

        Ok(json!({ "kind": "done" }))
    }
}

struct ValidatedCreatePr {
    confirm_token: Option<String>,
    title: String,
    body: String,
    base: String,
    draft: bool,
    expected: PrExpected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GhProbe {
    Ready,
    NotInstalled,
    SignedOut {
        invalid_token_variable: Option<&'static str>,
    },
}

fn probe_gh_auth<E: PrEnv>(env: &E, root: &Path) -> GhProbe {
    let json_res = env.forge(
        root,
        "gh",
        &[
            "auth",
            "status",
            "--hostname",
            "github.com",
            "--json",
            "hosts",
        ],
        None,
    );
    match json_res {
        Ok(stdout) => {
            if let Some(status) = classify_gh_auth_json(&stdout) {
                return resolve_gh_auth_status(status);
            }
        }
        Err("tool_missing") => return GhProbe::NotInstalled,
        Err(_) => {}
    }

    // Fallback for older gh releases (< 2.68) that reject `--json hosts`.
    match env.forge(
        root,
        "gh",
        &["auth", "status", "--hostname", "github.com"],
        None,
    ) {
        Ok(plain) => resolve_gh_auth_status(classify_gh_auth_plain(&plain)),
        Err("tool_missing") => GhProbe::NotInstalled,
        Err(_) => GhProbe::SignedOut {
            invalid_token_variable: None,
        },
    }
}

fn resolve_gh_auth_status(status: GhAuthStatus) -> GhProbe {
    match status {
        GhAuthStatus::Ready => GhProbe::Ready,
        GhAuthStatus::SignedOut {
            invalid_token_variable,
        } => GhProbe::SignedOut {
            invalid_token_variable,
        },
        GhAuthStatus::Transient { has_credentials } => {
            if has_credentials {
                GhProbe::Ready
            } else {
                GhProbe::SignedOut {
                    invalid_token_variable: None,
                }
            }
        }
    }
}

fn tool_unavailable(
    provider: &str,
    state: &str,
    login_command: &str,
    invalid_token_variable: Option<&str>,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("kind".into(), json!("toolUnavailable"));
    obj.insert("provider".into(), json!(provider));
    obj.insert("state".into(), json!(state));
    obj.insert("loginCommand".into(), json!(login_command));
    if let Some(var) = invalid_token_variable {
        obj.insert("invalidTokenVariable".into(), json!(var));
    }
    Value::Object(obj)
}

fn build_gitlab_none_view(
    status: &Value,
    remote_provider: &RemoteProvider,
    redact: &dyn Fn(&str) -> String,
) -> Value {
    let default_branch = status
        .get("defaultBranch")
        .and_then(Value::as_str)
        .map(redact);
    json!({
        "kind": "none",
        "provider": "gitlab",
        "canCreate": false,
        "blockReason": PrBlockReason::GitlabReadOnly.as_str(),
        "defaultBase": Value::Null,
        "baseChoices": [],
        "target": Value::Null,
        "confirmToken": Value::Null,
        "uncommittedCount": 0,
        "committableCount": 0,
        "aheadCount": 0,
        "pushesFirst": false,
        "defaultBranch": default_branch,
        "isDefaultBranch": false,
        "canGuideDefault": false,
        "suggestedBranch": Value::Null,
        "remoteWebUrl": remote_provider.canonical_web_url(redact),
    })
}

fn is_repo_root_status(status: &Value) -> bool {
    status.get("kind").and_then(Value::as_str) == Some("repo")
        && status.get("workspacePrefix").is_none_or(Value::is_null)
}

fn can_write_status(status: &Value) -> bool {
    is_repo_root_status(status)
        && status.get("operation").is_none_or(Value::is_null)
        && status.get("conflicts").and_then(Value::as_u64) == Some(0)
}

fn is_committed_branch(status: &Value, is_oid: &dyn Fn(&str) -> bool) -> bool {
    status.get("detached").and_then(Value::as_bool) == Some(false)
        && status
            .get("branch")
            .and_then(Value::as_str)
            .is_some_and(|b| !b.is_empty())
        && status
            .get("oid")
            .and_then(Value::as_str)
            .is_some_and(is_oid)
}

fn can_publish_repo_status(status: &Value, is_oid: &dyn Fn(&str) -> bool) -> bool {
    can_write_status(status)
        && is_committed_branch(status, is_oid)
        && status
            .get("push")
            .and_then(|p| p.get("kind"))
            .and_then(Value::as_str)
            == Some("noRemote")
}

#[allow(clippy::too_many_arguments)]
fn verify_fresh_create_pr_status(
    fresh: &Value,
    fresh_gh: &GithubRepo,
    fresh_remote: &RemoteProvider,
    fresh_push: &PushTargetInfo,
    expected: &PrExpected,
    base: &str,
    is_oid: &dyn Fn(&str) -> bool,
    redact: &dyn Fn(&str) -> String,
) -> bool {
    if create_block_reason(fresh, fresh_remote, fresh_push, is_oid).is_some() {
        return false;
    }
    let Some(fresh_target) = expected_from_status(fresh, fresh_gh, fresh_push, is_oid, redact)
    else {
        return false;
    };
    if &fresh_target != expected {
        return false;
    }
    if is_same_pr_branch(fresh_remote, fresh_push, base, &fresh_target.head_ref)
        || (fresh_target
            .base_repo
            .eq_ignore_ascii_case(&fresh_target.head_repo)
            && fresh_target.head_ref == base)
    {
        return false;
    }
    true
}

fn read_github_pr_by_url<E: PrEnv>(
    env: &E,
    root: &Path,
    url: &str,
) -> Result<PullRequest, &'static str> {
    let stdout = env.forge(
        root,
        "gh",
        &["pr", "view", url, "--json", PULL_REQUEST_FIELDS],
        None,
    )?;
    let val: Value = serde_json::from_str(&stdout).map_err(|_| REQUEST_FAILED)?;
    let pr = map_github_pull_request(&val)?;
    if !pr.url.eq_ignore_ascii_case(url) {
        return Err(REQUEST_FAILED);
    }
    Ok(pr)
}

fn find_current_github_pr<E: PrEnv>(
    env: &E,
    root: &Path,
    status: &Value,
    own: &GithubRepo,
    lookups: &[PullRequestLookup],
) -> Result<Option<PullRequest>, &'static str> {
    if lookups.is_empty() {
        let Some(branch) = status.get("branch").and_then(Value::as_str) else {
            return Ok(None);
        };
        return lookup_github_pr_by_branch(env, root, own, branch, None);
    }
    for lookup in lookups {
        let found = match &lookup.head {
            PullRequestLookupHead::Number(num) => {
                let repo_arg = format!("--repo={}", lookup.repository.gh_repo_arg());
                let num_str = num.to_string();
                let stdout = env.forge(
                    root,
                    "gh",
                    &[
                        "pr",
                        "view",
                        &repo_arg,
                        "--json",
                        PULL_REQUEST_FIELDS,
                        "--",
                        &num_str,
                    ],
                    None,
                )?;
                let val: Value = serde_json::from_str(&stdout).map_err(|_| REQUEST_FAILED)?;
                Some(map_github_pull_request(&val)?)
            }
            PullRequestLookupHead::Branch { name, head_owner } => {
                lookup_github_pr_by_branch(env, root, &lookup.repository, name, Some(head_owner))?
            }
        };
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

fn lookup_github_pr_by_branch<E: PrEnv>(
    env: &E,
    root: &Path,
    repo: &GithubRepo,
    branch: &str,
    head_owner: Option<&str>,
) -> Result<Option<PullRequest>, &'static str> {
    let repo_arg = format!("--repo={}", repo.gh_repo_arg());
    let head_arg = format!("--head={branch}");
    let list_out = env.forge(
        root,
        "gh",
        &[
            "pr",
            "list",
            &repo_arg,
            &head_arg,
            "--state=all",
            "--limit=20",
            "--json",
            PULL_REQUEST_LIST_FIELDS,
        ],
        None,
    )?;
    let list_val: Value = serde_json::from_str(&list_out).map_err(|_| REQUEST_FAILED)?;
    let Some(url) = pick_github_pr_url_from_list(&list_val, branch, head_owner)? else {
        return Ok(None);
    };
    Ok(Some(read_github_pr_by_url(env, root, &url)?))
}

fn find_blocking_pull_request<E: PrEnv>(
    env: &E,
    root: &Path,
    base_repo: &GithubRepo,
    head_owner: &str,
    head_branch: &str,
    base_branch: &str,
) -> Option<PullRequest> {
    let pr = lookup_github_pr_by_branch(env, root, base_repo, head_branch, Some(head_owner))
        .ok()
        .flatten()?;
    let pr_repo = GithubRepo {
        owner: pr.owner.clone(),
        repo: pr.repo.clone(),
    };
    (pr.state.is_live()
        && pr.base == base_branch
        && pr.head == head_branch
        && pr_repo.same(base_repo))
    .then_some(pr)
}

fn find_current_gitlab_mr<E: PrEnv>(
    env: &E,
    root: &Path,
    lookup: &remote::MergeRequestLookup,
) -> Result<Option<PullRequest>, &'static str> {
    if lookup.branch.is_empty() || lookup.branch.contains('\0') {
        return Err(REQUEST_FAILED);
    }
    let source_arg = format!("--source-branch={}", lookup.branch);
    let repo_arg = format!("--repo={}", lookup.project.repo_arg());
    let list_out = env.forge(
        root,
        "glab",
        &[
            "mr",
            "list",
            "--all",
            &source_arg,
            "--per-page=10",
            "--output=json",
            &repo_arg,
        ],
        None,
    )?;
    let trimmed = list_out.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let list_val: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    let Some((raw_item, list_mr)) = pick_gitlab_mr_entry(
        &list_val,
        &lookup.branch,
        &lookup.project,
        lookup.cross_project,
    )?
    else {
        return Ok(None);
    };

    let iid_str = list_mr.number.to_string();
    let Ok(view_out) = env.forge(
        root,
        "glab",
        &["mr", "view", &iid_str, "--output=json", &repo_arg],
        None,
    ) else {
        return Ok(Some(list_mr));
    };
    let view_trimmed = view_out.trim();
    if view_trimmed.is_empty() {
        return Ok(Some(list_mr));
    }
    let Ok(view_val) = serde_json::from_str::<Value>(view_trimmed) else {
        return Ok(Some(list_mr));
    };
    if !is_matching_mr_payload(&view_val, list_mr.number) {
        return Ok(Some(list_mr));
    }
    let merged = merge_mr_payloads(raw_item, &view_val);
    let pipeline_confirmed = has_mr_pipeline_field(&view_val);
    Ok(Some(
        map_gitlab_merge_request(&merged, Some(&lookup.project), pipeline_confirmed)
            .unwrap_or(list_mr),
    ))
}

fn issue_random_token() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
    let mut hex = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn system_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

trait PrEnv {
    fn has_env_glab(&self) -> bool;
    fn fields(
        &self,
        data: &Value,
        required: &[&str],
        optional: &[&str],
    ) -> Result<(), &'static str>;
    fn run_git(&self, root: &Path, args: &[&str]) -> Result<String, &'static str>;
    fn forge(
        &self,
        root: &Path,
        tool: &str,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<String, &'static str>;
    fn read_status(&self, root: &Path) -> Result<Value, &'static str>;
    fn read_branches(&self, root: &Path) -> Result<Value, &'static str>;
    fn push_before_pr(&self, root: &Path, fresh: &Value) -> Result<(), &'static str>;
    fn safe_text(&self, text: &str) -> bool;
    fn is_oid(&self, text: &str) -> bool;
    fn redact(&self, text: &str) -> String;
    fn issue_token(&self) -> Result<String, &'static str>;
    fn is_token_used(&self, token: &str) -> bool;
    fn record_used_token(&self, token: String);
    fn recheck_ms(&self) -> u64;
    fn now_ms(&self) -> u64;
}

struct ProdEnv {
    has_env_glab: bool,
}

impl PrEnv for ProdEnv {
    fn has_env_glab(&self) -> bool {
        self.has_env_glab
    }

    fn fields(
        &self,
        data: &Value,
        required: &[&str],
        optional: &[&str],
    ) -> Result<(), &'static str> {
        super::fields(data, required, optional)
    }

    fn run_git(&self, root: &Path, args: &[&str]) -> Result<String, &'static str> {
        super::run(root, args)
    }

    fn forge(
        &self,
        root: &Path,
        tool: &str,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<String, &'static str> {
        super::command::forge(root, tool, args, input)
    }

    fn read_status(&self, root: &Path) -> Result<Value, &'static str> {
        super::status::status(root)
    }

    fn read_branches(&self, root: &Path) -> Result<Value, &'static str> {
        super::switch::branches(root)
    }

    fn push_before_pr(&self, root: &Path, fresh: &Value) -> Result<(), &'static str> {
        let plan = super::sync::push_before_pr(root, fresh)?;
        super::command::prepare_write(root, plan)?.execute()
    }

    fn safe_text(&self, text: &str) -> bool {
        super::safe_text(text)
    }

    fn is_oid(&self, text: &str) -> bool {
        super::is_oid(text)
    }

    fn redact(&self, text: &str) -> String {
        super::redact(text)
    }

    fn issue_token(&self) -> Result<String, &'static str> {
        issue_random_token()
    }

    fn is_token_used(&self, token: &str) -> bool {
        global_used_tokens()
            .lock()
            .map(|guard| guard.contains(token))
            .unwrap_or(false)
    }

    fn record_used_token(&self, token: String) {
        if let Ok(mut guard) = global_used_tokens().lock() {
            guard.record(token);
        }
    }

    fn recheck_ms(&self) -> u64 {
        MERGE_RECHECK_MS
    }

    fn now_ms(&self) -> u64 {
        system_now_ms()
    }
}
