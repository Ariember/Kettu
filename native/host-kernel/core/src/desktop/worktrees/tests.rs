//! Isolated regression tests for the native desktop `worktrees` service.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::paths::{HOST_IS_WINDOWS, canonicalize_clean, same_path};
use super::sanitize::sanitize_worktree_text;
use super::{CreateWorktreeRequest, CreatedWorktree, ExistingWorktreeRequest, Worktrees};

const SECRET_TOKEN: &str = "sk-worktree-canary-secret-1234567890abcdef";
const SECRET_GH: &str = "ghp_WorktreeSecretCanaryToken9876543210";
const SECRET_NPM: &str = "npm_WorktreeSecretNpmToken1234567890";

#[test]
fn shared_project_entries_are_visible_without_overwriting_or_removing_sources() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("project");
    let dst = dir.path().join("checkout");
    fs::create_dir_all(src.join("docs")).unwrap();
    fs::create_dir_all(src.join(".agents")).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("docs/source.txt"), "source").unwrap();
    fs::write(src.join(".agents/README"), "guide").unwrap();
    fs::write(src.join("project.txt"), "original").unwrap();
    fs::write(dst.join("project.txt"), "existing").unwrap();
    let copies = super::layout::share_plain_entries(
        src.to_str().unwrap(),
        dst.to_str().unwrap(),
        &[],
        HOST_IS_WINDOWS,
    )
    .unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(
        fs::read_to_string(dst.join("project.txt")).unwrap(),
        "existing"
    );
    assert_eq!(
        fs::read_to_string(dst.join("docs/source.txt")).unwrap(),
        "source"
    );
    fs::write(src.join("docs/source.txt"), "changed").unwrap();
    assert_eq!(
        fs::read_to_string(dst.join("docs/source.txt")).unwrap(),
        "changed"
    );
    fs::write(dst.join(".agents/README"), "local").unwrap();
    super::layout::remove_container_safely(dst.to_str().unwrap()).unwrap();
    assert_eq!(
        fs::read_to_string(src.join("docs/source.txt")).unwrap(),
        "changed"
    );
    assert_eq!(
        fs::read_to_string(src.join(".agents/README")).unwrap(),
        "guide"
    );
}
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

    // Unauthorized rogue repositoryPath is rejected with operation_restricted.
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

    // Valid new addRepository via opaque handle executes locally and refreshes snapshot.
    let added = svc
        .service(
            &fx.profile,
            2,
            Some("sess-multi"),
            &json!({
                "action": "addRepository",
                "version": already["version"],
                "repoHandle": fresh_handle,
                "base": "main",
            }),
        )
        .expect("addRepository executes locally via opaque handle");
    assert_eq!(added["kind"], "worktree");
    assert_eq!(added["version"], 3);
    assert_eq!(
        added["worktree"]["repositories"].as_array().unwrap().len(),
        2
    );
    assert!(
        added["worktree"]["addableRepositories"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(wt_root.join("backend").is_dir());
    assert!(wt_root.join("backend").join(".git").is_file());
    let persisted: Value =
        serde_json::from_slice(&fs::read(fx.profile.join("state/sessions.json")).unwrap()).unwrap();
    assert_eq!(
        persisted["sessions"][0]["worktree"]["repositories"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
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
fn version_drift_detach_duplicate_guards_and_busy_boundaries() {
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

    // Remove while other sessions share worktree without stopOthers -> invalid_request.
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "remove", "version": v, "branch": "keep" })
        ),
        Err("invalid_request")
    );
    // Active running session on this worktree blocks mutations with session_busy before any side effect.
    fx.write_profile_json(
        "state/running-sessions.json",
        &json!({
            "version": 1,
            "updatedAt": 1_700_000_010_000u64,
            "gracefulShutdown": false,
            "sessions": [{ "sessionId": "s2", "startedAt": 1_700_000_010_000u64, "waitingForUser": false }]
        }),
    );
    for action in [
        json!({ "action": "remove", "version": v, "branch": "keep", "stopOthers": true }),
        json!({ "action": "retrySetup", "version": v }),
        json!({ "action": "skipSetup", "version": v }),
    ] {
        assert_eq!(
            svc.service(&fx.profile, 1, Some("s1"), &action),
            Err("session_busy"),
            "action under active running-sessions: {action}"
        );
    }
    // Read-only inspect still succeeds while a session on the worktree is running.
    let while_busy = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .expect("inspect succeeds while session is running");
    let v = while_busy["version"].as_u64().unwrap();
    fs::remove_file(fx.profile.join("state/running-sessions.json")).unwrap();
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
fn plain_session_returns_none_and_unsettled_profile_fails_closed() {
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

    // Active running sessions still allow read-only inspection.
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
        Ok(json!({ "kind": "none" }))
    );
    fs::remove_file(fx.profile.join("state/running-sessions.json")).unwrap();

    // Unreadable sessions marker fails closed with request_failed.
    fx.write_profile_json("state/sessions-unreadable.json", &json!({ "version": 1 }));
    assert_eq!(
        svc.service(
            &fx.profile,
            3,
            Some("plain"),
            &json!({ "action": "inspect" })
        ),
        Err("request_failed")
    );
    fs::remove_file(fx.profile.join("state/sessions-unreadable.json")).unwrap();

    // Pending update-resume marker fails closed with conflict.
    fx.write_profile_json("update-resume.json", &json!({ "version": 1 }));
    assert_eq!(
        svc.service(
            &fx.profile,
            3,
            Some("plain"),
            &json!({ "action": "inspect" })
        ),
        Err("conflict")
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
fn repo_filters_neutralized_while_corrupt_config_and_remote_fail_closed() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/safe", "kettu/safe");
    let filter_sentinel = fx.root.join("filter-ran.txt");

    // Inject a repo-local [filter], an [include] file with another [filter], and a .gitmodules file.
    // Use forward slashes and escaped quotes so Git's config parser accepts the value on Windows.
    let included_cfg = repo.join(".git").join("extra.config");
    let sentinel_posix = filter_sentinel.to_string_lossy().replace('\\', "/");
    let evil_cmd = format!("sh -c 'echo pwn > \\\"{sentinel_posix}\\\"'");
    fs::write(
        &included_cfg,
        format!("[filter \"inc\"]\n\tclean = {evil_cmd}\n\tsmudge = {evil_cmd}\n"),
    )
    .unwrap();
    let cfg_path = repo.join(".git").join("config");
    let mut cfg = fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str(&format!(
        "\n[filter \"evil\"]\n\tclean = {evil_cmd}\n\tsmudge = {evil_cmd}\n[include]\n\tpath = extra.config\n"
    ));
    fs::write(&cfg_path, cfg).unwrap();
    fs::write(wt.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    fs::write(wt.join("probe.txt"), "hello\n").unwrap();
    fs::write(repo.join(".gitmodules"), "").unwrap();

    let (corrupt_repo, corrupt_oid) = fx.init_repo("corrupt-repo");
    let corrupt_wt = fx.add_worktree(&corrupt_repo, "corrupt-worktrees/wt", "kettu/corrupt");
    fs::write(
        corrupt_repo.join(".git").join("config"),
        [0xffu8, 0xfe, 0xfd],
    )
    .unwrap();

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
                make_session("s-corrupt", &corrupt_repo, Some("Corrupt"), Some(json!({
                    "path": corrupt_wt.to_string_lossy(),
                    "branch": "kettu/corrupt",
                    "base": "main",
                    "baseOid": corrupt_oid,
                }))),
                remote_session,
            ]
        }),
    );

    let mut svc = Worktrees::default();
    let inspected = svc
        .service(
            &fx.profile,
            1,
            Some("s-filter"),
            &json!({ "action": "inspect" }),
        )
        .expect("repo with filters, includes, and .gitmodules inspects natively");
    assert_eq!(inspected["kind"], "worktree");
    assert_eq!(inspected["worktree"]["uncommitted"], 2);
    assert!(
        !filter_sentinel.exists(),
        "neutralized repo-local filter must never execute during inspect"
    );

    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("s-remote"),
            &json!({ "action": "inspect" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.service(
            &fx.profile,
            3,
            Some("s-corrupt"),
            &json!({ "action": "inspect" })
        ),
        Err("request_failed")
    );
}

#[cfg(windows)]
#[test]
fn windows_unc_config_include_and_gitdir_fail_closed() {
    let fx = Fixture::new();
    let (unc_repo, unc_oid) = fx.init_repo("unc-repo");
    let unc_wt = fx.add_worktree(&unc_repo, "unc-worktrees/wt", "kettu/unc");
    let cfg_path = unc_repo.join(".git").join("config");
    let mut cfg = fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[include]\n\tpath = //127.0.0.1/share/evil.config\n");
    fs::write(&cfg_path, cfg).unwrap();

    let (gitdir_repo, gitdir_oid) = fx.init_repo("gitdir-repo");
    let gitdir_wt = fx.add_worktree(&gitdir_repo, "gitdir-worktrees/wt", "kettu/gitdir");
    fs::write(
        gitdir_wt.join(".git"),
        "gitdir: //127.0.0.1/share/evil.git\n",
    )
    .unwrap();

    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s-unc", &unc_repo, Some("Unc"), Some(json!({
                    "path": unc_wt.to_string_lossy(),
                    "branch": "kettu/unc",
                    "base": "main",
                    "baseOid": unc_oid,
                }))),
                make_session("s-gitdir", &gitdir_repo, Some("Gitdir"), Some(json!({
                    "path": gitdir_wt.to_string_lossy(),
                    "branch": "kettu/gitdir",
                    "base": "main",
                    "baseOid": gitdir_oid,
                }))),
            ]
        }),
    );

    let mut svc = Worktrees::default();
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s-unc"),
            &json!({ "action": "inspect" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("s-gitdir"),
            &json!({ "action": "inspect" })
        ),
        Err("operation_restricted")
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

    // Read-only bot_work rejects remove with operation_restricted.
    assert_eq!(
        svc.service(
            &fx.profile,
            7,
            Some("s-bot-priv"),
            &json!({ "action": "remove", "version": insp["version"], "branch": "keep", "stopOthers": true })
        ),
        Err("operation_restricted")
    );

    // Omitted bot.visibility resolves from bots/<botId>/bot.json showWorkInProjects (default bot_private).
    let wt_bot_def = fx.add_worktree(&repo, "repo-worktrees/bot-def", "kettu/bot-def");
    let mut bot_default = make_session(
        "s-bot-default",
        &repo,
        Some("Bot Default"),
        Some(json!({
            "path": wt_bot_def.to_string_lossy(),
            "branch": "kettu/bot-def",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    bot_default["origin"] = json!("bot_work");
    bot_default["bot"] = json!({ "botId": "bot-vis", "role": "work" });
    fx.write_profile_json(
        "state/sessions.json",
        &json!({ "version": 1, "sessions": [bot_default] }),
    );
    let def_insp = svc
        .service(
            &fx.profile,
            8,
            Some("s-bot-default"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(
        svc.service(
            &fx.profile,
            8,
            Some("s-bot-default"),
            &json!({ "action": "remove", "version": def_insp["version"], "branch": "keep" })
        ),
        Err("operation_restricted")
    );
    fx.write_profile_json(
        "bots/bot-vis/bot.json",
        &json!({ "id": "bot-vis", "showWorkInProjects": true }),
    );
    let removed_bot = svc
        .service(
            &fx.profile,
            8,
            Some("s-bot-default"),
            &json!({ "action": "remove", "version": def_insp["version"], "branch": "keep" }),
        )
        .expect("bot with showWorkInProjects: true allows worktree mutation");
    assert_eq!(removed_bot["kind"], "removed");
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

    // Restored views support setupLog directly, preserve views on pre-mutation session_busy,
    // and execute local mutations with restored opaque handles without reusing versions.
    let log = restored
        .service(
            &fx.profile,
            10,
            Some("s-multi"),
            &json!({ "action": "setupLog", "version": multi_insp["version"] }),
        )
        .unwrap();
    assert_eq!(log["version"], 1);

    // Pre-mutation session_busy (active running session on this worktree) keeps restored views intact.
    fx.write_profile_json(
        "state/running-sessions.json",
        &json!({ "version": 1, "sessions": ["s-multi"] }),
    );
    for action in [
        json!({ "action": "retrySetup", "version": 1 }),
        json!({ "action": "skipSetup", "version": 1 }),
        json!({ "action": "remove", "version": 1, "branch": "keep", "stopOthers": true }),
    ] {
        assert_eq!(
            restored.service(&fx.profile, 10, Some("s-multi"), &action),
            Err("session_busy"),
            "action: {action}"
        );
    }
    fs::remove_file(fx.profile.join("state/running-sessions.json")).unwrap();

    // View survives pre-mutation session_busy so resume export retains it.
    let re_exported = restored.resume().expect("re-exported after session_busy");
    assert_eq!(re_exported["nextVersion"], 3);
    assert_eq!(re_exported["views"].as_array().unwrap().len(), 2);

    // Restored opaque handle executes addRepository locally and bumps version to 3.
    let added_from_restored = restored
        .service(
            &fx.profile,
            10,
            Some("s-multi"),
            &json!({ "action": "addRepository", "version": 1, "repoHandle": backend_handle }),
        )
        .expect("restored handle executes addRepository locally");
    assert_eq!(added_from_restored["version"], 3);
    assert_eq!(
        added_from_restored["worktree"]["repositories"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(wt_root.join("backend").is_dir());

    // Row 20 remains independently valid and next inspect allocates version 4.
    let det_log = restored
        .service(
            &fx.profile,
            20,
            Some("s-det"),
            &json!({ "action": "setupLog", "version": det_insp["version"] }),
        )
        .unwrap();
    assert_eq!(det_log["version"], 2);
    let next_insp = restored
        .service(
            &fx.profile,
            20,
            Some("s-det"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(next_insp["version"], 4);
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

    // Forged repoHandle pointing outside the project fails closed with conflict.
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

fn read_profile_json(profile: &Path, rel: &str) -> Value {
    let bytes = fs::read(profile.join(rel)).expect("read profile json");
    serde_json::from_slice(&bytes).expect("parse profile json")
}

#[test]
fn retry_setup_copies_local_files_streams_redacted_log_handles_failure_and_timeout() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    fs::write(repo.join(".worktreeinclude"), ".env.local\nREADME.md\n").unwrap();
    fs::write(repo.join(".env.local"), "LOCAL_FLAG=1\n").unwrap();
    fs::write(repo.join("extra.local"), "EXTRA_COPY=2\n").unwrap();
    let wt = fx.add_worktree(&repo, "repo-worktrees/setup-ok", "kettu/setup-ok");

    #[cfg(windows)]
    let ok_cmd = format!("echo NPM_TOKEN={SECRET_NPM} & echo SETUP_DONE_OK");
    #[cfg(not(windows))]
    let ok_cmd = format!("echo NPM_TOKEN={SECRET_NPM} && echo SETUP_DONE_OK");

    let mut project = make_project(&repo, "Repo");
    project["worktree"] = json!({
        "copy": ["extra.local"],
        "setup": ok_cmd,
        "setupMinutes": 10,
    });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [project] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s1", &repo, Some("Setup Ok"), Some(json!({
                    "path": wt.to_string_lossy(),
                    "branch": "kettu/setup-ok",
                    "base": "main",
                    "baseOid": base_oid,
                    "pending": true,
                }))),
                make_session("s2", &repo, Some("Peer"), Some(json!({
                    "path": wt.to_string_lossy(),
                    "branch": "kettu/setup-ok",
                    "base": "main",
                    "baseOid": base_oid,
                    "pending": true,
                }))),
            ]
        }),
    );

    let mut svc = Worktrees::default();
    let before = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(before["worktree"]["state"], "setup-failed");

    let retried = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "retrySetup", "version": before["version"] }),
        )
        .expect("retrySetup runs locally");
    assert_eq!(retried["kind"], "worktree");
    assert!(svc.wait_for_setup(&wt.to_string_lossy(), Duration::from_secs(10)));

    // Untracked `.worktreeinclude` and `copy` files were copied; tracked README.md untouched.
    assert_eq!(
        fs::read_to_string(wt.join(".env.local")).unwrap(),
        "LOCAL_FLAG=1\n"
    );
    assert_eq!(
        fs::read_to_string(wt.join("extra.local")).unwrap(),
        "EXTRA_COPY=2\n"
    );

    let after = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(after["worktree"]["state"], "ready");
    assert_eq!(after["worktree"]["failure"], Value::Null);

    // Both sharing sessions had `pending` cleared in sessions.json.
    let stored = read_profile_json(&fx.profile, "state/sessions.json");
    assert!(stored["sessions"][0]["worktree"].get("pending").is_none());
    assert!(stored["sessions"][1]["worktree"].get("pending").is_none());

    // Setup log captured command output and redacted secrets.
    let log = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": after["version"] }),
        )
        .unwrap();
    let log_text = log["log"].as_str().unwrap();
    assert!(log_text.contains("SETUP_DONE_OK"), "log: {log_text}");
    assert!(!log_text.contains(SECRET_NPM), "secret leaked: {log_text}");

    // Failing command records exitCode and redacted tail, leaving `pending: true`.
    #[cfg(windows)]
    let fail_cmd = format!("echo --token {SECRET_TOKEN} 1>&2 & echo FAIL_MARKER 1>&2 & exit /b 7");
    #[cfg(not(windows))]
    let fail_cmd = format!("echo \"--token {SECRET_TOKEN}\" >&2; echo FAIL_MARKER >&2; exit 7");

    let mut fail_proj = make_project(&repo, "Repo");
    fail_proj["worktree"] = json!({ "setup": fail_cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [fail_proj] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s1", &repo, Some("Fail"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/setup-ok",
                "base": "main",
                "baseOid": base_oid,
                "pending": true,
            })))]
        }),
    );

    let fail_insp = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let _ = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "retrySetup", "version": fail_insp["version"] }),
        )
        .unwrap();
    assert!(svc.wait_for_setup(&wt.to_string_lossy(), Duration::from_secs(10)));

    let failed = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(failed["worktree"]["state"], "setup-failed");
    assert_eq!(failed["worktree"]["failure"]["stage"], "setup");
    assert_eq!(failed["worktree"]["failure"]["exitCode"], 7);
    let fail_msg = failed["worktree"]["failure"]["message"].as_str().unwrap();
    assert!(fail_msg.contains("FAIL_MARKER"), "msg: {fail_msg}");
    assert!(
        !fail_msg.contains(SECRET_TOKEN),
        "secret leaked: {fail_msg}"
    );

    // Timed-out command terminates process tree cleanly and reports failure.
    #[cfg(windows)]
    let slow_cmd = "ping -n 10 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let slow_cmd = "sleep 10";

    let mut slow_proj = make_project(&repo, "Repo");
    slow_proj["worktree"] = json!({ "setup": slow_cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [slow_proj] }),
    );
    svc.set_test_setup_timeout(Duration::from_millis(150));
    let _ = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "retrySetup", "version": failed["version"] }),
        )
        .unwrap();
    assert!(svc.wait_for_setup(&wt.to_string_lossy(), Duration::from_secs(10)));
    let timed = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    assert_eq!(timed["worktree"]["state"], "setup-failed");
    assert!(
        timed["worktree"]["failure"]["message"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
}

#[test]
fn skip_setup_cancels_running_process_and_clears_pending_across_sessions() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/skip-me", "kettu/skip-me");

    #[cfg(windows)]
    let slow_cmd = "echo RUNNING_SETUP_NOW & ping -n 10 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let slow_cmd = "echo RUNNING_SETUP_NOW; sleep 10";

    let mut project = make_project(&repo, "Repo");
    project["worktree"] = json!({ "setup": slow_cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [project] }),
    );
    let wt_json = json!({
        "path": wt.to_string_lossy(),
        "branch": "kettu/skip-me",
        "base": "main",
        "baseOid": base_oid,
        "pending": true,
    });
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s1", &repo, Some("Skip 1"), Some(wt_json.clone())),
                make_session("s2", &repo, Some("Skip 2"), Some(wt_json)),
            ]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(&fx.profile, 1, Some("s1"), &json!({ "action": "inspect" }))
        .unwrap();
    let running = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "retrySetup", "version": insp["version"] }),
        )
        .unwrap();
    assert_eq!(running["worktree"]["state"], "setup");
    assert_eq!(running["worktree"]["canSkipSetup"], true);
    assert_eq!(running["worktree"]["canRetrySetup"], false);
    assert_eq!(running["worktree"]["canRemove"], false);
    assert!(svc.has_active_setup());

    // Live setupLog reads directly while setup is running.
    let live_log = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "setupLog", "version": running["version"] }),
        )
        .expect("live setupLog works locally");
    assert_eq!(live_log["version"], running["version"]);

    // skipSetup cancels the running process tree and marks all sharing sessions ready.
    let skipped = svc
        .service(
            &fx.profile,
            1,
            Some("s1"),
            &json!({ "action": "skipSetup", "version": running["version"] }),
        )
        .expect("skipSetup stops running setup and transitions to ready");
    assert_eq!(skipped["worktree"]["state"], "ready");
    assert!(!svc.has_active_setup());

    let stored = read_profile_json(&fx.profile, "state/sessions.json");
    assert!(stored["sessions"][0]["worktree"].get("pending").is_none());
    assert!(stored["sessions"][1]["worktree"].get("pending").is_none());
}

#[test]
fn remove_single_repo_handles_keep_delete_protects_current_and_unmerged_and_saves_commits() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");

    // 1. Clean merged worktree with branch: "delete" -> state: "gone", branch deleted.
    let wt_merged = fx.add_worktree(&repo, "repo-worktrees/merged", "kettu/merged");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-merged", &repo, Some("Merged"), Some(json!({
                "path": wt_merged.to_string_lossy(),
                "branch": "kettu/merged",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(
            &fx.profile,
            1,
            Some("s-merged"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let removed = svc
        .service(
            &fx.profile,
            1,
            Some("s-merged"),
            &json!({ "action": "remove", "version": insp["version"], "branch": "delete" }),
        )
        .expect("remove merged worktree");
    assert_eq!(removed["kind"], "removed");
    assert_eq!(removed["state"], "gone");
    assert_eq!(removed["deletedBranch"], true);
    assert_eq!(removed["keptReasons"], json!([]));
    assert!(!wt_merged.exists());
    assert!(
        run_git(&repo, &["branch", "--list", "kettu/merged"])
            .trim()
            .is_empty()
    );
    let stored = read_profile_json(&fx.profile, "state/sessions.json");
    assert_eq!(stored["sessions"][0]["worktree"]["removed"], "branch");

    // 2. Dirty drift after inspect -> conflict without deleting worktree.
    let wt_drift = fx.add_worktree(&repo, "repo-worktrees/drift", "kettu/drift");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-drift", &repo, Some("Drift"), Some(json!({
                "path": wt_drift.to_string_lossy(),
                "branch": "kettu/drift",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );
    let drift_insp = svc
        .service(
            &fx.profile,
            2,
            Some("s-drift"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    fs::write(wt_drift.join("late.txt"), "new dirty file\n").unwrap();
    assert_eq!(
        svc.service(
            &fx.profile,
            2,
            Some("s-drift"),
            &json!({ "action": "remove", "version": drift_insp["version"], "branch": "keep" }),
        ),
        Err("conflict")
    );
    assert!(wt_drift.exists());

    // 3. Unmerged commits with branch: "delete" -> removes worktree, PROTECTS unmerged branch.
    let wt_unmerged = fx.add_worktree(&repo, "repo-worktrees/unmerged", "kettu/unmerged");
    fs::write(wt_unmerged.join("work.txt"), "precious\n").unwrap();
    run_git(&wt_unmerged, &["add", "work.txt"]);
    run_git(&wt_unmerged, &["commit", "-m", "unmerged work"]);
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-unmerged", &repo, Some("Unmerged"), Some(json!({
                "path": wt_unmerged.to_string_lossy(),
                "branch": "kettu/unmerged",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );
    let unmerged_insp = svc
        .service(
            &fx.profile,
            3,
            Some("s-unmerged"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let unmerged_rem = svc
        .service(
            &fx.profile,
            3,
            Some("s-unmerged"),
            &json!({ "action": "remove", "version": unmerged_insp["version"], "branch": "delete" }),
        )
        .unwrap();
    assert_eq!(unmerged_rem["state"], "removed");
    assert_eq!(unmerged_rem["deletedBranch"], false);
    assert!(!wt_unmerged.exists());
    assert!(
        !run_git(&repo, &["branch", "--list", "kettu/unmerged"])
            .trim()
            .is_empty()
    );

    // 4. Detached unsaved commit is preserved under refs/kettu/removed/* before removal.
    let wt_det = fx.add_worktree(&repo, "repo-worktrees/detached", "kettu/detached");
    run_git(&wt_det, &["checkout", "--detach", "HEAD"]);
    fs::write(wt_det.join("saved.txt"), "keep me\n").unwrap();
    run_git(&wt_det, &["add", "saved.txt"]);
    run_git(&wt_det, &["commit", "-m", "detached commit"]);
    let loose_oid = run_git(&wt_det, &["rev-parse", "HEAD"]).trim().to_owned();
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-det", &repo, Some("Det"), Some(json!({
                "path": wt_det.to_string_lossy(),
                "branch": "kettu/detached",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );
    let det_insp = svc
        .service(
            &fx.profile,
            4,
            Some("s-det"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let det_rem = svc
        .service(
            &fx.profile,
            4,
            Some("s-det"),
            &json!({ "action": "remove", "version": det_insp["version"], "branch": "delete" }),
        )
        .unwrap();
    assert_eq!(det_rem["kind"], "removed");
    let saved_refs = run_git(&repo, &["for-each-ref", "refs/kettu/removed/"]);
    assert!(
        saved_refs.contains(&loose_oid),
        "expected detached commit {loose_oid} in refs/kettu/removed/, got: {saved_refs}"
    );

    // 5. Missing worktree whose branch is currently checked out in main repo protects current branch.
    let wt_cur = fx.add_worktree(&repo, "repo-worktrees/current", "kettu/current");
    fs::remove_dir_all(&wt_cur).unwrap();
    run_git(&repo, &["worktree", "prune"]);
    run_git(&repo, &["checkout", "kettu/current"]);
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-cur", &repo, Some("Cur"), Some(json!({
                "path": wt_cur.to_string_lossy(),
                "branch": "kettu/current",
                "base": "main",
                "baseOid": base_oid,
            })))]
        }),
    );
    let cur_insp = svc
        .service(
            &fx.profile,
            5,
            Some("s-cur"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let cur_rem = svc
        .service(
            &fx.profile,
            5,
            Some("s-cur"),
            &json!({ "action": "remove", "version": cur_insp["version"], "branch": "delete" }),
        )
        .unwrap();
    assert_eq!(cur_rem["state"], "removed");
    assert_eq!(cur_rem["deletedBranch"], false);
    assert_eq!(
        run_git(&repo, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "kettu/current"
    );
}

#[test]
fn remove_multi_repo_keeps_dirty_repo_and_removes_clean_repo_then_finishes_cleanly() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (frontend, f_oid) = fx.init_repo("workspace/frontend");
    let (backend, b_oid) = fx.init_repo("workspace/backend");

    let wt_root = fx.root.join("workspace-worktrees/multi-clean");
    let wt_frontend = fx.add_worktree(
        &frontend,
        "workspace-worktrees/multi-clean/frontend",
        "kettu/multi-clean",
    );
    let wt_backend = fx.add_worktree(
        &backend,
        "workspace-worktrees/multi-clean/backend",
        "kettu/multi-clean",
    );
    // Make backend dirty so only frontend is removed on first pass.
    fs::write(wt_backend.join("wip.txt"), "dirty\n").unwrap();

    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [make_project(&workspace, "Workspace")] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-multi", &workspace, Some("Multi"), Some(json!({
                "path": wt_root.to_string_lossy(),
                "branch": "kettu/multi-clean",
                "base": "main",
                "baseOid": f_oid,
                "repositories": [
                    {
                        "repo": frontend.to_string_lossy(),
                        "path": wt_frontend.to_string_lossy(),
                        "base": "main",
                        "baseOid": f_oid,
                    },
                    {
                        "repo": backend.to_string_lossy(),
                        "path": wt_backend.to_string_lossy(),
                        "base": "main",
                        "baseOid": b_oid,
                    },
                ]
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(
            &fx.profile,
            1,
            Some("s-multi"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let partial = svc
        .service(
            &fx.profile,
            1,
            Some("s-multi"),
            &json!({ "action": "remove", "version": insp["version"], "branch": "delete" }),
        )
        .expect("partial multi-repo removal");
    assert_eq!(partial["kind"], "removed");
    assert_eq!(partial["state"], "ready");
    assert_eq!(partial["deletedBranch"], false);
    let reasons = partial["keptReasons"].as_array().unwrap();
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].as_str().unwrap().contains("backend"));
    assert!(!wt_frontend.exists());
    assert!(wt_backend.exists());
    assert!(wt_root.exists());

    // Subsequent inspect reflects keptCount == 1 and only backend remaining.
    let mid = svc
        .service(
            &fx.profile,
            1,
            Some("s-multi"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(mid["worktree"]["keptCount"], 1);
    assert_eq!(mid["worktree"]["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(mid["worktree"]["repositories"][0]["name"], "backend");

    // Clean backend, re-inspect, and finish removal -> container and branch both gone.
    fs::remove_file(wt_backend.join("wip.txt")).unwrap();
    let clean_insp = svc
        .service(
            &fx.profile,
            1,
            Some("s-multi"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let final_rem = svc
        .service(
            &fx.profile,
            1,
            Some("s-multi"),
            &json!({ "action": "remove", "version": clean_insp["version"], "branch": "delete" }),
        )
        .expect("final multi-repo removal");
    assert_eq!(final_rem["state"], "gone");
    assert_eq!(final_rem["deletedBranch"], true);
    assert!(!wt_root.exists());
}

#[test]
fn add_repository_rolls_back_on_conflict_and_preserves_existing_branch() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (frontend, f_oid) = fx.init_repo("workspace/frontend");
    let (backend, _b_oid) = fx.init_repo("workspace/backend");
    // Pre-create branch `kettu/rollback` in backend so `worktree add -b` fails.
    run_git(&backend, &["branch", "kettu/rollback"]);

    let wt_root = fx.root.join("workspace-worktrees/rollback");
    let wt_frontend = fx.add_worktree(
        &frontend,
        "workspace-worktrees/rollback/frontend",
        "kettu/rollback",
    );

    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [make_project(&workspace, "Workspace")] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-rb", &workspace, Some("Rollback"), Some(json!({
                "path": wt_root.to_string_lossy(),
                "branch": "kettu/rollback",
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
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(
            &fx.profile,
            1,
            Some("s-rb"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let handle = insp["worktree"]["addableRepositories"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();

    // Existing branch causes git worktree add to fail and roll back without deleting branch.
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s-rb"),
            &json!({ "action": "addRepository", "version": insp["version"], "repoHandle": handle }),
        ),
        Err("request_failed")
    );
    assert!(
        !run_git(&backend, &["branch", "--list", "kettu/rollback"])
            .trim()
            .is_empty(),
        "rollback must preserve pre-existing branch"
    );
    assert!(!wt_root.join("backend").exists());

    // Remove the conflicting branch, place a non-empty file at target path -> conflict.
    run_git(&backend, &["branch", "-D", "kettu/rollback"]);
    fs::write(wt_root.join("backend"), "occupied\n").unwrap();
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s-rb"),
            &json!({ "action": "addRepository", "version": insp["version"], "repoHandle": handle }),
        ),
        Err("conflict")
    );
    assert_eq!(
        fs::read_to_string(wt_root.join("backend")).unwrap(),
        "occupied\n"
    );
}

#[test]
fn create_worktree_helper_handles_single_repo_multi_root_cancellation_and_suffixes() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (frontend, _) = fx.init_repo("workspace/frontend");
    fx.init_repo("workspace/backend");
    fs::create_dir_all(workspace.join(".agents")).unwrap();
    fs::write(workspace.join(".agents").join("rules.md"), "rule 1\n").unwrap();

    let configured_root = fx.root.join("custom-worktrees");
    fx.write_profile_json(
        "settings.json",
        &json!({
            "version": 1,
            "git": { "worktreeRoot": configured_root.to_string_lossy() }
        }),
    );
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [make_project(&workspace, "Workspace")] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({ "version": 1, "sessions": [] }),
    );

    let svc = Worktrees::default();

    // 1. Pre-cancelled creation aborts without leaving folders or branches.
    let cancel = AtomicBool::new(true);
    assert_eq!(
        svc.create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: frontend.to_string_lossy().into_owned(),
                project_root: None,
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: true,
                text: "cancelled task".to_owned(),
                branch_type: None,
                issue: None,
            },
            Some(&cancel),
        ),
        Err("request_failed")
    );
    assert!(
        run_git(&frontend, &["branch", "--list", "kettu/cancelled-task"])
            .trim()
            .is_empty()
    );

    // 2. Single-repo creation + collision suffixing (-2).
    let req_single = CreateWorktreeRequest {
        project_path: frontend.to_string_lossy().into_owned(),
        project_root: None,
        base: Some("main".to_owned()),
        branch: None,
        repositories: None,
        single_repository: true,
        text: "Fix login flow".to_owned(),
        branch_type: None,
        issue: None,
    };
    let first = svc
        .create_worktree(&fx.profile, &req_single, None)
        .expect("create first single-repo worktree");
    assert_eq!(first.branch, "kettu/fix-login-flow");
    assert!(Path::new(&first.path).join(".git").is_file());
    assert!(first.repositories.is_empty());
    let first_val = first.to_session_value(false);
    assert_eq!(first_val["branch"], "kettu/fix-login-flow");

    let second = svc
        .create_worktree(&fx.profile, &req_single, None)
        .expect("create second single-repo worktree with suffix");
    assert_eq!(second.branch, "kettu/fix-login-flow-2");
    assert!(Path::new(&second.path).join(".git").is_file());

    // 3. Multi-root task folder creation shares .agents with digest and checks out both repos.
    let multi = svc
        .create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: workspace.to_string_lossy().into_owned(),
                project_root: Some(workspace.to_string_lossy().into_owned()),
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: false,
                text: "Multi root feature".to_owned(),
                branch_type: None,
                issue: None,
            },
            None,
        )
        .expect("create multi-root task folder worktree");
    assert_eq!(multi.branch, "kettu/multi-root-feature");
    assert_eq!(multi.repositories.len(), 2);
    assert_eq!(multi.agent_copies.len(), 1);
    for entry in &multi.repositories {
        assert!(Path::new(&entry.path).join(".git").is_file());
    }
    assert!(
        Path::new(&multi.agent_copies[0].path)
            .join("rules.md")
            .is_file()
    );
}

#[test]
fn recovery_recreates_missing_worktree_and_prunes_stale_metadata() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
    fs::write(repo.join(".env.local"), "RECOVERED=1\n").unwrap();

    let wt = fx.add_worktree(&repo, "repo-worktrees/recover", "kettu/recover");
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-rec", &repo, Some("Recover"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/recover",
                "base": "main",
                "baseOid": base_oid,
                "removed": "worktree",
            })))]
        }),
    );

    // Delete checkout directory externally while keeping branch.
    fs::remove_dir_all(&wt).unwrap();
    assert!(!wt.exists());

    let mut svc = Worktrees::default();
    assert_eq!(svc.prune_missing_worktree(&fx.profile, "s-rec"), Ok(true));

    // Recreate restores checkout, copies local files, and clears `removed` in sessions.json.
    let rec = svc
        .recreate_worktree(&fx.profile, "s-rec", None)
        .expect("recreate missing worktree from branch");
    assert_eq!(rec["recovered"], true);
    assert!(wt.join(".git").is_file());
    assert_eq!(
        fs::read_to_string(wt.join(".env.local")).unwrap(),
        "RECOVERED=1\n"
    );

    let insp = svc
        .service(
            &fx.profile,
            1,
            Some("s-rec"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(insp["worktree"]["state"], "ready");
    assert_eq!(insp["worktree"]["exists"], true);

    // `removed: "branch"` cannot be recreated from branch -> operation_restricted.
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-gone", &repo, Some("Gone"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/recover",
                "base": "main",
                "baseOid": base_oid,
                "removed": "branch",
            })))]
        }),
    );
    assert_eq!(
        svc.recreate_worktree(&fx.profile, "s-gone", None),
        Err("operation_restricted")
    );
}

#[test]
fn on_setup_changed_fires_after_persistence_and_wait_for_setup_idle_does_not_cancel() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/cb-ok", "kettu/cb-ok");
    let marker = wt.join("ran-to-completion.txt");
    let gate = wt.join("release-setup.gate");

    #[cfg(windows)]
    let ok_cmd = "(for /L %i in (1,1,30) do if not exist release-setup.gate ping -n 2 127.0.0.1 >nul) & echo done > ran-to-completion.txt";
    #[cfg(not(windows))]
    let ok_cmd = "i=0; while [ ! -f release-setup.gate ] && [ $i -lt 300 ]; do sleep 0.05; i=$((i+1)); done && printf done > ran-to-completion.txt";

    let mut project = make_project(&repo, "Repo");
    project["worktree"] = json!({ "setup": ok_cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [project] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-cb", &repo, Some("Callback"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/cb-ok",
                "base": "main",
                "baseOid": base_oid,
                "pending": true,
            })))]
        }),
    );

    let events: Arc<Mutex<Vec<(String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    let profile_for_cb = fx.profile.clone();

    let mut svc = Worktrees::default();
    svc.on_setup_changed(move |wt_path| {
        let stored = read_profile_json(&profile_for_cb, "state/sessions.json");
        let pending_cleared = stored["sessions"][0]["worktree"].get("pending").is_none();
        events_cb.lock().unwrap().push((wt_path, pending_cleared));
    });

    let before = svc
        .service(
            &fx.profile,
            1,
            Some("s-cb"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let started = svc
        .service(
            &fx.profile,
            1,
            Some("s-cb"),
            &json!({ "action": "retrySetup", "version": before["version"] }),
        )
        .unwrap();
    assert_eq!(started["worktree"]["state"], "setup");
    assert!(svc.has_active_setup());

    // Release the gate and verify normal handoff waits without cancelling setup.
    fs::write(&gate, "go\n").unwrap();
    svc.wait_for_setup_idle()
        .expect("wait_for_setup_idle joins cleanly");
    assert!(!svc.has_active_setup());
    assert!(
        marker.is_file(),
        "setup script must finish naturally without cancellation"
    );

    let recorded = events.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert!(same_path(
        &recorded[0].0,
        &wt.to_string_lossy(),
        HOST_IS_WINDOWS
    ));
    assert!(
        recorded[0].1,
        "sessions.json persistence must complete before on_setup_changed fires"
    );

    let after = svc
        .service(
            &fx.profile,
            1,
            Some("s-cb"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(after["worktree"]["state"], "ready");

    // Failing setup also fires on_setup_changed with final setup-failed state.
    #[cfg(windows)]
    let fail_cmd = "echo boom 1>&2 & exit /b 5";
    #[cfg(not(windows))]
    let fail_cmd = "echo boom >&2; exit 5";

    let mut fail_proj = make_project(&repo, "Repo");
    fail_proj["worktree"] = json!({ "setup": fail_cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [fail_proj] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-cb", &repo, Some("Callback"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/cb-ok",
                "base": "main",
                "baseOid": base_oid,
                "pending": true,
            })))]
        }),
    );

    let fail_before = svc
        .service(
            &fx.profile,
            1,
            Some("s-cb"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    let _ = svc
        .service(
            &fx.profile,
            1,
            Some("s-cb"),
            &json!({ "action": "retrySetup", "version": fail_before["version"] }),
        )
        .unwrap();
    svc.wait_for_setup_idle()
        .expect("wait_for_setup_idle joins failed setup");

    let recorded = events.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    assert!(same_path(
        &recorded[1].0,
        &wt.to_string_lossy(),
        HOST_IS_WINDOWS
    ));
    assert!(!recorded[1].1, "failed setup must keep pending: true");

    // Synchronous completion without a setup command clears pending and fires callback.
    let plain_proj = make_project(&repo, "Repo");
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [plain_proj] }),
    );
    assert_eq!(svc.prepare_worktree(&fx.profile, "s-cb"), Ok(true));
    let recorded = events.lock().unwrap().clone();
    assert_eq!(recorded.len(), 3);
    assert!(same_path(
        &recorded[2].0,
        &wt.to_string_lossy(),
        HOST_IS_WINDOWS
    ));
    assert!(recorded[2].1);
}

#[test]
fn fast_setup_completion_never_reports_setup_failed_during_retry_inspect() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/fast-ok", "kettu/fast-ok");

    #[cfg(windows)]
    let fast_cmd = "echo fast-ok > fast-marker.txt";
    #[cfg(not(windows))]
    let fast_cmd = "printf fast-ok > fast-marker.txt";

    let mut project = make_project(&repo, "Repo");
    project["worktree"] = json!({ "setup": fast_cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [project] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-fast", &repo, Some("Fast"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/fast-ok",
                "base": "main",
                "baseOid": base_oid,
                "pending": true,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let before = svc
        .service(
            &fx.profile,
            1,
            Some("s-fast"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(before["worktree"]["state"], "setup-failed");

    let retried = svc
        .service(
            &fx.profile,
            1,
            Some("s-fast"),
            &json!({ "action": "retrySetup", "version": before["version"] }),
        )
        .unwrap();
    let state = retried["worktree"]["state"].as_str().unwrap();
    assert!(
        matches!(state, "setup" | "ready"),
        "fast successful setup must report setup or ready, never setup-failed (got {state})"
    );
    svc.wait_for_setup_idle()
        .expect("wait_for_setup_idle joins fast setup");
    assert!(wt.join("fast-marker.txt").is_file());

    let after = svc
        .service(
            &fx.profile,
            1,
            Some("s-fast"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(after["worktree"]["state"], "ready");
    assert_eq!(after["worktree"]["failure"], Value::Null);
}

#[test]
fn cancellation_stop_setup_and_drop_kill_process_tree_without_firing_callback() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/cancel-tree", "kettu/cancel-tree");
    let sentinel = wt.join("should-never-exist.txt");

    #[cfg(windows)]
    let slow_cmd = "cmd /c \"ping -n 15 127.0.0.1 >nul & echo leaked > should-never-exist.txt\"";
    #[cfg(not(windows))]
    let slow_cmd = "sh -c 'sleep 15 && printf leaked > should-never-exist.txt'";

    let mut project = make_project(&repo, "Repo");
    project["worktree"] = json!({ "setup": slow_cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [project] }),
    );
    let write_pending = || {
        fx.write_profile_json(
            "state/sessions.json",
            &json!({
                "version": 1,
                "sessions": [make_session("s-cancel", &repo, Some("Cancel"), Some(json!({
                    "path": wt.to_string_lossy(),
                    "branch": "kettu/cancel-tree",
                    "base": "main",
                    "baseOid": base_oid,
                    "pending": true,
                })))]
            }),
        );
    };
    write_pending();

    let cb_count = Arc::new(AtomicUsize::new(0));

    // 1. skipSetup cancels running process tree and never fires on_setup_changed.
    {
        let mut svc = Worktrees::default();
        let count_ref = Arc::clone(&cb_count);
        svc.on_setup_changed(move |_| {
            count_ref.fetch_add(1, Ordering::SeqCst);
        });
        let insp = svc
            .service(
                &fx.profile,
                1,
                Some("s-cancel"),
                &json!({ "action": "inspect" }),
            )
            .unwrap();
        let running = svc
            .service(
                &fx.profile,
                1,
                Some("s-cancel"),
                &json!({ "action": "retrySetup", "version": insp["version"] }),
            )
            .unwrap();
        assert!(svc.has_active_setup());
        let skipped = svc
            .service(
                &fx.profile,
                1,
                Some("s-cancel"),
                &json!({ "action": "skipSetup", "version": running["version"] }),
            )
            .unwrap();
        assert_eq!(skipped["worktree"]["state"], "ready");
        assert!(!svc.has_active_setup());
        assert_eq!(cb_count.load(Ordering::SeqCst), 0);

        // 2. stop_setup cancels running job and clears active status without firing callback.
        write_pending();
        let insp2 = svc
            .service(
                &fx.profile,
                1,
                Some("s-cancel"),
                &json!({ "action": "inspect" }),
            )
            .unwrap();
        let _ = svc
            .service(
                &fx.profile,
                1,
                Some("s-cancel"),
                &json!({ "action": "retrySetup", "version": insp2["version"] }),
            )
            .unwrap();
        assert!(svc.has_active_setup());
        svc.stop_setup(&wt.to_string_lossy());
        assert!(!svc.has_active_setup());
        assert_eq!(cb_count.load(Ordering::SeqCst), 0);

        // 3. Drop kills active setup process tree promptly without firing callback.
        let insp3 = svc
            .service(
                &fx.profile,
                1,
                Some("s-cancel"),
                &json!({ "action": "inspect" }),
            )
            .unwrap();
        let _ = svc
            .service(
                &fx.profile,
                1,
                Some("s-cancel"),
                &json!({ "action": "retrySetup", "version": insp3["version"] }),
            )
            .unwrap();
        assert!(svc.has_active_setup());
    }

    assert_eq!(cb_count.load(Ordering::SeqCst), 0);
    assert!(
        !sentinel.exists(),
        "child process tree must be terminated on cancellation and Drop"
    );
}

#[test]
fn setup_completion_serializes_with_session_write_guard_without_clobbering_concurrent_writes() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/guard-tx", "kettu/guard-tx");
    let marker = wt.join("script-done.txt");

    #[cfg(windows)]
    let cmd = "echo ok > script-done.txt";
    #[cfg(not(windows))]
    let cmd = "printf ok > script-done.txt";

    let mut project = make_project(&repo, "Repo");
    project["worktree"] = json!({ "setup": cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [project] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-guard", &repo, Some("Initial Title"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/guard-tx",
                "base": "main",
                "baseOid": base_oid,
                "pending": true,
            })))]
        }),
    );

    let fired = Arc::new(AtomicUsize::new(0));
    let fired_cb = Arc::clone(&fired);
    let mut svc = Worktrees::default();
    svc.on_setup_changed(move |_| {
        fired_cb.fetch_add(1, Ordering::SeqCst);
    });

    let insp = svc
        .service(
            &fx.profile,
            1,
            Some("s-guard"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();

    // Hold the shared session write guard across the script run to prove:
    // (1) the script itself does not block on session_write_guard(),
    // (2) persistence waits for the guard before editing sessions.json or firing callback,
    // (3) concurrent session edits made under the guard are preserved verbatim.
    let guard =
        crate::desktop::catalog::session_write_guard().expect("acquire shared session_write_guard");

    let _ = svc
        .service(
            &fx.profile,
            1,
            Some("s-guard"),
            &json!({ "action": "retrySetup", "version": insp["version"] }),
        )
        .unwrap();

    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while !marker.is_file() && Instant::now() < wait_deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        marker.is_file(),
        "setup script must execute without holding session_write_guard"
    );

    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(
        fired.load(Ordering::SeqCst),
        0,
        "callback must not fire while session_write_guard is held"
    );

    // Simulate a concurrent session management edit under the same guard.
    let mut sessions_doc = read_profile_json(&fx.profile, "state/sessions.json");
    sessions_doc["sessions"][0]["customTitle"] = json!("Renamed Concurrently");
    fx.write_profile_json("state/sessions.json", &sessions_doc);
    drop(guard);

    svc.wait_for_setup_idle()
        .expect("setup finishes once session_write_guard is released");
    assert_eq!(fired.load(Ordering::SeqCst), 1);

    let final_doc = read_profile_json(&fx.profile, "state/sessions.json");
    assert_eq!(
        final_doc["sessions"][0]["customTitle"], "Renamed Concurrently",
        "setup persistence must not overwrite concurrent session edits"
    );
    assert!(
        final_doc["sessions"][0]["worktree"]
            .get("pending")
            .is_none(),
        "setup persistence must clear pending after acquiring guard"
    );

    let after = svc
        .service(
            &fx.profile,
            1,
            Some("s-guard"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();
    assert_eq!(after["worktree"]["state"], "ready");
}

#[test]
fn rollback_creation_removes_untouched_and_refuses_touched_or_unsafe_worktrees() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (frontend, f_oid) = fx.init_repo("workspace/frontend");
    let (backend, _b_oid) = fx.init_repo("workspace/backend");
    let subdir = frontend.join("packages").join("app");
    fs::create_dir_all(&subdir).unwrap();
    fs::write(subdir.join("index.txt"), "app\n").unwrap();
    run_git(&frontend, &["add", "packages/app/index.txt"]);
    run_git(&frontend, &["commit", "-m", "add subdir"]);

    fs::create_dir_all(workspace.join(".agents")).unwrap();
    fs::write(workspace.join(".agents").join("rules.md"), "rule\n").unwrap();

    let configured_root = fx.root.join("rb-worktrees");
    fx.write_profile_json(
        "settings.json",
        &json!({
            "version": 1,
            "git": { "worktreeRoot": configured_root.to_string_lossy() }
        }),
    );
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [make_project(&workspace, "Workspace")] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({ "version": 1, "sessions": [] }),
    );

    let svc = Worktrees::default();

    // 1. Newly-created untouched single-repo worktree rolls back cleanly and is idempotent.
    let created_single = svc
        .create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: frontend.to_string_lossy().into_owned(),
                project_root: None,
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: true,
                text: "rollback single".to_owned(),
                branch_type: None,
                issue: None,
            },
            None,
        )
        .unwrap();
    assert!(Path::new(&created_single.path).is_dir());
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &created_single),
        Ok(())
    );
    assert!(!Path::new(&created_single.path).exists());
    assert!(
        run_git(&frontend, &["branch", "--list", &created_single.branch])
            .trim()
            .is_empty()
    );
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &created_single),
        Ok(())
    );

    // 2. Single-repo worktree created from a subdirectory (`cwd.is_some()`) rolls back cleanly.
    let created_sub = svc
        .create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: subdir.to_string_lossy().into_owned(),
                project_root: None,
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: true,
                text: "rollback subdir".to_owned(),
                branch_type: None,
                issue: None,
            },
            None,
        )
        .unwrap();
    assert!(created_sub.cwd.is_some());
    assert_eq!(
        svc.rollback_creation(&subdir.to_string_lossy(), &created_sub),
        Ok(())
    );
    assert!(!Path::new(&created_sub.path).exists());
    assert!(
        run_git(&frontend, &["branch", "--list", &created_sub.branch])
            .trim()
            .is_empty()
    );

    // 3. Multi-repo task folder with `.agents` copies rolls back cleanly when untouched.
    let created_multi = svc
        .create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: workspace.to_string_lossy().into_owned(),
                project_root: Some(workspace.to_string_lossy().into_owned()),
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: false,
                text: "rollback multi".to_owned(),
                branch_type: None,
                issue: None,
            },
            None,
        )
        .unwrap();
    assert_eq!(created_multi.repositories.len(), 2);
    assert_eq!(created_multi.agent_copies.len(), 1);
    assert_eq!(
        svc.rollback_creation(&workspace.to_string_lossy(), &created_multi),
        Ok(())
    );
    assert!(!Path::new(&created_multi.path).exists());
    assert!(
        run_git(&frontend, &["branch", "--list", &created_multi.branch])
            .trim()
            .is_empty()
    );
    assert!(
        run_git(&backend, &["branch", "--list", &created_multi.branch])
            .trim()
            .is_empty()
    );

    // 4. Touched worktree (uncommitted file, new commit, switched branch) is refused with conflict.
    let touched = svc
        .create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: frontend.to_string_lossy().into_owned(),
                project_root: None,
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: true,
                text: "rollback touched".to_owned(),
                branch_type: None,
                issue: None,
            },
            None,
        )
        .unwrap();
    let touched_dir = Path::new(&touched.path);

    // 4a. Uncommitted file -> conflict, preserved.
    fs::write(touched_dir.join("wip.txt"), "keep\n").unwrap();
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &touched),
        Err("conflict")
    );
    assert!(touched_dir.is_dir());

    // 4b. Committed change -> conflict, preserved.
    run_git(touched_dir, &["add", "wip.txt"]);
    run_git(touched_dir, &["commit", "-m", "new work"]);
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &touched),
        Err("conflict")
    );
    assert!(touched_dir.is_dir());
    assert!(
        !run_git(&frontend, &["branch", "--list", &touched.branch])
            .trim()
            .is_empty()
    );

    // 4c. Switched branch inside worktree -> conflict, preserved.
    let switched = svc
        .create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: frontend.to_string_lossy().into_owned(),
                project_root: None,
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: true,
                text: "rollback switched".to_owned(),
                branch_type: None,
                issue: None,
            },
            None,
        )
        .unwrap();
    run_git(Path::new(&switched.path), &["checkout", "--detach", "HEAD"]);
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &switched),
        Err("conflict")
    );
    assert!(Path::new(&switched.path).is_dir());

    // 4d. Multi-repo with extra container file -> conflict, preserved.
    let multi_dirty = svc
        .create_worktree(
            &fx.profile,
            &CreateWorktreeRequest {
                project_path: workspace.to_string_lossy().into_owned(),
                project_root: Some(workspace.to_string_lossy().into_owned()),
                base: Some("main".to_owned()),
                branch: None,
                repositories: None,
                single_repository: false,
                text: "rollback multi dirty".to_owned(),
                branch_type: None,
                issue: None,
            },
            None,
        )
        .unwrap();
    fs::write(Path::new(&multi_dirty.path).join("extra.txt"), "keep\n").unwrap();
    assert_eq!(
        svc.rollback_creation(&workspace.to_string_lossy(), &multi_dirty),
        Err("conflict")
    );
    assert!(Path::new(&multi_dirty.path).is_dir());

    // 5. Invalid, forged, main-repo, and unregistered targets are rejected cleanly.
    let bogus_main = CreatedWorktree {
        path: frontend.to_string_lossy().into_owned(),
        cwd: None,
        branch: "kettu/bogus".to_owned(),
        base: "main".to_owned(),
        base_oid: f_oid.clone(),
        repositories: Vec::new(),
        agent_copies: Vec::new(),
    };
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &bogus_main),
        Err("operation_restricted")
    );

    let unrelated = fx.root.join("unrelated-dir");
    fs::create_dir_all(&unrelated).unwrap();
    let bogus_unregistered = CreatedWorktree {
        path: unrelated.to_string_lossy().into_owned(),
        cwd: None,
        branch: "kettu/unregistered".to_owned(),
        base: "main".to_owned(),
        base_oid: f_oid.clone(),
        repositories: Vec::new(),
        agent_copies: Vec::new(),
    };
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &bogus_unregistered),
        Err("conflict")
    );
    assert!(unrelated.is_dir());

    let bogus_remote = CreatedWorktree {
        path: "kettu-host:0123456789abcdef0123456789abcdef:/wt".to_owned(),
        cwd: None,
        branch: "kettu/remote".to_owned(),
        base: "main".to_owned(),
        base_oid: f_oid,
        repositories: Vec::new(),
        agent_copies: Vec::new(),
    };
    assert_eq!(
        svc.rollback_creation(&frontend.to_string_lossy(), &bogus_remote),
        Err("invalid_request")
    );

    // Corrupted repo config must return request_failed and preserve the checkout during rollback.
    let (corrupt_repo, corrupt_oid) = fx.init_repo("corrupt-rb-repo");
    let corrupt_wt = fx.add_worktree(&corrupt_repo, "corrupt-rb-worktrees/wt", "kettu/corrupt-rb");
    fs::write(
        corrupt_repo.join(".git").join("config"),
        [0xffu8, 0xfe, 0xfd],
    )
    .unwrap();
    let corrupt_created = CreatedWorktree {
        path: corrupt_wt.to_string_lossy().into_owned(),
        cwd: None,
        branch: "kettu/corrupt-rb".to_owned(),
        base: "main".to_owned(),
        base_oid: corrupt_oid,
        repositories: Vec::new(),
        agent_copies: Vec::new(),
    };
    assert_eq!(
        svc.rollback_creation(&corrupt_repo.to_string_lossy(), &corrupt_created),
        Err("request_failed")
    );
    assert!(corrupt_wt.is_dir());
}

#[test]
fn setup_command_only_runs_from_active_trusted_project_and_never_untrusted_input() {
    let fx = Fixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    let wt = fx.add_worktree(&repo, "repo-worktrees/trusted", "kettu/trusted");
    let marker = wt.join("should-not-run.txt");

    #[cfg(windows)]
    let cmd = "echo bad > should-not-run.txt";
    #[cfg(not(windows))]
    let cmd = "printf bad > should-not-run.txt";

    // Archived project's setup command must not execute.
    let mut archived_proj = make_project(&repo, "Repo");
    archived_proj["archivedAt"] = json!(1_700_000_099_000u64);
    archived_proj["worktree"] = json!({ "setup": cmd, "setupMinutes": 10 });
    fx.write_profile_json(
        "state/projects.json",
        &json!({ "version": 1, "projects": [archived_proj] }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-trust", &repo, Some("Trust"), Some(json!({
                "path": wt.to_string_lossy(),
                "branch": "kettu/trusted",
                "base": "main",
                "baseOid": base_oid,
                "pending": true,
            })))]
        }),
    );

    let mut svc = Worktrees::default();
    let insp = svc
        .service(
            &fx.profile,
            1,
            Some("s-trust"),
            &json!({ "action": "inspect" }),
        )
        .unwrap();

    // Free-form untrusted command fields are rejected before execution.
    for payload in [
        json!({ "action": "retrySetup", "version": insp["version"], "command": "echo hi" }),
        json!({ "action": "retrySetup", "version": insp["version"], "setup": "echo hi" }),
        json!({ "action": "skipSetup", "version": insp["version"], "command": "echo hi" }),
    ] {
        assert_eq!(
            svc.service(&fx.profile, 1, Some("s-trust"), &payload),
            Err("unexpected_field")
        );
    }

    // Archived project falls back to default (no setup command) and clears pending without running cmd.
    let retried = svc
        .service(
            &fx.profile,
            1,
            Some("s-trust"),
            &json!({ "action": "retrySetup", "version": insp["version"] }),
        )
        .unwrap();
    assert_eq!(retried["worktree"]["state"], "ready");
    assert!(
        !marker.exists(),
        "archived project setup command must not run"
    );
}

#[test]
fn select_existing_worktree_managed_states_multi_repo_and_project_boundaries() {
    let fx = Fixture::new();
    let workspace = fx.root.join("workspace");
    let (repo_a, oid_a) = fx.init_repo("repo-a");
    let (repo_b, _oid_b) = fx.init_repo("repo-b");
    let (frontend, f_oid) = fx.init_repo("workspace/frontend");
    let (backend, b_oid) = fx.init_repo("workspace/backend");

    let wt_ready = fx.add_worktree(&repo_a, "repo-a-worktrees/ready", "kettu/ready");
    let wt_failed = fx.add_worktree(&repo_a, "repo-a-worktrees/failed", "kettu/failed");
    let wt_removed = fx.add_worktree(&repo_a, "repo-a-worktrees/removed", "kettu/removed");
    let wt_broken = fx.add_worktree(&repo_a, "repo-a-worktrees/broken", "kettu/broken");
    fs::remove_file(wt_broken.join(".git")).unwrap();

    let wt_multi_root = fx.root.join("workspace-worktrees/multi-select");
    let wt_frontend = fx.add_worktree(
        &frontend,
        "workspace-worktrees/multi-select/frontend",
        "kettu/multi-select",
    );
    let wt_backend = fx.add_worktree(
        &backend,
        "workspace-worktrees/multi-select/backend",
        "kettu/multi-select",
    );

    fx.write_profile_json(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [
                make_project(&repo_a, "Repo A"),
                make_project(&repo_b, "Repo B"),
                make_project(&workspace, "Workspace"),
            ]
        }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                make_session("s-ready", &repo_a, Some("Ready"), Some(json!({
                    "path": wt_ready.to_string_lossy(),
                    "branch": "kettu/ready",
                    "base": "main",
                    "baseOid": oid_a,
                }))),
                make_session("s-failed", &repo_a, Some("Failed"), Some(json!({
                    "path": wt_failed.to_string_lossy(),
                    "branch": "kettu/failed",
                    "base": "main",
                    "baseOid": oid_a,
                    "pending": true,
                }))),
                make_session("s-removed", &repo_a, Some("Removed"), Some(json!({
                    "path": wt_removed.to_string_lossy(),
                    "branch": "kettu/removed",
                    "base": "main",
                    "baseOid": oid_a,
                    "removed": "worktree",
                }))),
                make_session("s-broken", &repo_a, Some("Broken"), Some(json!({
                    "path": wt_broken.to_string_lossy(),
                    "branch": "kettu/broken",
                    "base": "main",
                    "baseOid": oid_a,
                }))),
                make_session("s-multi", &workspace, Some("Multi"), Some(json!({
                    "path": wt_multi_root.to_string_lossy(),
                    "branch": "kettu/multi-select",
                    "base": "main",
                    "baseOid": f_oid,
                    "repositories": [
                        {
                            "repo": frontend.to_string_lossy(),
                            "path": wt_frontend.to_string_lossy(),
                            "base": "main",
                            "baseOid": f_oid,
                        },
                        {
                            "repo": backend.to_string_lossy(),
                            "path": wt_backend.to_string_lossy(),
                            "base": "main",
                            "baseOid": b_oid,
                        },
                    ]
                }))),
            ]
        }),
    );

    let svc = Worktrees::default();

    // 1. Ready managed single-repo worktree attaches cleanly without pending or externalWorktree.
    let sel = svc
        .select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_ready.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        )
        .expect("select ready managed worktree");
    assert_eq!(sel.branch, "kettu/ready");
    assert_eq!(sel.state(), "ready");
    assert!(!sel.pending);
    assert!(!sel.external_worktree);
    let wire = sel.to_session_value();
    assert!(wire.get("pending").is_none());
    assert!(wire.get("externalWorktree").is_none());

    // 2. Multi-repo managed worktree preserves all repositories.
    let multi = svc
        .select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: workspace.to_string_lossy().into_owned(),
                worktree_path: wt_multi_root.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        )
        .expect("select ready multi-repo worktree");
    assert_eq!(multi.repositories.len(), 2);
    assert_eq!(
        multi.to_session_value()["repositories"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 3. Another project cannot attach to Repo A's managed worktree.
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_b.to_string_lossy().into_owned(),
                worktree_path: wt_ready.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("invalid_request")
    );

    // 4. setup-failed -> conflict, removed -> operation_restricted, broken .git -> not_found.
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_failed.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("conflict")
    );
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_removed.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_broken.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("not_found")
    );
}

#[test]
fn select_existing_worktree_external_linked_security_boundaries() {
    let fx = Fixture::new();
    let (repo_a, _) = fx.init_repo("repo-a");
    let (repo_b, _) = fx.init_repo("repo-b");
    let workspace = fx.root.join("workspace");
    let (nested_repo, _) = fx.init_repo("workspace/nested");

    let wt_a = fx.add_worktree(&repo_a, "ext/wt-a", "feat/a");
    let wt_b = fx.add_worktree(&repo_b, "ext/wt-b", "feat/b");
    let wt_nested = fx.add_worktree(&nested_repo, "ext/wt-nested", "feat/nested");

    fx.write_profile_json(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [
                make_project(&repo_a, "Repo A"),
                make_project(&workspace, "Workspace"),
            ]
        }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({ "version": 1, "sessions": [] }),
    );

    let mut svc = Worktrees::default();

    // 1. Mutually linked external worktree of project_path succeeds and marks externalWorktree.
    let ext = svc
        .select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_a.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        )
        .expect("accept mutually linked external worktree");
    assert!(ext.external_worktree);
    assert_eq!(ext.branch, "feat/a");
    assert!(ext.repo.is_none());
    let ext_val = ext.to_session_value();
    assert_eq!(ext_val["externalWorktree"], true);
    assert!(ext_val.get("pending").is_none());

    // 2. External linked worktree of a nested sub-repository records `repo` and inspects cleanly.
    let nested_ext = svc
        .select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: workspace.to_string_lossy().into_owned(),
                worktree_path: wt_nested.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        )
        .expect("accept nested sub-repo external worktree");
    assert!(nested_ext.external_worktree);
    assert!(nested_ext.repo.as_deref().is_some_and(|r| same_path(
        r,
        &nested_repo.to_string_lossy(),
        HOST_IS_WINDOWS
    )));
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-ext-nested", &workspace, Some("Nested Ext"), Some(nested_ext.to_session_value()))]
        }),
    );
    let inspected_nested = svc
        .service(
            &fx.profile,
            1,
            Some("s-ext-nested"),
            &json!({ "action": "inspect" }),
        )
        .expect("inspect external worktree of nested sub-repo");
    assert_eq!(inspected_nested["worktree"]["branch"], "feat/nested");
    assert_eq!(inspected_nested["worktree"]["state"], "ready");
    // External worktrees remain protected from removal.
    assert_eq!(
        svc.service(
            &fx.profile,
            1,
            Some("s-ext-nested"),
            &json!({ "action": "remove", "version": inspected_nested["version"], "branch": "keep" }),
        ),
        Err("operation_restricted")
    );

    // Reset empty sessions for remaining external resolution checks.
    fx.write_profile_json(
        "state/sessions.json",
        &json!({ "version": 1, "sessions": [] }),
    );

    // 3. Forged one-way .git pointer is rejected with invalid_request.
    let forged = fx.root.join("ext/forged");
    fs::create_dir_all(&forged).unwrap();
    fs::write(forged.join(".git"), fs::read(wt_a.join(".git")).unwrap()).unwrap();
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: forged.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("invalid_request")
    );

    // 4. Tampered back-pointer (`gitdir` redirected elsewhere) is rejected with invalid_request.
    let wt_tampered = fx.add_worktree(&repo_a, "ext/wt-tampered", "feat/tampered");
    let dot_git_text = fs::read_to_string(wt_tampered.join(".git")).unwrap();
    let git_dir = dot_git_text.trim().strip_prefix("gitdir:").unwrap().trim();
    fs::write(
        Path::new(git_dir).join("gitdir"),
        format!("{}\n", wt_a.join(".git").display()),
    )
    .unwrap();
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_tampered.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("invalid_request")
    );

    // 5. Traversal segment `..` is rejected with invalid_request.
    let sub_dir = fx.root.join("ext/sub");
    fs::create_dir_all(&sub_dir).unwrap();
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: format!("{}/../wt-a", sub_dir.display()),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("invalid_request")
    );

    // 6. Another repo's worktree, parent-repo widening, and subdirectory inside a worktree are rejected.
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_b.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("invalid_request")
    );
    let sub_project = repo_a.join("packages/web");
    fs::create_dir_all(&sub_project).unwrap();
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: sub_project.to_string_lossy().into_owned(),
                worktree_path: wt_a.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("invalid_request")
    );
    let wt_subdir = wt_a.join("nested-sub");
    fs::create_dir_all(&wt_subdir).unwrap();
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: repo_a.to_string_lossy().into_owned(),
                worktree_path: wt_subdir.to_string_lossy().into_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("invalid_request")
    );

    // 7. Deleted/prunable worktree, main repo itself, and plain directory return not_found.
    let wt_deleted = fx.add_worktree(&repo_a, "ext/wt-deleted", "feat/deleted");
    fs::remove_dir_all(&wt_deleted).unwrap();
    let plain_dir = fx.root.join("ext/plain");
    fs::create_dir_all(&plain_dir).unwrap();
    for target in [&wt_deleted, &repo_a, &plain_dir] {
        assert_eq!(
            svc.select_existing_worktree(
                &fx.profile,
                &ExistingWorktreeRequest {
                    project_path: repo_a.to_string_lossy().into_owned(),
                    worktree_path: target.to_string_lossy().into_owned(),
                    ..ExistingWorktreeRequest::default()
                },
            ),
            Err("not_found"),
            "target: {}",
            target.display()
        );
    }

    // 8. Leaf and ancestor symlinks/junctions are rejected with invalid_request.
    #[cfg(unix)]
    {
        let leaf_link = fx.root.join("ext/link-to-wt-a");
        std::os::unix::fs::symlink(&wt_a, &leaf_link).unwrap();
        assert_eq!(
            svc.select_existing_worktree(
                &fx.profile,
                &ExistingWorktreeRequest {
                    project_path: repo_a.to_string_lossy().into_owned(),
                    worktree_path: leaf_link.to_string_lossy().into_owned(),
                    ..ExistingWorktreeRequest::default()
                },
            ),
            Err("invalid_request")
        );

        let parent_link = fx.root.join("parent-link");
        std::os::unix::fs::symlink(fx.root.join("ext"), &parent_link).unwrap();
        assert_eq!(
            svc.select_existing_worktree(
                &fx.profile,
                &ExistingWorktreeRequest {
                    project_path: repo_a.to_string_lossy().into_owned(),
                    worktree_path: parent_link.join("wt-a").to_string_lossy().into_owned(),
                    ..ExistingWorktreeRequest::default()
                },
            ),
            Err("invalid_request")
        );
    }
    #[cfg(windows)]
    {
        let leaf_junction = fx.root.join("ext/junction-to-wt-a");
        crate::worktree_fs::create_directory_junction(
            &wt_a.to_string_lossy(),
            &leaf_junction.to_string_lossy(),
        )
        .unwrap();
        assert_eq!(
            svc.select_existing_worktree(
                &fx.profile,
                &ExistingWorktreeRequest {
                    project_path: repo_a.to_string_lossy().into_owned(),
                    worktree_path: leaf_junction.to_string_lossy().into_owned(),
                    ..ExistingWorktreeRequest::default()
                },
            ),
            Err("invalid_request")
        );
    }
}

#[test]
fn select_existing_worktree_enforces_caller_scope_and_permissions() {
    let fx = Fixture::new();
    let (repo_reg, oid_reg) = fx.init_repo("repo-reg");
    let (repo_unreg, _) = fx.init_repo("repo-unreg");

    let wt_managed = fx.add_worktree(&repo_reg, "repo-reg-worktrees/managed", "kettu/managed");
    let wt_ext_reg = fx.add_worktree(&repo_reg, "ext/wt-reg", "feat/ext-reg");
    let wt_ext_unreg = fx.add_worktree(&repo_unreg, "ext/wt-unreg", "feat/ext-unreg");

    fx.write_profile_json(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [make_project(&repo_reg, "Registered")]
        }),
    );
    fx.write_profile_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [make_session("s-managed", &repo_reg, Some("Managed"), Some(json!({
                "path": wt_managed.to_string_lossy(),
                "branch": "kettu/managed",
                "base": "main",
                "baseOid": oid_reg,
            })))]
        }),
    );

    let svc = Worktrees::default();
    let base_ext = |project: &Path, wt: &Path| ExistingWorktreeRequest {
        project_path: project.to_string_lossy().into_owned(),
        worktree_path: wt.to_string_lossy().into_owned(),
        ..ExistingWorktreeRequest::default()
    };

    // Bot, sub-session, and scratch callers cannot attach via worktree.path.
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                is_bot: true,
                ..base_ext(&repo_reg, &wt_managed)
            },
        ),
        Err("invalid_request")
    );
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                has_parent: true,
                ..base_ext(&repo_reg, &wt_managed)
            },
        ),
        Err("invalid_request")
    );
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                is_scratch: true,
                ..base_ext(&repo_reg, &wt_managed)
            },
        ),
        Err("invalid_request")
    );

    // authorizedRoots and stepAllowedPaths block even Kettu-managed worktrees.
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                has_authorized_roots: true,
                ..base_ext(&repo_reg, &wt_managed)
            },
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                has_step_allowed_paths: true,
                ..base_ext(&repo_reg, &wt_managed)
            },
        ),
        Err("operation_restricted")
    );

    // Scoped, read-only, delegated, unregistered-folder, and paired-unregistered callers
    // cannot attach to external worktrees, while Kettu-managed worktrees remain allowed.
    let external_denied_cases = vec![
        ExistingWorktreeRequest {
            has_scope: true,
            ..base_ext(&repo_reg, &wt_ext_reg)
        },
        ExistingWorktreeRequest {
            mode: Some("read-only".to_owned()),
            ..base_ext(&repo_reg, &wt_ext_reg)
        },
        ExistingWorktreeRequest {
            mode: Some("plan".to_owned()),
            ..base_ext(&repo_reg, &wt_ext_reg)
        },
        ExistingWorktreeRequest {
            collaboration_mode: Some("plan".to_owned()),
            ..base_ext(&repo_reg, &wt_ext_reg)
        },
        ExistingWorktreeRequest {
            is_delegated_or_remote: true,
            ..base_ext(&repo_reg, &wt_ext_reg)
        },
        ExistingWorktreeRequest {
            register_project: Some(false),
            ..base_ext(&repo_reg, &wt_ext_reg)
        },
        ExistingWorktreeRequest {
            is_paired_device: true,
            ..base_ext(&repo_unreg, &wt_ext_unreg)
        },
    ];
    for req in external_denied_cases {
        assert_eq!(
            svc.select_existing_worktree(&fx.profile, &req),
            Err("operation_restricted"),
            "external worktree should be denied for {req:?}"
        );
    }

    // Read-only mode can still attach to an existing Kettu-managed worktree of the same project.
    let managed_ro = svc
        .select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                mode: Some("read-only".to_owned()),
                ..base_ext(&repo_reg, &wt_managed)
            },
        )
        .expect("read-only caller can attach to Kettu-managed worktree");
    assert!(!managed_ro.external_worktree);

    // Paired computer targeting a registered non-archived project may attach to external worktree.
    let paired_reg = svc
        .select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                is_paired_device: true,
                ..base_ext(&repo_reg, &wt_ext_reg)
            },
        )
        .expect("paired device allowed on registered project");
    assert!(paired_reg.external_worktree);

    // Remote kettu-host paths are restricted.
    assert_eq!(
        svc.select_existing_worktree(
            &fx.profile,
            &ExistingWorktreeRequest {
                project_path: "kettu-host:0123456789abcdef0123456789abcdef:/repo".to_owned(),
                worktree_path: "kettu-host:0123456789abcdef0123456789abcdef:/wt".to_owned(),
                ..ExistingWorktreeRequest::default()
            },
        ),
        Err("operation_restricted")
    );
}
