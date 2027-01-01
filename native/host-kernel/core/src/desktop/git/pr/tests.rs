use super::model::{PULL_REQUEST_FIELDS, parse_iso8601_ms};
use super::remote::parse_config_entries;
use super::{PrEnv, PullRequests, UsedTokens};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;

const OID_A: &str = "1111111111111111111111111111111111111111";
const OID_B: &str = "2222222222222222222222222222222222222222";

type ForgeCall = (String, Vec<String>, Option<Vec<u8>>);
type ForgeReply = Result<String, &'static str>;

struct MockEnv {
    config: RefCell<String>,
    fresh_status: RefCell<Value>,
    branches: RefCell<Value>,
    forge_replies: RefCell<VecDeque<ForgeReply>>,
    forge_calls: RefCell<Vec<ForgeCall>>,
    push_calls: Cell<usize>,
    push_result: Cell<Result<(), &'static str>>,
    after_push: RefCell<Option<Value>>,
    token_seq: Cell<u32>,
    used_tokens: RefCell<UsedTokens>,
    now: u64,
}

impl MockEnv {
    fn new(config: &str, fresh_status: Value) -> Self {
        Self {
            config: RefCell::new(config.to_owned()),
            fresh_status: RefCell::new(fresh_status),
            branches: RefCell::new(default_branches()),
            forge_replies: RefCell::new(VecDeque::new()),
            forge_calls: RefCell::new(Vec::new()),
            push_calls: Cell::new(0),
            push_result: Cell::new(Ok(())),
            after_push: RefCell::new(None),
            token_seq: Cell::new(1),
            used_tokens: RefCell::new(UsedTokens::default()),
            now: 1_750_000_000_000,
        }
    }

    fn push_forge(&self, reply: ForgeReply) {
        self.forge_replies.borrow_mut().push_back(reply);
    }

    fn calls(&self) -> Vec<ForgeCall> {
        self.forge_calls.borrow().clone()
    }
}

impl PrEnv for MockEnv {
    fn fields(
        &self,
        data: &Value,
        required: &[&str],
        optional: &[&str],
    ) -> Result<(), &'static str> {
        let obj = data.as_object().ok_or("invalid_request")?;
        for k in ["action", "project", "version"]
            .iter()
            .chain(required.iter())
        {
            if !obj.contains_key(*k) {
                return Err("invalid_request");
            }
        }
        for key in obj.keys() {
            let k = key.as_str();
            if !matches!(k, "action" | "project" | "version")
                && !required.contains(&k)
                && !optional.contains(&k)
            {
                return Err("invalid_request");
            }
        }
        Ok(())
    }

    fn run_git(&self, _root: &Path, args: &[&str]) -> Result<String, &'static str> {
        if args == ["config", "-z", "--list"] {
            Ok(self.config.borrow().clone())
        } else {
            Err("request_failed")
        }
    }

    fn forge(
        &self,
        _root: &Path,
        tool: &str,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<String, &'static str> {
        self.forge_calls.borrow_mut().push((
            tool.to_owned(),
            args.iter().map(|s| (*s).to_owned()).collect(),
            input.map(<[u8]>::to_vec),
        ));
        self.forge_replies
            .borrow_mut()
            .pop_front()
            .unwrap_or(Err("request_failed"))
    }

    fn read_status(&self, _root: &Path) -> Result<Value, &'static str> {
        Ok(self.fresh_status.borrow().clone())
    }

    fn read_branches(&self, _root: &Path) -> Result<Value, &'static str> {
        Ok(self.branches.borrow().clone())
    }

    fn push_before_pr(&self, _root: &Path, _fresh: &Value) -> Result<(), &'static str> {
        self.push_calls.set(self.push_calls.get() + 1);
        if let Some(status) = self.after_push.borrow_mut().take() {
            self.fresh_status.replace(status);
        }
        self.push_result.get()
    }

    fn safe_text(&self, text: &str) -> bool {
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            && self.redact(text) == text
    }

    fn is_oid(&self, text: &str) -> bool {
        matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
    }

    fn redact(&self, text: &str) -> String {
        text.replace("SECRET_VALUE", "<redacted>")
    }

    fn issue_token(&self) -> Result<String, &'static str> {
        let n = self.token_seq.get();
        self.token_seq.set(n + 1);
        Ok(format!("{n:032x}"))
    }

    fn is_token_used(&self, token: &str) -> bool {
        self.used_tokens.borrow().contains(token)
    }

    fn record_used_token(&self, token: String) {
        self.used_tokens.borrow_mut().record(token);
    }

    fn recheck_ms(&self) -> u64 {
        0
    }

    fn now_ms(&self) -> u64 {
        self.now
    }
}

fn github_config() -> &'static str {
    "remote.origin.url\nhttps://github.com/octo/kettu.git\0branch.feature.remote\norigin\0branch.feature.merge\nrefs/heads/feature\0"
}

fn gitlab_config() -> &'static str {
    "remote.origin.url\nhttps://gitlab.com/org/sub/kettu.git\0branch.feature.remote\norigin\0branch.feature.merge\nrefs/heads/feature\0"
}

fn github_status() -> Value {
    json!({
        "kind": "repo",
        "workspacePrefix": Value::Null,
        "branch": "feature",
        "defaultBranch": "main",
        "oid": OID_A,
        "detached": false,
        "upstream": { "name": "origin/feature", "ahead": 0, "behind": 0 },
        "base": { "name": "origin/main", "ahead": 2, "behind": 0 },
        "remote": {
            "name": "origin",
            "provider": "github",
            "webUrl": "https://github.com/octo/kettu",
            "github": { "owner": "octo", "repo": "kettu" }
        },
        "push": {
            "kind": "remote",
            "remote": "origin",
            "branch": "feature",
            "setUpstream": false,
            "allowed": true
        },
        "operation": Value::Null,
        "conflicts": 0,
        "tracked": 0,
        "untracked": 0,
        "commits": [
            { "oid": OID_A, "subject": "feat(pr): migrate github pr flow", "pushed": true }
        ],
        "files": [],
        "omitted": 0
    })
}

fn gitlab_status() -> Value {
    json!({
        "kind": "repo",
        "workspacePrefix": Value::Null,
        "branch": "feature",
        "defaultBranch": "main",
        "oid": OID_A,
        "detached": false,
        "upstream": { "name": "origin/feature", "ahead": 0, "behind": 0 },
        "base": { "name": "origin/main", "ahead": 1, "behind": 0 },
        "remote": {
            "name": "origin",
            "provider": "gitlab",
            "webUrl": "https://gitlab.com/org/sub/kettu"
        },
        "push": {
            "kind": "remote",
            "remote": "origin",
            "branch": "feature",
            "setUpstream": false,
            "allowed": true
        },
        "operation": Value::Null,
        "conflicts": 0,
        "tracked": 0,
        "untracked": 0,
        "commits": [],
        "files": [],
        "omitted": 0
    })
}

fn default_branches() -> Value {
    json!({
        "branches": [
            { "name": "main", "current": false, "remote": false, "selectable": true, "committedAt": 1000, "inWorktree": false },
            { "name": "feature", "current": true, "remote": false, "selectable": false, "committedAt": 2000, "inWorktree": false },
            { "name": "origin/release", "current": false, "remote": true, "selectable": false, "committedAt": 1500, "inWorktree": false }
        ],
        "remotes": [{ "name": "origin", "label": "github.com/octo/kettu" }],
        "omitted": 0
    })
}

fn gh_auth_ready_json() -> String {
    json!({
        "hosts": {
            "github.com": [{
                "active": true,
                "state": "success",
                "login": "octocat",
                "tokenSource": "keyring"
            }]
        }
    })
    .to_string()
}

fn sample_gh_pr_json(state: &str, merge_state: &str) -> String {
    json!({
        "number": 42,
        "title": "Add git PR support SECRET_VALUE",
        "state": state,
        "isDraft": false,
        "isCrossRepository": false,
        "url": "https://github.com/octo/kettu/pull/42",
        "headRefName": "feature",
        "baseRefName": "main",
        "headRefOid": OID_A,
        "reviewDecision": "APPROVED",
        "mergeStateStatus": merge_state,
        "statusCheckRollup": [
            {
                "name": "clippy",
                "workflowName": "CI",
                "status": "COMPLETED",
                "conclusion": "SUCCESS",
                "detailsUrl": "https://github.com/octo/kettu/actions/runs/10/job/20",
                "startedAt": "2025-05-01T12:00:00Z",
                "completedAt": "2025-05-01T12:05:00Z"
            },
            {
                "__typename": "StatusContext",
                "context": "external-lint",
                "state": "FAILURE",
                "targetUrl": "https://evil.example/leak?x=1",
                "createdAt": "2025-05-01T12:01:00Z"
            }
        ],
        "updatedAt": "2025-05-01T12:10:00Z",
        "createdAt": "2025-05-01T11:00:00Z",
        "mergedAt": "0001-01-01T00:00:00Z",
        "closedAt": "0001-01-01T00:00:00Z",
        "author": { "login": "app/dependabot", "name": "Dependabot" },
        "additions": 40,
        "deletions": 5,
        "changedFiles": 3
    })
    .to_string()
}

#[test]
fn iso8601_timestamp_parsing_handles_utc_offsets_and_rejects_sentinel() {
    assert_eq!(
        parse_iso8601_ms("2025-05-01T00:00:00Z"),
        Some(1_746_057_600_000)
    );
    assert_eq!(
        parse_iso8601_ms("2025-05-01T02:00:00.250+02:00"),
        Some(1_746_057_600_250)
    );
    assert_eq!(
        parse_iso8601_ms("2024-02-29T12:00:00Z"),
        Some(1_709_208_000_000)
    );
    assert_eq!(parse_iso8601_ms("2025-02-29T12:00:00Z"), None);
    assert_eq!(parse_iso8601_ms("2025-05-01T12:00:1\u{ff10}Z"), None);
    assert_eq!(parse_iso8601_ms("0001-01-01T00:00:00Z"), None);
    assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), None);
}

#[test]
fn pr_unsupported_and_tool_unavailable_states_for_github_and_gitlab() {
    let root = Path::new("/repo");
    let req = json!({ "action": "pr", "project": "/repo", "version": 1 });

    // Non-forge remote returns unsupported without touching forge.
    let mut no_remote_status = github_status();
    no_remote_status["remote"] = Value::Null;
    let env = MockEnv::new("", no_remote_status.clone());
    let mut prs = PullRequests::default();
    let res = prs
        .handle_with(&env, root, &no_remote_status, &req)
        .unwrap();
    assert_eq!(res, json!({ "kind": "unsupported" }));
    assert!(env.calls().is_empty());

    // gh not installed -> toolUnavailable/notInstalled.
    let st = github_status();
    let env = MockEnv::new(github_config(), st.clone());
    env.push_forge(Err("tool_missing"));
    let res = prs.handle_with(&env, root, &st, &req).unwrap();
    assert_eq!(
        res,
        json!({
            "kind": "toolUnavailable",
            "provider": "github",
            "state": "notInstalled",
            "loginCommand": "gh auth login"
        })
    );

    // gh invalid GH_TOKEN hiding a valid stored keyring account -> invalidTokenVariable.
    let env = MockEnv::new(github_config(), st.clone());
    env.push_forge(Ok(json!({
        "hosts": {
            "github.com": [
                {
                    "active": true,
                    "state": "error",
                    "tokenSource": "GH_TOKEN",
                    "error": "HTTP 401: Bad credentials"
                },
                {
                    "active": false,
                    "state": "success",
                    "login": "octocat",
                    "tokenSource": "keyring"
                }
            ]
        }
    })
    .to_string()));
    let res = prs.handle_with(&env, root, &st, &req).unwrap();
    assert_eq!(
        res,
        json!({
            "kind": "toolUnavailable",
            "provider": "github",
            "state": "signedOut",
            "loginCommand": "gh auth login",
            "invalidTokenVariable": "GH_TOKEN"
        })
    );

    // Legacy gh (< 2.68) rejects `--json hosts` and succeeds on plain `gh auth status`.
    let env_legacy = MockEnv::new(github_config(), st.clone());
    env_legacy.push_forge(Err("auth_required"));
    env_legacy.push_forge(Ok(
        "github.com\n  Logged in to github.com account octocat (keyring)\n  Active account: true\n"
            .to_owned(),
    ));
    env_legacy.push_forge(Ok("[]".to_owned()));
    let res_legacy = prs.handle_with(&env_legacy, root, &st, &req).unwrap();
    assert_eq!(res_legacy["kind"], "none");
    assert_eq!(res_legacy["canCreate"], true);

    // GitLab signed out via glab mr list -> toolUnavailable/signedOut.
    let gl = gitlab_status();
    let env = MockEnv::new(gitlab_config(), gl.clone());
    env.push_forge(Ok("glab version 1.53.0\n".to_owned()));
    env.push_forge(Err("auth_required"));
    let res = prs.handle_with(&env, root, &gl, &req).unwrap();
    assert_eq!(
        res,
        json!({
            "kind": "toolUnavailable",
            "provider": "gitlab",
            "state": "signedOut",
            "loginCommand": "glab auth login"
        })
    );

    // Self-hosted GitLab instances work natively with host-specific login commands.
    let mut self_hosted = gl.clone();
    self_hosted["remote"] = json!({
        "name": "origin",
        "provider": "gitlab",
        "webUrl": "https://gitlab.corp.example:8443/team/sub/app"
    });
    let env = MockEnv::new(
        "remote.origin.url\nhttps://gitlab.corp.example:8443/team/sub/app.git\0",
        self_hosted.clone(),
    );
    env.push_forge(Err("tool_missing"));
    let res = prs.handle_with(&env, root, &self_hosted, &req).unwrap();
    assert_eq!(
        res,
        json!({
            "kind": "toolUnavailable",
            "provider": "gitlab",
            "state": "notInstalled",
            "loginCommand": "glab auth login --hostname gitlab.corp.example:8443"
        })
    );
}

#[test]
fn github_pr_view_projects_canonical_urls_redacts_and_strips_done() {
    let root = Path::new("/repo");
    let st = github_status();
    let req = json!({ "action": "pr", "project": "/repo", "version": 1 });

    let env = MockEnv::new(github_config(), st.clone());
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok(json!([{
        "number": 42,
        "state": "OPEN",
        "isDraft": false,
        "url": "https://github.com/octo/kettu/pull/42",
        "headRefName": "feature",
        "headRepositoryOwner": { "login": "octo" },
        "updatedAt": "2025-05-01T12:10:00Z"
    }])
    .to_string()));
    env.push_forge(Ok(sample_gh_pr_json("OPEN", "CLEAN")));

    let mut prs = PullRequests::default();
    let res = prs.handle_with(&env, root, &st, &req).unwrap();
    assert_eq!(res["kind"], "pr");
    assert_eq!(res["provider"], "github");
    assert_eq!(res["number"], 42);
    assert_eq!(res["title"], "Add git PR support <redacted>");
    assert_eq!(res["author"], "dependabot[bot]");
    assert_eq!(res["authorBot"], true);
    assert_eq!(res["canonicalUrl"], "https://github.com/octo/kettu/pull/42");
    assert!(res.get("url").is_none());
    assert_eq!(prs.url(), Some("https://github.com/octo/kettu/pull/42"));

    // Failing check sorts first and non-repo URL becomes null.
    assert_eq!(res["checks"]["state"], "failing");
    assert_eq!(res["checks"]["runs"][0]["name"], "external-lint");
    assert_eq!(res["checks"]["runs"][0]["canonicalUrl"], Value::Null);
    assert_eq!(res["checks"]["runs"][1]["name"], "CI / clippy");
    assert_eq!(
        res["checks"]["runs"][1]["canonicalUrl"],
        "https://github.com/octo/kettu/actions/runs/10/job/20"
    );

    // Merged PR strips review and checks, and blocks mergeOptions.
    let env_merged = MockEnv::new(github_config(), st.clone());
    env_merged.push_forge(Ok(gh_auth_ready_json()));
    env_merged.push_forge(Ok(json!([{
        "number": 42,
        "state": "MERGED",
        "isDraft": false,
        "url": "https://github.com/octo/kettu/pull/42",
        "headRefName": "feature",
        "headRepositoryOwner": { "login": "octo" },
        "updatedAt": "2025-05-01T12:10:00Z"
    }])
    .to_string()));
    env_merged.push_forge(Ok(sample_gh_pr_json("MERGED", "UNKNOWN")));
    let res = prs.handle_with(&env_merged, root, &st, &req).unwrap();
    assert_eq!(res["state"], "merged");
    assert_eq!(res["review"], Value::Null);
    assert_eq!(res["checks"]["runs"], json!([]));
    let mo_req = json!({ "action": "mergeOptions", "project": "/repo", "version": 1 });
    assert_eq!(
        prs.handle_with(&env_merged, root, &st, &mo_req),
        Err("operation_restricted")
    );
}

#[test]
fn gitlab_pr_view_merges_list_and_view_and_falls_back_on_view_failure() {
    let root = Path::new("/repo");
    let gl = gitlab_status();
    let req = json!({ "action": "pr", "project": "/repo", "version": 1 });

    let list_json = json!([{
        "iid": 9,
        "title": "GitLab MR",
        "state": "opened",
        "draft": false,
        "source_branch": "feature",
        "target_branch": "main",
        "sha": OID_A,
        "web_url": "https://gitlab.com/org/sub/kettu/-/merge_requests/9",
        "detailed_merge_status": "mergeable",
        "updated_at": "2025-05-01T12:00:00Z",
        "created_at": "2025-05-01T11:00:00Z",
        "author": { "username": "alice", "bot": false }
    }])
    .to_string();
    let view_json = json!({
        "iid": 9,
        "web_url": "https://gitlab.com/org/sub/kettu/-/merge_requests/9",
        "changes_count": "12+",
        "head_pipeline": {
            "status": "success",
            "web_url": "https://gitlab.com/org/sub/kettu/-/pipelines/77",
            "started_at": "2025-05-01T11:50:00Z",
            "finished_at": "2025-05-01T11:55:00Z"
        }
    })
    .to_string();

    let env = MockEnv::new(gitlab_config(), gl.clone());
    env.push_forge(Ok("glab version 1.53.0\n".to_owned()));
    env.push_forge(Ok(list_json.clone()));
    env.push_forge(Ok(view_json));

    let mut prs = PullRequests::default();
    let res = prs.handle_with(&env, root, &gl, &req).unwrap();
    assert_eq!(res["kind"], "pr");
    assert_eq!(res["provider"], "gitlab");
    assert_eq!(res["number"], 9);
    assert_eq!(res["changedFiles"], 12);
    assert_eq!(res["mergeable"], "clean");
    assert_eq!(res["checks"]["state"], "passing");
    assert_eq!(res["checks"]["unknown"], false);
    assert_eq!(
        res["canonicalUrl"],
        "https://gitlab.com/org/sub/kettu/-/merge_requests/9"
    );

    // When glab mr view fails, degrade safely to list payload with checks.unknown = true.
    let env_fb = MockEnv::new(gitlab_config(), gl.clone());
    env_fb.push_forge(Ok("glab version 1.53.0\n".to_owned()));
    env_fb.push_forge(Ok(list_json));
    env_fb.push_forge(Err("request_failed"));
    let res_fb = prs.handle_with(&env_fb, root, &gl, &req).unwrap();
    assert_eq!(res_fb["checks"]["unknown"], true);
    assert_eq!(res_fb["mergeable"], "unknown");

    // Empty list returns read-only none view for GitLab.
    let env_none = MockEnv::new(gitlab_config(), gl.clone());
    env_none.push_forge(Ok("glab version 1.53.0\n".to_owned()));
    env_none.push_forge(Ok("[]".to_owned()));
    let res_none = prs.handle_with(&env_none, root, &gl, &req).unwrap();
    assert_eq!(res_none["kind"], "none");
    assert_eq!(res_none["provider"], "gitlab");
    assert_eq!(res_none["canCreate"], false);
    assert_eq!(res_none["blockReason"], "gitlabReadOnly");
}

#[test]
fn github_pr_none_view_computes_bases_default_guide_and_allows_base() {
    let root = Path::new("/repo");
    let mut prs = PullRequests::default();
    assert!(prs.allows_base("anything-before-pr"));

    // On default branch with uncommitted edits -> canGuideDefault with suggestedBranch.
    let mut on_main = github_status();
    on_main["branch"] = json!("main");
    on_main["push"]["branch"] = json!("main");
    on_main["tracked"] = json!(2);
    on_main["upstream"] = json!({ "name": "origin/main", "ahead": 1, "behind": 0 });
    on_main["files"] = json!([
        { "path": "a.rs", "oldPath": Value::Null, "status": "modified", "insertions": 1, "deletions": 0 }
    ]);

    let env = MockEnv::new(github_config(), on_main.clone());
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok("[]".to_owned()));
    let req = json!({ "action": "pr", "project": "/repo", "version": 1 });
    let res = prs.handle_with(&env, root, &on_main, &req).unwrap();
    assert_eq!(res["kind"], "none");
    assert_eq!(res["isDefaultBranch"], true);
    assert_eq!(res["canGuideDefault"], true);
    assert_eq!(res["suggestedBranch"], "feat/migrate-github-pr-flow");
    assert_eq!(res["baseChoices"], json!(["main", "feature", "release"]));
    assert!(prs.allows_base("main"));
    assert!(prs.allows_base("release"));
    assert!(!prs.allows_base("unknown-branch"));
}

#[test]
fn merge_options_and_merge_pr_enforce_github_rulesets_and_single_shot() {
    let root = Path::new("/repo");
    let st = github_status();
    let env = MockEnv::new(github_config(), st.clone());

    // 1) Load open PR.
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok(json!([{
        "number": 42,
        "state": "OPEN",
        "isDraft": false,
        "url": "https://github.com/octo/kettu/pull/42",
        "headRefName": "feature",
        "headRepositoryOwner": { "login": "octo" },
        "updatedAt": "2025-05-01T12:10:00Z"
    }])
    .to_string()));
    let clean_pr = json!({
        "number": 42,
        "title": "Ready PR",
        "state": "OPEN",
        "isDraft": false,
        "url": "https://github.com/octo/kettu/pull/42",
        "headRefName": "feature",
        "baseRefName": "main",
        "headRefOid": OID_A,
        "reviewDecision": "APPROVED",
        "mergeStateStatus": "CLEAN",
        "statusCheckRollup": [{ "name": "ci", "status": "COMPLETED", "conclusion": "SUCCESS" }],
        "updatedAt": "2025-05-01T12:10:00Z",
        "createdAt": "2025-05-01T11:00:00Z"
    })
    .to_string();
    env.push_forge(Ok(clean_pr.clone()));

    let mut prs = PullRequests::default();
    prs.handle_with(
        &env,
        root,
        &st,
        &json!({ "action": "pr", "project": "/repo", "version": 1 }),
    )
    .unwrap();

    // 2) mergeOptions: first poll has mismatched headRefOid -> rechecks once -> linear history strips merge.
    let gql_mismatch = json!({
        "data": {
            "repository": {
                "squashMergeAllowed": true,
                "mergeCommitAllowed": true,
                "rebaseMergeAllowed": true,
                "viewerPermission": "WRITE",
                "viewerDefaultMergeMethod": "MERGE",
                "pullRequest": {
                    "headRefOid": OID_B,
                    "mergeStateStatus": "CLEAN",
                    "isInMergeQueue": false,
                    "isMergeQueueEnabled": false,
                    "baseRef": { "rules": { "nodes": [] }, "branchProtectionRule": null }
                }
            }
        }
    })
    .to_string();
    let gql_ready = json!({
        "data": {
            "repository": {
                "squashMergeAllowed": true,
                "mergeCommitAllowed": true,
                "rebaseMergeAllowed": true,
                "viewerPermission": "WRITE",
                "viewerDefaultMergeMethod": "MERGE",
                "pullRequest": {
                    "headRefOid": OID_A,
                    "mergeStateStatus": "CLEAN",
                    "isInMergeQueue": false,
                    "isMergeQueueEnabled": false,
                    "baseRef": {
                        "rules": {
                            "nodes": [
                                {
                                    "type": "PULL_REQUEST",
                                    "parameters": { "allowedMergeMethods": ["SQUASH", "MERGE"] }
                                },
                                { "type": "REQUIRED_LINEAR_HISTORY", "parameters": {} }
                            ]
                        },
                        "branchProtectionRule": null
                    }
                }
            }
        }
    })
    .to_string();
    env.push_forge(Ok(clean_pr.clone()));
    env.push_forge(Ok(gql_mismatch));
    env.push_forge(Ok(clean_pr.clone()));
    env.push_forge(Ok(gql_ready.clone()));

    let opts = prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({ "action": "mergeOptions", "project": "/repo", "version": 1 }),
        )
        .unwrap();
    assert_eq!(
        opts,
        json!({
            "kind": "options",
            "headOid": OID_A,
            "base": "main",
            "methods": ["squash"],
            "defaultMethod": "squash",
            "blocker": Value::Null
        })
    );

    // Unconfirmed or disallowed method rejected without consuming merge_options.
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "mergePr",
                "project": "/repo",
                "version": 1,
                "confirmed": false,
                "headOid": OID_A,
                "base": "main",
                "method": "squash"
            }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "mergePr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "headOid": OID_A,
                "base": "main",
                "method": "merge"
            }),
        ),
        Err("operation_restricted")
    );

    // Confirmed mergePr: PUT returns transport error, re-read confirms MERGED without replaying PUT.
    env.push_forge(Ok(clean_pr));
    env.push_forge(Ok(gql_ready));
    env.push_forge(Err("request_failed"));
    env.push_forge(Ok(sample_gh_pr_json("MERGED", "UNKNOWN")));

    let merged = prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "mergePr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "headOid": OID_A,
                "base": "main",
                "method": "squash"
            }),
        )
        .unwrap();
    assert_eq!(merged["kind"], "merged");
    assert_eq!(merged["pr"]["state"], "merged");

    // Verify PUT was sent exactly once with JSON stdin.
    let calls = env.calls();
    let put_calls: Vec<_> = calls
        .iter()
        .filter(|(t, a, _)| t == "gh" && a.iter().any(|x| x == "PUT"))
        .collect();
    assert_eq!(put_calls.len(), 1);
    let put_body: Value = serde_json::from_slice(put_calls[0].2.as_deref().unwrap()).unwrap();
    assert_eq!(put_body, json!({ "merge_method": "squash", "sha": OID_A }));

    // Replaying mergePr fails because PR state was consumed.
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "mergePr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "headOid": OID_A,
                "base": "main",
                "method": "squash"
            }),
        ),
        Err("operation_restricted")
    );
}

#[test]
fn gitlab_merge_options_and_merge_pr_handle_ff_squash_and_trains() {
    let root = Path::new("/repo");
    let gl = gitlab_status();
    let env = MockEnv::new(gitlab_config(), gl.clone());

    let mr_raw = json!({
        "iid": 9,
        "title": "GitLab MR",
        "state": "opened",
        "draft": false,
        "source_branch": "feature",
        "target_branch": "main",
        "sha": OID_A,
        "web_url": "https://gitlab.com/org/sub/kettu/-/merge_requests/9",
        "detailed_merge_status": "mergeable",
        "squash_on_merge": true,
        "user": { "can_merge": true },
        "head_pipeline": { "status": "success" },
        "updated_at": "2025-05-01T12:00:00Z",
        "created_at": "2025-05-01T11:00:00Z"
    })
    .to_string();
    let proj_raw = json!({
        "merge_method": "ff",
        "squash_option": "default_on",
        "merge_trains_enabled": false
    })
    .to_string();

    // Load MR via pr.
    env.push_forge(Ok("glab version 1.53.0\n".to_owned()));
    env.push_forge(Ok(format!("[{mr_raw}]")));
    env.push_forge(Ok(mr_raw.clone()));
    let mut prs = PullRequests::default();
    prs.handle_with(
        &env,
        root,
        &gl,
        &json!({ "action": "pr", "project": "/repo", "version": 1 }),
    )
    .unwrap();

    // mergeOptions returns [squash, rebase] with default squash.
    env.push_forge(Ok(mr_raw.clone()));
    env.push_forge(Ok(proj_raw.clone()));
    let opts = prs
        .handle_with(
            &env,
            root,
            &gl,
            &json!({ "action": "mergeOptions", "project": "/repo", "version": 1 }),
        )
        .unwrap();
    assert_eq!(
        opts,
        json!({
            "kind": "options",
            "headOid": OID_A,
            "base": "main",
            "methods": ["squash", "rebase"],
            "defaultMethod": "squash",
            "blocker": Value::Null
        })
    );

    // mergePr calls glab api --method PUT with encoded project path.
    env.push_forge(Ok(mr_raw));
    env.push_forge(Ok(proj_raw));
    env.push_forge(Ok(json!({ "state": "merged" }).to_string()));
    let merged = prs
        .handle_with(
            &env,
            root,
            &gl,
            &json!({
                "action": "mergePr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "headOid": OID_A,
                "base": "main",
                "method": "squash"
            }),
        )
        .unwrap();
    assert_eq!(merged["kind"], "merged");
    let calls = env.calls();
    let put = calls
        .iter()
        .find(|(t, a, _)| t == "glab" && a.iter().any(|x| x == "PUT"))
        .unwrap();
    assert_eq!(
        put.1,
        vec![
            "api",
            "--hostname",
            "gitlab.com",
            "--method",
            "PUT",
            "projects/org%2Fsub%2Fkettu/merge_requests/9/merge",
            "-f",
            &format!("sha={OID_A}"),
            "-F",
            "squash=true"
        ]
    );
}

#[test]
fn create_pr_validates_pushes_first_blocks_replay_and_recovers_existing() {
    let root = Path::new("/repo");
    let mut st = github_status();
    st["upstream"] = Value::Null;
    st["push"]["setUpstream"] = json!(true);

    let env = MockEnv::new(github_config(), st.clone());
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok("[]".to_owned()));
    let mut prs = PullRequests::default();
    let none = prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({ "action": "pr", "project": "/repo", "version": 1 }),
        )
        .unwrap();
    assert_eq!(none["kind"], "none");
    assert_eq!(none["canCreate"], true);
    assert_eq!(none["pushesFirst"], true);
    let token = none["confirmToken"].as_str().unwrap().to_owned();
    let expected = none["target"].clone();

    // Validation failures reject BEFORE consuming state or token.
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "createPr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "confirmToken": token,
                "title": "Valid",
                "body": "contains SECRET_VALUE",
                "base": "main",
                "draft": false,
                "expected": expected
            }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "createPr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "confirmToken": token,
                "title": "Same branch",
                "body": "",
                "base": "feature",
                "draft": false,
                "expected": expected
            }),
        ),
        Err("operation_restricted")
    );
    assert!(prs.allows_base("main"));
    assert_eq!(env.push_calls.get(), 0);

    // Valid createPr pushes first, sends body via stdin, and creates PR.
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok("[]".to_owned()));
    env.push_forge(Ok("https://github.com/octo/kettu/pull/99\n".to_owned()));
    env.push_forge(Ok(json!({
        "number": 99,
        "title": "Add PR migration",
        "state": "OPEN",
        "isDraft": true,
        "url": "https://github.com/octo/kettu/pull/99",
        "headRefName": "feature",
        "baseRefName": "main",
        "headRefOid": OID_A,
        "mergeStateStatus": "UNKNOWN",
        "statusCheckRollup": [],
        "updatedAt": "2025-05-01T12:10:00Z",
        "createdAt": "2025-05-01T12:10:00Z"
    })
    .to_string()));

    let created = prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "createPr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "confirmToken": token,
                "title": "  Add PR migration  ",
                "body": "Detailed summary\nline 2",
                "base": "main",
                "draft": true,
                "expected": expected
            }),
        )
        .unwrap();
    assert_eq!(created["kind"], "created");
    assert_eq!(created["existing"], false);
    assert_eq!(created["pr"]["number"], 99);
    assert_eq!(created["pr"]["state"], "draft");
    assert_eq!(env.push_calls.get(), 1);

    let create_call = env
        .calls()
        .into_iter()
        .find(|(t, a, _)| t == "gh" && a.len() >= 2 && a[0] == "pr" && a[1] == "create")
        .unwrap();
    assert!(create_call.1.contains(&"--body-file=-".to_owned()));
    assert!(create_call.1.contains(&"--draft".to_owned()));
    assert_eq!(
        create_call.2.as_deref(),
        Some(b"Detailed summary\nline 2".as_slice())
    );

    // Replaying the consumed confirmToken on a fresh PullRequests instance is blocked.
    let mut fresh_prs = PullRequests::default();
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok("[]".to_owned()));
    let _ = fresh_prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({ "action": "pr", "project": "/repo", "version": 2 }),
        )
        .unwrap();
    assert_eq!(
        fresh_prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "createPr",
                "project": "/repo",
                "version": 2,
                "confirmed": true,
                "confirmToken": token,
                "title": "Replay",
                "body": "",
                "base": "main",
                "draft": false,
                "expected": expected
            }),
        ),
        Err("operation_restricted")
    );
}

#[test]
fn create_pr_preflight_guards_and_uncertain_recovery() {
    let root = Path::new("/repo");
    let st = github_status();
    let mut drifted = st.clone();
    drifted["oid"] = json!(OID_B);

    // 1) OID drift rejected before forge or push.
    let env = MockEnv::new(github_config(), drifted);
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok("[]".to_owned()));
    let mut prs = PullRequests::default();
    let none = prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({ "action": "pr", "project": "/repo", "version": 1 }),
        )
        .unwrap();
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "createPr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "confirmToken": none["confirmToken"],
                "title": "Drifted",
                "body": "",
                "base": "main",
                "draft": false,
                "expected": none["target"]
            }),
        ),
        Err("operation_restricted")
    );
    assert_eq!(env.push_calls.get(), 0);

    // 2) gh pr create failure returns uncertain when no blocking PR exists.
    let env2 = MockEnv::new(github_config(), st.clone());
    env2.push_forge(Ok(gh_auth_ready_json()));
    env2.push_forge(Ok("[]".to_owned()));
    let mut prs2 = PullRequests::default();
    let none2 = prs2
        .handle_with(
            &env2,
            root,
            &st,
            &json!({ "action": "pr", "project": "/repo", "version": 1 }),
        )
        .unwrap();
    env2.push_forge(Ok(gh_auth_ready_json()));
    env2.push_forge(Ok("[]".to_owned()));
    env2.push_forge(Err("request_failed")); // gh pr create failed
    env2.push_forge(Ok("[]".to_owned())); // blocking PR check finds none
    let res = prs2
        .handle_with(
            &env2,
            root,
            &st,
            &json!({
                "action": "createPr",
                "project": "/repo",
                "version": 1,
                "title": "Network flake",
                "body": "",
                "base": "main",
                "draft": false,
                "confirmToken": none2["confirmToken"],
                "expected": none2["target"]
            }),
        )
        .unwrap();
    assert_eq!(res, json!({ "kind": "uncertain" }));
}

#[test]
fn publish_repo_validates_preflights_and_calls_gh_repo_create() {
    let root = Path::new("/repo");
    let mut st = github_status();
    st["remote"] = Value::Null;
    st["upstream"] = Value::Null;
    st["push"] = json!({ "kind": "noRemote" });

    let env = MockEnv::new("", st.clone());
    let mut prs = PullRequests::default();

    // Invalid name and unconfirmed rejected.
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "publishRepo",
                "project": "/repo",
                "version": 1,
                "confirmed": false,
                "name": "kettu-demo",
                "visibility": "private"
            }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "publishRepo",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "name": "-bad-name",
                "visibility": "private"
            }),
        ),
        Err("invalid_request")
    );

    // Signed out gh -> auth_required (both --json hosts and plain status fallback fail).
    env.push_forge(Err("auth_required"));
    env.push_forge(Err("auth_required"));
    assert_eq!(
        prs.handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "publishRepo",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "name": "kettu-demo",
                "visibility": "private"
            }),
        ),
        Err("auth_required")
    );

    // Happy path calls gh repo create with exact flags.
    let env_ok = MockEnv::new("", st.clone());
    env_ok.push_forge(Ok(gh_auth_ready_json()));
    env_ok.push_forge(Ok("https://github.com/octo/kettu-demo\n".to_owned()));
    let res = prs
        .handle_with(
            &env_ok,
            root,
            &st,
            &json!({
                "action": "publishRepo",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "name": "kettu-demo",
                "visibility": "private"
            }),
        )
        .unwrap();
    assert_eq!(res, json!({ "kind": "done" }));
    let calls = env_ok.calls();
    assert_eq!(
        calls.last().unwrap().1,
        vec![
            "repo",
            "create",
            "kettu-demo",
            "--private",
            "--source=/repo",
            "--remote=origin",
            "--push"
        ]
    );

    // Verify PULL_REQUEST_FIELDS & parse_config_entries sanity.
    assert!(PULL_REQUEST_FIELDS.contains("statusCheckRollup"));
    assert_eq!(
        parse_config_entries("a\nb\0c\nd\0"),
        vec![("a", "b"), ("c", "d")]
    );
}

#[test]
fn fork_create_pr_uses_owner_head_and_recovers_existing_pr_race() {
    let root = Path::new("/repo");
    let fork_cfg = concat!(
        "remote.origin.url\nhttps://github.com/octo/kettu.git\0",
        "remote.fork.url\nhttps://github.com/fork-user/kettu.git\0",
        "branch.main.remote\norigin\0",
        "branch.main.pushremote\nfork\0",
    );
    let mut st = github_status();
    st["branch"] = json!("main");
    st["push"] = json!({
        "kind": "remote",
        "remote": "fork",
        "branch": "main",
        "setUpstream": false,
        "allowed": true
    });

    let env = MockEnv::new(fork_cfg, st.clone());
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok("[]".to_owned()));
    let mut prs = PullRequests::default();
    let none = prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({ "action": "pr", "project": "/repo", "version": 1 }),
        )
        .unwrap();
    assert_eq!(none["canCreate"], true);
    assert_eq!(none["defaultBase"], "main");
    assert_eq!(none["target"]["baseRepo"], "octo/kettu");
    assert_eq!(none["target"]["headRepo"], "fork-user/kettu");
    assert_eq!(none["target"]["headRef"], "main");

    // gh pr create fails due to concurrent PR creation -> blocking check recovers existing PR.
    env.push_forge(Ok(gh_auth_ready_json()));
    env.push_forge(Ok("[]".to_owned()));
    env.push_forge(Err("request_failed"));
    env.push_forge(Ok(json!([{
        "number": 105,
        "state": "OPEN",
        "isDraft": false,
        "url": "https://github.com/octo/kettu/pull/105",
        "headRefName": "main",
        "headRepositoryOwner": { "login": "fork-user" },
        "updatedAt": "2025-05-01T12:15:00Z"
    }])
    .to_string()));
    env.push_forge(Ok(json!({
        "number": 105,
        "title": "Fork main into upstream main",
        "state": "OPEN",
        "isDraft": false,
        "url": "https://github.com/octo/kettu/pull/105",
        "headRefName": "main",
        "baseRefName": "main",
        "headRefOid": OID_A,
        "mergeStateStatus": "CLEAN",
        "statusCheckRollup": [],
        "updatedAt": "2025-05-01T12:15:00Z",
        "createdAt": "2025-05-01T12:15:00Z"
    })
    .to_string()));

    let res = prs
        .handle_with(
            &env,
            root,
            &st,
            &json!({
                "action": "createPr",
                "project": "/repo",
                "version": 1,
                "confirmed": true,
                "confirmToken": none["confirmToken"],
                "title": "Fork main into upstream main",
                "body": "",
                "base": "main",
                "draft": false,
                "expected": none["target"]
            }),
        )
        .unwrap();
    assert_eq!(res["kind"], "created");
    assert_eq!(res["existing"], true);
    assert_eq!(res["pr"]["number"], 105);

    let create_call = env
        .calls()
        .into_iter()
        .find(|(t, a, _)| t == "gh" && a.len() >= 2 && a[0] == "pr" && a[1] == "create")
        .unwrap();
    assert!(create_call.1.contains(&"--head=fork-user:main".to_owned()));
    assert!(create_call.1.contains(&"--body=".to_owned()));
    assert!(create_call.2.is_none());
}

#[test]
fn create_does_not_report_success_for_an_unverified_pull_request_or_push_again() {
    let root = Path::new("/repo");
    let mut status = github_status();
    status["upstream"]["ahead"] = json!(1);
    for drift in [true, false] {
        let env = MockEnv::new(github_config(), status.clone());
        let mut prs = PullRequests::default();
        env.push_forge(Ok(gh_auth_ready_json()));
        env.push_forge(Ok("[]".to_owned()));
        let none = prs
            .handle_with(
                &env,
                root,
                &status,
                &json!({"action":"pr","project":"/repo","version":1}),
            )
            .unwrap();
        let request = json!({
            "action":"createPr","project":"/repo","version":1,"title":"Create","body":"",
            "base":"main","draft":false,"confirmed":true,
            "confirmToken":none["confirmToken"],"expected":none["target"]
        });
        let mut after = github_status();
        if drift {
            after["oid"] = json!(OID_B);
        }
        env.after_push.replace(Some(after));
        env.push_forge(Ok(gh_auth_ready_json()));
        env.push_forge(Ok("[]".to_owned()));
        env.push_forge(Ok("https://github.com/octo/kettu/pull/99\n".to_owned()));
        env.push_forge(Err("request_failed"));
        let result = prs.handle_with(&env, root, &status, &request);
        if drift {
            assert_eq!(result, Err("operation_restricted"));
        } else {
            assert_eq!(result, Ok(json!({"kind":"uncertain"})));
        }
        assert!(prs.handle_with(&env, root, &status, &request).is_err());
        assert_eq!(env.push_calls.get(), 1);
        let creates = env
            .calls()
            .iter()
            .filter(|(_, args, _)| args.get(1).is_some_and(|s| s == "create"))
            .count();
        assert_eq!(creates, usize::from(!drift));
    }
}

#[test]
fn a_merge_on_another_revision_cannot_confirm_a_failed_request() {
    use super::merge::{Confirmation, MergeOutcome, MergeTarget, merge_pull_request};
    use super::model::{HostingProvider, MergeMethod};

    let target = MergeTarget {
        provider: HostingProvider::Github,
        url: "https://github.com/octo/kettu/pull/42".into(),
        owner: "octo".into(),
        repo: "kettu".into(),
        number: 42,
        gitlab: None,
    };
    for already_merged in [true, false] {
        let env = MockEnv::new(github_config(), github_status());
        let merged = sample_gh_pr_json("MERGED", "UNKNOWN").replace(OID_A, OID_B);
        let mut open: Value = serde_json::from_str(&sample_gh_pr_json("OPEN", "CLEAN")).unwrap();
        open["statusCheckRollup"] = json!([]);
        env.push_forge(Ok(if already_merged {
            merged.clone()
        } else {
            open.to_string()
        }));
        env.push_forge(Ok(json!({"data":{"repository":{
            "viewerPermission":"WRITE","squashMergeAllowed":true,
            "pullRequest":{"headRefOid":OID_A,"mergeStateStatus":"CLEAN","baseRef":{}}
        }}})
        .to_string()));
        if !already_merged {
            env.push_forge(Err("request_failed"));
            env.push_forge(Ok(merged));
        }
        let outcome = merge_pull_request(
            &|r, tool, args, input| env.forge(r, tool, args, input),
            Path::new("/repo"),
            &target,
            Confirmation {
                head_oid: OID_A,
                base: "main",
                method: MergeMethod::Squash,
            },
            0,
            env.now_ms(),
        );
        assert_eq!(
            outcome,
            MergeOutcome::Failed {
                reason: "stale",
                blocker: None
            }
        );
        assert_eq!(
            env.calls()
                .iter()
                .filter(|(_, args, _)| args.iter().any(|s| s == "PUT"))
                .count(),
            usize::from(!already_merged)
        );
    }
}
