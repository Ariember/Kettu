//! Isolated regression tests for the native desktop `worktrees` service.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::Worktrees;
use super::paths::{HOST_IS_WINDOWS, canonicalize_clean};
use super::sanitize::sanitize_worktree_text;

const SECRET_TOKEN: &str = "sk-worktree-canary-secret-1234567890abcdef";
const SECRET_GH: &str = "ghp_WorktreeSecretCanaryToken9876543210";
const SECRET_NPM: &str = "npm_WorktreeSecretNpmToken1234567890";
const SECRET_PASS: &str = "SuperSecretPass9988";
const OTHER_SESSION_ID: &str = "sess-other-private-id-7741";

struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    profile: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("create tempdir");
        let root_str = canonicalize_clean(&tmp.path().to_string_lossy(), HOST_IS_WINDOWS)
            .unwrap_or_else(|| tmp.path().to_string_lossy().into_owned());
        let root = PathBuf::from(root_str);
        let profile = root.join("profile");
        fs::create_dir_all(profile.join("state")).expect("create profile state dir");
        Self {
            _tmp: tmp,
            root,
            profile,
        }
    }

    fn write_profile_json(&self, rel: &str, value: &Value) {
        let path = self.profile.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, serde_json::to_vec_pretty(value).unwrap()).expect("write json");
    }

    fn init_repo(&self, rel: &str) -> (PathBuf, String) {
        let repo = self.root.join(rel);
        fs::create_dir_all(&repo).expect("create repo dir");
        run_git(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("README.md"), "initial\n").expect("write readme");
        run_git(&repo, &["add", "README.md"]);
        run_git(&repo, &["commit", "-m", "initial commit"]);
        let oid = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        (repo, oid)
    }

    fn add_worktree(&self, repo: &Path, wt_rel: &str, branch: &str) -> PathBuf {
        let wt = self.root.join(wt_rel);
        if let Some(parent) = wt.parent() {
            fs::create_dir_all(parent).expect("create wt parent");
        }
        run_git(
            repo,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                &wt.to_string_lossy(),
                "main",
            ],
        );
        wt
    }
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Kettu Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Kettu Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed in {}: {}",
        args,
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 git output")
}

fn make_session(
    id: &str,
    project_path: &Path,
    title: Option<&str>,
    worktree: Option<Value>,
) -> Value {
    let mut rec = json!({
        "id": id,
        "agentId": "codex",
        "acpSessionId": "",
        "projectPath": project_path.to_string_lossy(),
        "title": title,
        "createdAt": 1_700_000_000_000u64,
        "updatedAt": 1_700_000_010_000u64,
        "lastViewedAt": null,
        "parentId": null,
        "origin": "user",
        "description": null,
        "branch": null,
        "archivedAt": null,
    });
    if let Some(wt) = worktree {
        rec["worktree"] = wt;
    }
    rec
}

fn make_project(path: &Path, name: &str) -> Value {
    json!({
        "path": path.to_string_lossy(),
        "name": name,
        "addedAt": 1_700_000_000_000u64,
        "lastOpenedAt": 1_700_000_010_000u64,
        "archivedAt": null,
        "folders": [],
        "ignoreRepositories": [],
        "rememberedRepositories": [],
    })
}

#[test]
fn inspect_single_repo_clean_dirty_unpushed_and_removal_choices() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("workspace/app");
    let wt = fx.add_worktree(&repo, "workspace/app-worktrees/fix-auth", "kettu/fix-auth");

    let mut archived_session = make_session(
        "sess-archived",
        &repo,
        Some("Old"),
        Some(json!({
            "path": wt.to_string_lossy(),
            "branch": "kettu/fix-auth",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    archived_session["archivedAt"] = json!(1_700_000_020_000u64);

    let mut subagent_session = make_session(
        "sess-sub",
        &repo,
        Some("Sub"),
        Some(json!({
            "path": wt.to_string_lossy(),
            "branch": "kettu/fix-auth",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    subagent_session["origin"] = json!("subagent");
    subagent_session["parentId"] = json!("sess-1");

    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("sess-1", &repo, Some("Fix auth"), Some(json!({
                    "path": wt.to_string_lossy(),
                    "branch": "kettu/fix-auth",
                    "base": "main",
                    "baseOid": base_oid,
                }))),
                make_session(OTHER_SESSION_ID, &repo, Some("Parallel review session"), Some(json!({
                    "path": wt.to_string_lossy(),
                    "branch": "kettu/fix-auth",
                    "base": "main",
                    "baseOid": base_oid,
                }))),
                // Archived session sharing the worktree must not count as an active other.
                archived_session,
                // Subagent sharing the worktree must not count.
                subagent_session,
            ]
        }),
    );

    let mut svc = Worktrees::default();
    let res = svc
        .service(
            &fx.profile,
            1,
            Some("sess-1"),
            &json!({ "action": "inspect" }),
        )
        .expect("inspect clean merged worktree");

    assert_eq!(res["kind"], "worktree");
    assert_eq!(res["version"], 1);
    let snap = &res["worktree"];
    assert_eq!(snap["branch"], "kettu/fix-auth");
    assert_eq!(snap["base"], "main");
    assert_eq!(snap["baseOid"], base_oid);
    assert_eq!(snap["state"], "ready");
    assert_eq!(snap["exists"], true);
    assert_eq!(snap["branchExists"], true);
    assert_eq!(snap["head"], base_oid);
    assert_eq!(snap["uncommitted"], 0);
    assert_eq!(snap["unpushed"], 0);
    assert_eq!(snap["merged"], true);
    assert_eq!(snap["unsavedHead"], false);
    assert_eq!(snap["unlisted"], false);
    assert_eq!(snap["otherSessions"], 1);
    assert_eq!(
        snap["otherSessionTitles"],
        json!(["Parallel review session"])
    );
    assert_eq!(snap["canRetrySetup"], false);
    assert_eq!(snap["canSkipSetup"], false);
    assert_eq!(snap["canViewSetupLog"], true);
    assert_eq!(snap["canRemove"], true);
    assert_eq!(snap["removalChoice"], "branch");

    let serialized = serde_json::to_string(&res).unwrap();
    assert!(!serialized.contains(OTHER_SESSION_ID));

    // Create an unpushed commit and uncommitted files -> removalChoice becomes "atStake".
    fs::write(wt.join("change.txt"), "hello\n").unwrap();
    run_git(&wt, &["add", "change.txt"]);
    run_git(&wt, &["commit", "-m", "feat: add change"]);
    fs::write(wt.join("dirty.txt"), "wip\n").unwrap();
    fs::write(wt.join("README.md"), "modified\n").unwrap();

    let res2 = svc
        .service(
            &fx.profile,
            1,
            Some("sess-1"),
            &json!({ "action": "inspect" }),
        )
        .expect("inspect dirty worktree");
    assert_eq!(res2["version"], 2);
    assert_eq!(res2["worktree"]["uncommitted"], 2);
    assert_eq!(res2["worktree"]["unpushed"], 1);
    assert_eq!(res2["worktree"]["merged"], false);
    assert_eq!(res2["worktree"]["removalChoice"], "atStake");
}

#[test]
fn inspect_multi_repo_task_folder_hides_paths_and_mints_opaque_handles() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (frontend, f_oid) = fx.init_repo("workspace/frontend");
    let (backend, _b_oid) = fx.init_repo("workspace/backend");
    let rogue = fx.root.join("outside/rogue");
    fs::create_dir_all(&rogue).unwrap();

    let wt_root = fx.root.join("workspace-worktrees/task-1");
    let wt_frontend = fx.add_worktree(
        &frontend,
        "workspace-worktrees/task-1/frontend",
        "kettu/task-1",
    );
    // Add an extra unique file in the container outside child repos.
    fs::write(wt_root.join("notes.md"), "extra file\n").unwrap();

    fx.write_profile_json(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [make_project(&workspace, "Workspace")]
        }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("sess-multi", &workspace, Some("Multi repo"), Some(json!({
                    "path": wt_root.to_string_lossy(),
                    "branch": "kettu/task-1",
                    "base": "main",
                    "baseOid": f_oid,
                    "pending": true,
                    "repositories": [
                        {
                            "repo": frontend.to_string_lossy(),
                            "path": wt_frontend.to_string_lossy(),
                            "base": "main",
                            "baseOid": f_oid,
                        }
                    ]
                })))
            ]
        }),
    );

    let mut svc = Worktrees::default();
    let res = svc
        .service(
            &fx.profile,
            2,
            Some("sess-multi"),
            &json!({ "action": "inspect" }),
        )
        .expect("inspect multi-repo task folder");

    let snap = &res["worktree"];
    assert_eq!(snap["state"], "setup-failed");
    assert_eq!(snap["canRetrySetup"], true);
    assert_eq!(snap["canSkipSetup"], true);
    assert_eq!(snap["canViewSetupLog"], true);
    assert_eq!(snap["canRemove"], true);
    assert_eq!(snap["uncommitted"], 1); // container extra file counted
    assert_eq!(snap["failure"]["stage"], "setup");
    assert!(
        snap["failure"]["message"]
            .as_str()
            .unwrap()
            .contains("interrupted")
    );

    let repos = snap["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0]["name"], "frontend");
    assert_eq!(snap["repositoriesOmitted"], 0);

    let addable = snap["addableRepositories"].as_array().unwrap();
    assert_eq!(addable.len(), 1);
    assert_eq!(addable[0]["name"], "backend");
    assert_eq!(addable[0]["location"], "backend");
    let handle = addable[0]["handle"].as_str().unwrap();
    assert_eq!(handle.len(), 32);
    assert!(handle.bytes().all(|b| b.is_ascii_hexdigit()));

    // Full repo paths must not leak in repositories / addableRepositories.
    let repos_json = serde_json::to_string(&snap["repositories"]).unwrap();
    let addable_json = serde_json::to_string(&snap["addableRepositories"]).unwrap();
    assert!(!repos_json.contains(&frontend.to_string_lossy().to_string()));
    assert!(!addable_json.contains(&backend.to_string_lossy().to_string()));

    // Unauthorized rogue repositoryPath is rejected BEFORE needs_host.
    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("sess-multi"),
            &json!({
                "action": "addRepository",
                "version": res["version"],
                "repositoryPath": rogue.to_string_lossy(),
            })
        ),
        Err("operation_restricted")
    );

    // Relative or traversal repositoryPath is rejected with invalid_request.
    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("sess-multi"),
            &json!({
                "action": "addRepository",
                "version": res["version"],
                "repositoryPath": "../outside/rogue",
            })
        ),
        Err("invalid_request")
    );

    // Unknown valid-hex repoHandle is rejected with conflict.
    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("sess-multi"),
            &json!({
                "action": "addRepository",
                "version": res["version"],
                "repoHandle": "0123456789abcdef0123456789abcdef",
            })
        ),
        Err("conflict")
    );

    // Adding an already-present repositoryPath refreshes without duplicate execution.
    let already = svc
        .service(
            &fx.profile,
            2,
            Some("sess-multi"),
            &json!({
                "action": "addRepository",
                "version": res["version"],
                "repositoryPath": frontend.to_string_lossy(),
            }),
        )
        .expect("already-present repo refreshes idempotently");
    assert_eq!(already["kind"], "worktree");
    assert_eq!(already["version"], 2);
    let fresh_handle = already["worktree"]["addableRepositories"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();

    // Valid new addRepository via opaque handle delegates cleanly before any side effect.
    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("sess-multi"),
            &json!({
                "action": "addRepository",
                "version": already["version"],
                "repoHandle": fresh_handle,
                "base": "main",
            })
        ),
        Err("needs_host")
    );
    // Verify no side effect occurred in wt_root.
    assert!(!wt_root.join("backend").exists());
}

#[test]
fn rejects_invalid_envelopes_and_unexpected_fields() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/b", "kettu/b");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s1", &repo, Some("S1"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/b",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let v = insp["version"].as_u64().unwrap();

    for (payload, expected) in [
        (json!(null), "invalid_request"),
        (json!("inspect"), "invalid_request"),
        (
            json!({ "action": "delete", "version": v }),
            "invalid_request",
        ),
        (
            json!({ "action": "inspect", "sessionId": "s1" }),
            "unexpected_field",
        ),
        (
            json!({ "action": "inspect", "path": wt.to_string_lossy() }),
            "unexpected_field",
        ),
        (
            json!({ "action": "inspect", "command": "rm -rf /" }),
            "unexpected_field",
        ),
        (
            json!({ "action": "retrySetup", "version": v, "confirmed": false }),
            "invalid_request",
        ),
        (
            json!({ "action": "retrySetup", "version": v, "confirmed": "yes" }),
            "invalid_request",
        ),
        (
            json!({ "action": "skipSetup", "version": v, "confirmed": false }),
            "invalid_request",
        ),
        (
            json!({ "action": "remove", "version": v, "branch": "force" }),
            "invalid_request",
        ),
        (
            json!({ "action": "remove", "version": v, "branch": "keep", "stopOthers": "yes" }),
            "invalid_request",
        ),
        (
            json!({ "action": "remove", "version": v, "branch": "keep", "extra": true }),
            "unexpected_field",
        ),
        (
            json!({ "action": "addRepository", "version": v }),
            "invalid_request",
        ),
        (
            json!({ "action": "addRepository", "version": v, "repoHandle": "not-hex" }),
            "invalid_request",
        ),
        (
            json!({
                "action": "addRepository",
                "version": v,
                "repoHandle": "0123456789abcdef0123456789abcdef",
                "repositoryPath": repo.to_string_lossy(),
            }),
            "invalid_request",
        ),
        (
            json!({ "action": "setupLog", "version": 0 }),
            "invalid_request",
        ),
        (
            json!({ "action": "setupLog", "version": v, "from": -1 }),
            "invalid_request",
        ),
        (
            json!({ "action": "setupLog", "version": v, "from": 1.5 }),
            "invalid_request",
        ),
        (
            json!({ "action": "setupLog", "version": v, "from": 100_000_001 }),
            "invalid_request",
        ),
        (
            json!({ "action": "setupLog", "version": v, "path": "/etc/passwd" }),
            "unexpected_field",
        ),
    ] {
        assert_eq!(
            svc.service(&fx.profile, 1, Some("s1"), &payload),
            Err(expected),
            "payload: {payload}"
        );
    }

    // Unbound row -> session_not_started.
    assert_eq!(
        svc.service(&fx.profile, 99, None, &json!({ "action": "inspect" })),
        Err("session_not_started")
    );
    // Missing session -> session_closed.
    assert_eq!(
        svc.service(
            &fx.profile,
            99,
            Some("missing"),
            &json!({ "action": "inspect" })
        ),
        Err("session_closed")
    );
    // Stale version -> conflict.
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": 999 })
        ),
        Err("conflict")
    );
}

#[test]
fn setup_log_redacts_secrets_strips_ansi_slices_offsets_and_truncates_tail() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/log", "kettu/log");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s1", &repo, Some("Log"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/log",
                "base": "main",
                "baseOid": base_oid,
                "pending": true,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let v = insp["version"].as_u64().unwrap();

    // Default cold mode returns empty log without waking host.
    let empty = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": v }),
        )
        .unwrap();
    assert_eq!(
        empty,
        json!({ "version": v, "log": "", "start": 0, "end": 0, "reset": true, "truncated": false })
    );

    // Inject a long secret-laden log and verify redaction + ANSI stripping + tail truncation.
    let long_body = (0..400)
        .map(|i| format!("line-{i} ok"))
        .collect::<Vec<_>>()
        .join("\n");
    let dirty_log = format!(
        "\x1b[31mERROR\x1b[0m NPM_TOKEN={SECRET_NPM} --token {SECRET_TOKEN} https://ci.test/run?access_token={SECRET_PASS}\n\
         Cookie: sid={SECRET_PASS}\n\
         {long_body}\n\
         FINAL_TAIL_MARKER"
    );
    let total_len = dirty_log.encode_utf16().count() as u32;
    svc.set_test_setup_log(&wt.to_string_lossy(), dirty_log, total_len);

    let full = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": v }),
        )
        .unwrap();
    assert_eq!(full["version"], v);
    assert_eq!(full["reset"], true);
    assert_eq!(full["truncated"], true);
    let text = full["log"].as_str().unwrap();
    assert!(text.contains("FINAL_TAIL_MARKER"));
    assert!(text.encode_utf16().count() <= 16_000);
    assert!(!text.contains(SECRET_NPM));
    assert!(!text.contains(SECRET_TOKEN));
    assert!(!text.contains(SECRET_PASS));
    assert!(!text.contains("\x1b["));

    // Short secret log verifies all defense-in-depth redaction patterns directly.
    let short_log = format!(
        "NPM_TOKEN={SECRET_NPM}\n\
         --password {SECRET_PASS}\n\
         https://example.com/hook?api_key={SECRET_PASS}&ok=1\n\
         Set-Cookie: session={SECRET_PASS}\n\
         Authorization: Bearer {SECRET_GH}\n\
         http.extraheader=authorization: basic dXNlcjpwYXNz\n\
         https://alice@corp.com:{SECRET_PASS}@github.com/org/repo.git\n\
         -----BEGIN OPENSSH PRIVATE KEY-----\nsecretkeybody\n-----END OPENSSH PRIVATE KEY-----\n\
         \x1b[32mdone\x1b[0m"
    );
    let short_u16 = short_log.encode_utf16().count() as u32;
    svc.set_test_setup_log(&wt.to_string_lossy(), short_log, short_u16);

    let redacted = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": v }),
        )
        .unwrap();
    assert_eq!(redacted["truncated"], false);
    let rtext = redacted["log"].as_str().unwrap();
    for secret in [
        SECRET_NPM,
        SECRET_PASS,
        SECRET_GH,
        "dXNlcjpwYXNz",
        "secretkeybody",
        "BEGIN OPENSSH PRIVATE KEY",
        "alice@corp.com",
        "\x1b[",
    ] {
        assert!(!rtext.contains(secret), "leaked secret: {secret}");
    }
    assert!(rtext.contains("<redacted>"));
    assert!(rtext.contains("done"));

    // Incremental offset slicing (`from == start`) sets reset = false.
    let inc = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": v, "from": short_u16 - 8 }),
        )
        .unwrap();
    assert_eq!(inc["reset"], false);
    assert_eq!(inc["start"], short_u16 - 8);
    assert_eq!(inc["end"], short_u16);
    assert!(inc["log"].as_str().unwrap().contains("done"));
}

#[test]
fn version_drift_detach_duplicate_guards_and_needs_host_boundaries() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/guard", "kettu/guard");

    let write_sessions =
        |branch: &str, pending: bool, removed: Option<&str>, external: bool, with_other: bool| {
            let mut wt_obj = json!({
                "path": wt.to_string_lossy(),
                "branch": branch,
                "base": "main",
                "baseOid": base_oid,
            });
            if pending {
                wt_obj["pending"] = json!(true);
            }
            if let Some(r) = removed {
                wt_obj["removed"] = json!(r);
            }
            if external {
                wt_obj["externalWorktree"] = json!(true);
            }
            let mut sessions = vec![make_session(
                "s1",
                &repo,
                Some("Main"),
                Some(wt_obj.clone()),
            )];
            if with_other {
                sessions.push(make_session("s2", &repo, Some("Other"), Some(wt_obj)));
            }
            fx.write_profile_json(
                "state/sessions.json",
                &json!({ "version": 1, "sessions": sessions }),
            );
        };

    write_sessions("kettu/guard", true, None, false, true);
    let mut svc = Worktrees::default();
    let insp = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let v = insp["version"].as_u64().unwrap();

    // Remove while other sessions share worktree without stopOthers -> invalid_request (not needs_host).
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "remove", "version": v, "branch": "keep" })
        ),
        Err("invalid_request")
    );
    // With stopOthers: true -> delegates to host before any side effect.
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "remove", "version": v, "branch": "keep", "stopOthers": true })
        ),
        Err("needs_host")
    );
    // Valid retrySetup / skipSetup on setup-failed worktree -> needs_host before any side effect.
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "retrySetup", "version": v })
        ),
        Err("needs_host")
    );
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "skipSetup", "version": v })
        ),
        Err("needs_host")
    );
    // Worktree is completely untouched on disk.
    assert!(wt.exists());

    // Branch drift on disk invalidates view and blocks mutation with conflict.
    write_sessions("kettu/different", true, None, false, false);
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "skipSetup", "version": v })
        ),
        Err("conflict")
    );

    // Re-inspect as ready -> retrySetup and skipSetup must fail with conflict.
    write_sessions("kettu/guard", false, None, false, false);
    let ready = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let rv = ready["version"].as_u64().unwrap();
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "retrySetup", "version": rv })
        ),
        Err("conflict")
    );

    // External worktree cannot be removed or retried -> operation_restricted.
    write_sessions("kettu/guard", true, None, true, false);
    let ext = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let ev = ext["version"].as_u64().unwrap();
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "remove", "version": ev, "branch": "keep" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "retrySetup", "version": ev })
        ),
        Err("operation_restricted")
    );

    // Already removed worktree rejects duplicate removal and setupLog with conflict.
    write_sessions("kettu/guard", false, Some("worktree"), false, false);
    let rem = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(rem["worktree"]["state"], "removed");
    assert_eq!(rem["worktree"]["canRemove"], false);
    assert_eq!(rem["worktree"]["canViewSetupLog"], false);
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "remove", "version": rem["version"], "branch": "keep" })
        ),
        Err("conflict")
    );
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": rem["version"] })
        ),
        Err("conflict")
    );

    // detach(id) clears bound view so subsequent versioned requests fail with conflict.
    write_sessions("kettu/guard", false, None, false, false);
    let bound = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    svc.detach(1);
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": bound["version"] })
        ),
        Err("conflict")
    );
}

#[test]
fn plain_session_returns_none_and_unsettled_profile_delegates_to_host() {
    let fx = Fixture::new();
    let (repo, _) = fx.init_repo("repo");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("plain", &repo, Some("Plain"), None)]
        }),
    );

    let mut svc = Worktrees::default();
    let res = svc
        .service(
            &fx.profile,
            3,
            Some("plain"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(res, json!({ "kind": "none" }));

    // Active running sessions file forces needs_host so cold reads never mask live setup/removal.
    fx.write_profile_json(
        "state/running-sessions.json",
        &json!({ "version": 1, "sessions": ["plain"] }),
    );
    assert_eq!(
        svc.service(
            &fx.profile,
            3,
            Some("plain"),
            &json!({ "action": "inspect" })
        ),
        Err("needs_host")
    );
    fs::remove_file(fx.profile.join("state/running-sessions.json")).unwrap();

    // Pending update-resume marker forces needs_host.
    fx.write_profile_json("update-resume.json", &json!({ "version": 1 }));
    assert_eq!(
        svc.service(
            &fx.profile,
            3,
            Some("plain"),
            &json!({ "action": "inspect" })
        ),
        Err("needs_host")
    );
}

#[test]
fn detects_detached_unsaved_head_and_missing_folder() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/det", "kettu/det");

    // Detach HEAD and make a loose commit that isn't on kettu/det or main.
    run_git(&wt, &["checkout", "--detach", "HEAD"]);
    fs::write(wt.join("loose.txt"), "loose\n").unwrap();
    run_git(&wt, &["add", "loose.txt"]);
    run_git(&wt, &["commit", "-m", "loose commit"]);

    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-det", &repo, Some("Detached"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/det",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let res = svc
        .service(
            &fx.profile,
            5,
            Some("s-det"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(res["worktree"]["unsavedHead"], true);
    assert_eq!(res["worktree"]["removalChoice"], "atStake");

    // Remove the worktree directory externally -> state becomes "missing", exists false, canRemove true.
    fs::remove_dir_all(&wt).unwrap();
    let missing = svc
        .service(
            &fx.profile,
            5,
            Some("s-det"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(missing["worktree"]["state"], "missing");
    assert_eq!(missing["worktree"]["exists"], false);
    assert_eq!(missing["worktree"]["canRemove"], true);
    assert_eq!(missing["worktree"]["canViewSetupLog"], false);
}

#[test]
fn sanitize_handles_unicode_surrogate_safe_truncation() {
    let raw = "😀😀😀😀😀";
    let (head, trunc_head) = sanitize_worktree_text(raw, 5, 10, false);
    assert!(trunc_head);
    assert_eq!(head, "😀😀");
    let (tail, trunc_tail) = sanitize_worktree_text(raw, 5, 10, true);
    assert!(trunc_tail);
    assert_eq!(tail, "😀😀");
}

#[test]
fn unsafe_repo_config_and_remote_project_delegate_fail_closed() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/safe", "kettu/safe");

    // Inject a repo-local [filter] section into .git/config -> must delegate with needs_host.
    let cfg_path = repo.join(".git").join("config");
    let mut cfg = fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[filter \"evil\"]\n\tclean = echo pwn\n");
    fs::write(&cfg_path, cfg).unwrap();

    let mut remote_session = make_session(
        "s-remote",
        Path::new("kettu-host:0123456789abcdef0123456789abcdef:/repo"),
        Some("Remote"),
        Some(json!({
            "path": "kettu-host:0123456789abcdef0123456789abcdef:/wt",
            "branch": "kettu/remote",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    remote_session["projectPath"] = json!("kettu-host:0123456789abcdef0123456789abcdef:/repo");

    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s-filter", &repo, Some("Filter"), Some(json!({
                    "path": wt.to_string_lossy(),
                    "branch": "kettu/safe",
                    "base": "main",
                    "baseOid": base_oid,
                }))),
                remote_session,
            ]
        }),
    );

    let mut svc = Worktrees::default();
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s-filter"),
            &json!({ "action": "inspect" })
        ),
        Err("needs_host")
    );
    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("s-remote"),
            &json!({ "action": "inspect" })
        ),
        Err("needs_host")
    );
}

#[test]
fn bot_work_visibility_and_other_session_title_fallbacks() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/bot", "kettu/bot");

    let mut bot_private = make_session(
        "s-bot-priv",
        &repo,
        Some("Bot priv"),
        Some(json!({
            "path": wt.to_string_lossy(),
            "branch": "kettu/bot",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    bot_private["origin"] = json!("bot_work");
    bot_private["bot"] = json!({ "botId": "b1", "role": "work", "visibility": "bot_private" });

    let mut other_same_id_title = make_session(
        "other-raw-id",
        &repo,
        Some("other-raw-id"),
        Some(json!({
            "path": wt.to_string_lossy(),
            "branch": "kettu/bot",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    other_same_id_title["customTitle"] = json!("");

    let mut archived_parent = make_session("parent-arch", &repo, Some("Parent"), None);
    archived_parent["archivedAt"] = json!(1_700_000_050_000u64);
    let mut child_of_archived = make_session(
        "child-arch",
        &repo,
        Some("Child of archived"),
        Some(json!({
            "path": wt.to_string_lossy(),
            "branch": "kettu/bot",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    child_of_archived["parentId"] = json!("parent-arch");

    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [bot_private, other_same_id_title, archived_parent, child_of_archived]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(
            &fx.profile,
            7,
            Some("s-bot-priv"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    // child_of_archived is excluded; other_same_id_title falls back to "Session" without leaking id.
    assert_eq!(insp["worktree"]["otherSessions"], 1);
    assert_eq!(insp["worktree"]["otherSessionTitles"], json!(["Session"]));
    assert!(
        !serde_json::to_string(&insp)
            .unwrap()
            .contains("other-raw-id")
    );

    // Read-only bot_work rejects remove with operation_restricted before needs_host.
    assert_eq!(
        svc.service(
            &fx.profile,
            7,
            Some("s-bot-priv"),
            &json!({ "action": "remove", "version": insp["version"], "branch": "keep", "stopOthers": true })
        ),
        Err("operation_restricted")
    );
}

#[test]
fn resume_is_none_when_pristine_and_preserves_next_version_without_views() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/ver", "kettu/ver");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s1", &repo, Some("Ver"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/ver",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    assert!(svc.resume().is_none());

    let first = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(first["version"], 1);

    // Dropping all views must still export nextVersion so versions are never reused.
    svc.detach(1);
    let seed = svc
        .resume()
        .expect("empty views still preserve nextVersion");
    assert_eq!(seed, json!({ "v": 1, "nextVersion": 2 }));

    let mut restored = Worktrees::default();
    restored.restore(seed).expect("restore version-only seed");
    let second = restored
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(second["version"], 2);

    // clear_views preserves version monotonicity too.
    restored.clear_views();
    assert_eq!(restored.resume(), Some(json!({ "v": 1, "nextVersion": 3 })));

    // Restoring an older nextVersion must never regress the counter.
    restored
        .restore(json!({ "v": 1, "nextVersion": 2, "views": [] }))
        .expect("restore older version-only seed");
    let third = restored
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(third["version"], 3);
}

#[test]
fn resume_and_restore_round_trip_single_and_multi_repo_with_handles_and_checkout() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (frontend, f_oid) = fx.init_repo("workspace/frontend");
    let (backend, _b_oid) = fx.init_repo("workspace/backend");
    let (single_repo, s_oid) = fx.init_repo("single");

    let wt_root = fx.root.join("workspace-worktrees/task-handoff");
    let wt_frontend = fx.add_worktree(
        &frontend,
        "workspace-worktrees/task-handoff/frontend",
        "kettu/task-handoff",
    );
    fs::write(wt_root.join("extra.txt"), "extra\n").unwrap();

    let wt_detached = fx.add_worktree(&single_repo, "single-worktrees/det", "kettu/det");
    run_git(&wt_detached, &["checkout", "--detach", "HEAD"]);
    fs::write(wt_detached.join("loose.txt"), "loose\n").unwrap();
    run_git(&wt_detached, &["add", "loose.txt"]);
    run_git(&wt_detached, &["commit", "-m", "detached loose"]);
    let detached_oid = run_git(&wt_detached, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    fx.write_profile_json(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [make_project(&workspace, "Workspace")]
        }),
    );
    let multi_wt = json!({
        "path": wt_root.to_string_lossy(),
        "branch": "kettu/task-handoff",
        "base": "main",
        "baseOid": f_oid,
        "pending": true,
        "repositories": [
            {
                "repo": frontend.to_string_lossy(),
                "path": wt_frontend.to_string_lossy(),
                "base": "main",
                "baseOid": f_oid,
            }
        ]
    });
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s-multi", &workspace, Some(&format!("Secret {SECRET_TOKEN}")), Some(multi_wt.clone())),
                make_session(OTHER_SESSION_ID, &workspace, Some("Peer"), Some(multi_wt)),
                make_session("s-det", &single_repo, Some("Detached"), Some(json!({
                    "path": wt_detached.to_string_lossy(),
                    "branch": "kettu/det",
                    "base": "main",
                    "baseOid": s_oid,
                }))),
            ]
        }),
    );

    let mut cold = Worktrees::default();
    let multi_insp = cold
        .service(
            &fx.profile,
            10,
            Some("s-multi"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let det_insp = cold
        .service(
            &fx.profile,
            20,
            Some("s-det"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let backend_handle = multi_insp["worktree"]["addableRepositories"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();

    let exported = cold.resume().expect("resume exported");
    let wire = serde_json::to_string(&exported).unwrap();
    assert!(!wire.contains(SECRET_TOKEN), "resume must not leak titles");
    assert_eq!(exported["v"], 1);
    assert_eq!(exported["nextVersion"], 3);
    let views = exported["views"].as_array().unwrap();
    assert_eq!(views.len(), 2);
    // Ordered newest version first (row 20 v2, then row 10 v1).
    assert_eq!(views[0]["id"], 20);
    assert_eq!(views[0]["version"], 2);
    assert_eq!(views[0]["inspection"]["checkout"], detached_oid);
    assert_eq!(views[0]["inspection"]["unsavedHead"], true);
    assert_eq!(views[1]["id"], 10);
    assert_eq!(views[1]["version"], 1);
    assert_eq!(views[1]["others"], json!([OTHER_SESSION_ID]));
    assert_eq!(views[1]["inspection"]["uncommitted"], 1);
    assert_eq!(
        views[1]["inspection"]["repositories"][0]["path"],
        wt_frontend.to_string_lossy().as_ref()
    );
    assert_eq!(views[1]["inspection"]["repositories"][0]["checkout"], f_oid);
    let addable_pair = views[1]["addable"][0].as_array().unwrap();
    assert_eq!(addable_pair[0], backend_handle);
    assert!(super::paths::same_path(
        addable_pair[1].as_str().unwrap(),
        &backend.to_string_lossy(),
        HOST_IS_WINDOWS,
    ));

    // Round-trip through JSON serialization into a fresh Worktrees instance.
    let parsed_wire: Value = serde_json::from_str(&wire).unwrap();
    let mut restored = Worktrees::default();
    restored.restore(parsed_wire).expect("restore succeeds");

    // Restored views support setupLog directly and hand off mutating ops via needs_host
    // without losing views or reusing versions.
    let log = restored
        .service(
            &fx.profile,
            10,
            Some("s-multi"),
            &json!({ "action": "setupLog", "version": multi_insp["version"] }),
        )
        .unwrap();
    assert_eq!(log["version"], 1);

    for action in [
        json!({ "action": "retrySetup", "version": 1 }),
        json!({ "action": "skipSetup", "version": 1 }),
        json!({ "action": "remove", "version": 1, "branch": "keep", "stopOthers": true }),
        json!({ "action": "addRepository", "version": 1, "repoHandle": backend_handle }),
    ] {
        assert_eq!(
            restored.service(&fx.profile, 10, Some("s-multi"), &action),
            Err("needs_host"),
            "action: {action}"
        );
    }

    // View survives needs_host so broker can re-export it to Node.
    let re_exported = restored.resume().expect("re-exported after needs_host");
    assert_eq!(re_exported["nextVersion"], 3);
    assert_eq!(re_exported["views"].as_array().unwrap().len(), 2);

    // Row 20 remains independently valid and next inspect allocates version 3.
    assert_eq!(
        restored.service(
            &fx.profile,
            20,
            Some("s-det"),
            &json!({ "action": "remove", "version": det_insp["version"], "branch": "keep" }),
        ),
        Err("needs_host")
    );
    let next_insp = restored
        .service(
            &fx.profile,
            20,
            Some("s-det"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(next_insp["version"], 3);
}

#[test]
fn restore_rejects_malformed_forged_oversized_and_is_atomic() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/atom", "kettu/atom");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s1", &repo, Some("Atom"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/atom",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let valid_seed = svc.resume().unwrap();
    let base_view = valid_seed["views"][0].clone();
    let handle_a = "0123456789abcdef0123456789abcdef";

    let bad_payloads = vec![
        json!(null),
        json!([]),
        json!({ "v": 2, "nextVersion": 2 }),
        json!({ "v": 1, "nextVersion": 0 }),
        json!({ "v": 1, "nextVersion": 2, "extra": true }),
        // view.version >= nextVersion
        json!({ "v": 1, "nextVersion": 1, "views": [base_view.clone()] }),
        // duplicate row id
        {
            let mut v2 = base_view.clone();
            v2["version"] = json!(2);
            json!({ "v": 1, "nextVersion": 3, "views": [base_view.clone(), v2] })
        },
        // duplicate version across rows
        {
            let mut v2 = base_view.clone();
            v2["id"] = json!(2);
            json!({ "v": 1, "nextVersion": 3, "views": [base_view.clone(), v2] })
        },
        // duplicate repoHandle across views
        {
            let mut v1 = base_view.clone();
            v1["addable"] = json!([[handle_a, repo.to_string_lossy()]]);
            let mut v2 = base_view.clone();
            v2["id"] = json!(2);
            v2["version"] = json!(2);
            v2["addable"] = json!([[handle_a, repo.to_string_lossy()]]);
            json!({ "v": 1, "nextVersion": 3, "views": [v1, v2] })
        },
        // invalid repoHandle (uppercase)
        {
            let mut v = base_view.clone();
            v["addable"] = json!([["0123456789ABCDEF0123456789ABCDEF", repo.to_string_lossy()]]);
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // traversal segment in addable path
        {
            let mut v = base_view.clone();
            v["addable"] = json!([[handle_a, "/ws/../outside/rogue"]]);
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // others contains self sessionId
        {
            let mut v = base_view.clone();
            v["others"] = json!(["s1"]);
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // duplicate others
        {
            let mut v = base_view.clone();
            v["others"] = json!(["s2", "s2"]);
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // unknown field inside view
        {
            let mut v = base_view.clone();
            v["extra"] = json!(1);
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // unsavedHead: false rejected (must be omitted or true)
        {
            let mut v = base_view.clone();
            v["inspection"]["unsavedHead"] = json!(false);
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // empty repositories array rejected
        {
            let mut v = base_view.clone();
            v["inspection"]["repositories"] = json!([]);
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // control char in branch
        {
            let mut v = base_view.clone();
            v["branch"] = json!("kettu/\nbad");
            json!({ "v": 1, "nextVersion": 2, "views": [v] })
        },
        // > MAX_RESUME_VIEWS (65)
        {
            let views: Vec<Value> = (0..65u32)
                .map(|i| {
                    let mut v = base_view.clone();
                    v["id"] = json!(i);
                    v["version"] = json!(i + 1);
                    v
                })
                .collect();
            json!({ "v": 1, "nextVersion": 100, "views": views })
        },
        // > MAX_RESUME_BYTES (> 128 KiB)
        {
            let big_path = format!("/{}", "a".repeat(3_500));
            let views: Vec<Value> = (0..50u32)
                .map(|i| {
                    let mut v = base_view.clone();
                    v["id"] = json!(i);
                    v["version"] = json!(i + 1);
                    v["path"] = json!(big_path);
                    v["projectPath"] = json!(big_path);
                    v
                })
                .collect();
            json!({ "v": 1, "nextVersion": 100, "views": views })
        },
    ];

    for payload in bad_payloads {
        assert_eq!(
            svc.restore(payload.clone()),
            Err("invalid_resume"),
            "should reject payload: {payload}"
        );
    }

    // Existing valid state was untouched by all rejected restore attempts.
    let log = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": insp["version"] }),
        )
        .unwrap();
    assert_eq!(log["version"], 1);
    assert_eq!(svc.resume().unwrap()["nextVersion"], 2);
}

#[test]
fn restored_view_detects_drift_forged_handle_and_keeps_other_rows_isolated() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (frontend, f_oid) = fx.init_repo("workspace/frontend");
    let (backend, _b_oid) = fx.init_repo("workspace/backend");
    let (rogue, _r_oid) = fx.init_repo("outside/rogue");

    let wt_root = fx.root.join("workspace-worktrees/drift");
    let wt_frontend = fx.add_worktree(
        &frontend,
        "workspace-worktrees/drift/frontend",
        "kettu/drift",
    );
    let wt_row2 = fx.add_worktree(&backend, "workspace-worktrees/row2", "kettu/row2");

    fx.write_profile_json(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [make_project(&workspace, "Workspace")]
        }),
    );
    let wt_json = json!({
        "path": wt_root.to_string_lossy(),
        "branch": "kettu/drift",
        "base": "main",
        "baseOid": f_oid,
        "repositories": [
            {
                "repo": frontend.to_string_lossy(),
                "path": wt_frontend.to_string_lossy(),
                "base": "main",
                "baseOid": f_oid,
            }
        ]
    });
    let row2_wt = json!({
        "path": wt_row2.to_string_lossy(),
        "branch": "kettu/row2",
        "base": "main",
        "baseOid": _b_oid,
    });
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s1", &workspace, Some("S1"), Some(wt_json.clone())),
                make_session("s2", &backend, Some("S2"), Some(row2_wt.clone())),
            ]
        }),
    );

    let mut svc = Worktrees::default();
    let i1 = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let i2 = svc
        .service(&fx.profile, 2, Some("s2"), &json!({ "action": "inspect" }))
        .unwrap();
    let mut seed = svc.resume().unwrap();

    // Tamper row 1's addable handle to point at an outside rogue repo.
    let forged_handle = "abcdef0123456789abcdef0123456789";
    for view in seed["views"].as_array_mut().unwrap() {
        if view["id"] == 1 {
            view["addable"] = json!([[forged_handle, rogue.to_string_lossy()]]);
        }
    }
    let mut restored = Worktrees::default();
    restored.restore(seed).unwrap();

    // Forged repoHandle pointing outside the project fails closed with conflict (never needs_host).
    assert_eq!(
        restored.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "addRepository", "version": i1["version"], "repoHandle": forged_handle }),
        ),
        Err("conflict")
    );
    // Row 2 is completely unaffected by row 1's conflict!
    let log2 = restored
        .service(
            &fx.profile,
            2,
            Some("s2"),
            &json!({ "action": "setupLog", "version": i2["version"] }),
        )
        .unwrap();
    assert_eq!(log2["version"], i2["version"]);

    // New peer session joining the worktree after inspect triggers conflict on remove even with stopOthers: true.
    let clean_seed = svc.resume().unwrap();
    restored.restore(clean_seed).unwrap();
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s1", &workspace, Some("S1"), Some(wt_json.clone())),
                make_session("s-new-peer", &workspace, Some("Peer"), Some(wt_json.clone())),
                make_session("s2", &backend, Some("S2"), Some(row2_wt)),
            ]
        }),
    );
    assert_eq!(
        restored.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "remove", "version": i1["version"], "branch": "keep", "stopOthers": true }),
        ),
        Err("conflict")
    );
    // Row 2 still unaffected!
    assert!(
        restored
            .service(
                &fx.profile,
                2,
                Some("s2"),
                &json!({ "action": "setupLog", "version": i2["version"] }),
            )
            .is_ok()
    );
}

#[test]
fn resume_bounds_never_truncate_others_and_cap_total_bytes() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/many", "kettu/many");
    let wt_small = fx.add_worktree(&repo, "repo-worktrees/small", "kettu/small");

    let wt_many_json = json!({
        "path": wt.to_string_lossy(),
        "branch": "kettu/many",
        "base": "main",
        "baseOid": base_oid,
    });
    let mut sessions = vec![
        make_session("s-many", &repo, Some("Many"), Some(wt_many_json.clone())),
        make_session(
            "s-small",
            &repo,
            Some("Small"),
            Some(json!({
                "path": wt_small.to_string_lossy(),
                "branch": "kettu/small",
                "base": "main",
                "baseOid": base_oid,
            })),
        ),
    ];
    // 130 other sessions sharing wt_many (> MAX_RESUME_OTHERS = 128).
    for idx in 0..130 {
        sessions.push(make_session(
            &format!("peer-{idx:03}"),
            &repo,
            Some("Peer"),
            Some(wt_many_json.clone()),
        ));
    }
    fx.write_profile_json(
        "state/sessions.json",
        &json!({ "version": 1, "sessions": sessions }),
    );

    let mut svc = Worktrees::default();
    let _ = svc
        .service(
            &fx.profile,
            1,
            Some("s-many"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let _ = svc
        .service(
            &fx.profile,
            2,
            Some("s-small"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();

    let exported = svc.resume().expect("resume exported");
    let bytes = serde_json::to_vec(&exported).unwrap();
    assert!(bytes.len() <= 128 * 1024);
    assert_eq!(exported["nextVersion"], 3);
    // Row 1 (>128 others) MUST be omitted entirely (never truncated), while row 2 is kept!
    let views = exported["views"].as_array().unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0]["id"], 2);
    assert_eq!(views[0]["sessionId"], "s-small");

    let mut restored = Worktrees::default();
    restored
        .restore(exported)
        .expect("bounded export always restores cleanly");
}
