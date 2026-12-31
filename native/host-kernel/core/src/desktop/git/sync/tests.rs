use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

const OID_A: &str = "1111111111111111111111111111111111111111";
const OID_B: &str = "2222222222222222222222222222222222222222";
const OID_C: &str = "3333333333333333333333333333333333333333";

static SEQ: AtomicU64 = AtomicU64::new(0);

fn fake_root() -> &'static Path {
    if cfg!(windows) {
        Path::new(r"C:\repo")
    } else {
        Path::new("/repo")
    }
}

fn safe_ok(text: &str) -> bool {
    !text.contains("SECRET")
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn ok_plan(res: Result<super::super::WritePlan, &'static str>) -> super::super::WritePlan {
    match res {
        Ok(plan) => plan,
        Err(err) => panic!("expected Ok(WritePlan), got Err({err})"),
    }
}

fn err_code<T>(res: Result<T, &'static str>) -> &'static str {
    match res {
        Err(err) => err,
        Ok(_) => panic!("expected Err, got Ok"),
    }
}

fn base_status() -> Value {
    json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "defaultBranch": "main",
        "oid": OID_A,
        "detached": false,
        "upstream": { "name": "origin/main", "ahead": 1, "behind": 0 },
        "base": null,
        "remote": { "name": "origin", "provider": "github" },
        "push": {
            "kind": "remote",
            "remote": "origin",
            "branch": "main",
            "setUpstream": false,
            "allowed": true
        },
        "lastFetchedAt": null,
        "operation": null,
        "conflicts": 0,
        "tracked": 0,
        "untracked": 0,
        "insertions": 0,
        "deletions": 0,
        "commits": [],
        "files": [],
        "omitted": 0
    })
}

fn unused_run(_: &Path, _: &[&str]) -> Result<String, &'static str> {
    panic!("unexpected git invocation")
}

struct TempSyncFixture {
    root: PathBuf,
    bare: PathBuf,
    local: PathBuf,
    peer: PathBuf,
    global_cfg: PathBuf,
}

impl TempSyncFixture {
    fn new(initial_push: bool) -> Self {
        let root = std::env::temp_dir().join(format!(
            "kettu-git-sync-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let bare = root.join("remote.git");
        let local = root.join("local");
        let peer = root.join("peer");
        let global_cfg = root.join("gitconfig");
        fs::create_dir_all(&root).expect("create temp root");
        fs::write(&global_cfg, "").expect("create empty global gitconfig");

        let fixture = Self {
            root,
            bare,
            local,
            peer,
            global_cfg,
        };
        fixture.git(
            &fixture.root,
            &[
                "init",
                "--bare",
                "-q",
                "-b",
                "main",
                fixture.bare.to_str().unwrap(),
            ],
        );
        fixture.git(
            &fixture.root,
            &["init", "-q", "-b", "main", fixture.local.to_str().unwrap()],
        );
        fixture.git(
            &fixture.local,
            &["remote", "add", "origin", fixture.bare.to_str().unwrap()],
        );
        fs::write(fixture.local.join("README.md"), "init\n").expect("write readme");
        fixture.git(&fixture.local, &["add", "."]);
        fixture.git(&fixture.local, &["commit", "-q", "-m", "Initial commit"]);

        if initial_push {
            fixture.git(&fixture.local, &["push", "-q", "-u", "origin", "main"]);
            fixture.git(
                &fixture.root,
                &[
                    "clone",
                    "-q",
                    fixture.bare.to_str().unwrap(),
                    fixture.peer.to_str().unwrap(),
                ],
            );
        }
        fixture
    }

    fn git_cmd(&self, dir: &Path, args: &[&str]) -> std::process::Output {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir).args(args);
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CEILING_DIRECTORIES",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_ALLOW_PROTOCOL",
            "GIT_NO_LAZY_FETCH",
        ] {
            cmd.env_remove(key);
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &self.global_cfg)
            .env("GIT_AUTHOR_NAME", "Test Author")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test Author")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C");
        cmd.output().expect("spawn git")
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.git_cmd(dir, args);
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("utf8 stdout")
    }

    fn run_plan(&self, dir: &Path, plan: &super::super::WritePlan) {
        assert!(plan.stdin.is_none());
        let args: Vec<&str> = plan.args.iter().map(String::as_str).collect();
        self.git(dir, &args);
    }

    fn bare_refs(&self) -> BTreeMap<String, String> {
        let out = self.git(
            &self.bare,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        );
        let mut refs = BTreeMap::new();
        for line in out.lines() {
            if let Some((refname, oid)) = line.split_once(' ') {
                refs.insert(refname.to_owned(), oid.to_owned());
            }
        }
        refs
    }
}

impl Drop for TempSyncFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn fetch_validates_fields_target_freshness_and_allows_blocked_repo() {
    let root = fake_root();
    let project = root.to_str().unwrap();
    let mut blocked = base_status();
    blocked["operation"] = json!("merge");
    blocked["conflicts"] = json!(2);

    let req = json!({
        "action": "fetch",
        "project": project,
        "version": 1,
        "remote": "origin"
    });
    let plan = ok_plan(prepare_with(
        root,
        &req,
        &blocked,
        &blocked,
        None,
        SyncOps {
            run: unused_run,
            safe: safe_ok,
        },
    ));
    assert_eq!(plan.args, vec!["fetch", "--prune"]);
    assert!(plan.stdin.is_none());

    let bad_confirm = json!({
        "action": "fetch",
        "project": project,
        "version": 1,
        "remote": "origin",
        "confirmed": false
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &bad_confirm,
            &blocked,
            &blocked,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        INVALID_REQUEST
    );

    let wrong_remote = json!({
        "action": "fetch",
        "project": project,
        "version": 1,
        "remote": "upstream"
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &wrong_remote,
            &blocked,
            &blocked,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    // Branch drift or remote target change between snapshot and fresh is refused.
    let mut drifted = blocked.clone();
    drifted["branch"] = json!("other");
    assert_eq!(
        err_code(prepare_with(
            root,
            &req,
            &blocked,
            &drifted,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    let mut remote_changed = blocked.clone();
    remote_changed["remote"] = json!({ "name": "upstream", "provider": null });
    assert_eq!(
        err_code(prepare_with(
            root,
            &req,
            &blocked,
            &remote_changed,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );
}

#[test]
fn pull_plans_tracked_and_inferred_upstreams_and_rejects_diverged() {
    let root = fake_root();
    let project = root.to_str().unwrap();
    let mut behind = base_status();
    behind["upstream"] = json!({ "name": "origin/main", "ahead": 0, "behind": 2 });
    let req = json!({
        "action": "pull",
        "project": project,
        "version": 1,
        "upstream": "origin/main"
    });

    // Configured upstream tracking uses plain `git pull --ff-only --no-rebase`.
    let tracked_cfg = "branch.main.remote\norigin\0branch.main.merge\nrefs/heads/main\0";
    let tracked_plan = ok_plan(prepare_with(
        root,
        &req,
        &behind,
        &behind,
        None,
        SyncOps {
            run: |_: &Path, args: &[&str]| {
                assert_eq!(args, &["config", "-z", "--list"]);
                Ok(tracked_cfg.to_owned())
            },
            safe: safe_ok,
        },
    ));
    assert_eq!(tracked_plan.args, vec!["pull", "--ff-only", "--no-rebase"]);

    // Inferred upstream (no branch.<name>.remote) passes explicit remote and refspec.
    let inferred_plan = ok_plan(prepare_with(
        root,
        &req,
        &behind,
        &behind,
        None,
        SyncOps {
            run: |_: &Path, _: &[&str]| {
                Ok("remote.origin.url\nhttps://example.com/a/b.git\0".to_owned())
            },
            safe: safe_ok,
        },
    ));
    assert_eq!(
        inferred_plan.args,
        vec![
            "pull",
            "--ff-only",
            "--no-rebase",
            "--",
            "origin",
            "refs/heads/main"
        ]
    );

    // Diverged branch is refused before any write runs.
    let mut diverged = behind.clone();
    diverged["upstream"] = json!({ "name": "origin/main", "ahead": 1, "behind": 1 });
    assert_eq!(
        err_code(prepare_with(
            root,
            &req,
            &diverged,
            &diverged,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );
    assert_eq!(
        err_code(prepare_with(
            root,
            &req,
            &behind,
            &diverged,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    // Blocked operation/conflicts refuse pull.
    let mut merging = behind.clone();
    merging["operation"] = json!("merge");
    assert_eq!(
        err_code(prepare_with(
            root,
            &req,
            &merging,
            &merging,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );
}

#[test]
fn push_enforces_confirmation_no_force_and_atomic_tags() {
    let root = fake_root();
    let project = root.to_str().unwrap();
    let default_st = base_status();

    // Default branch push without confirmation is invalid_request.
    let unconfirmed_default = json!({
        "action": "push",
        "project": project,
        "version": 1,
        "remote": "origin",
        "branch": "main"
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &unconfirmed_default,
            &default_st,
            &default_st,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        INVALID_REQUEST
    );

    // Confirmed default branch push with tags uses --atomic and --no-follow-tags.
    let confirmed_tags = json!({
        "action": "push",
        "project": project,
        "version": 1,
        "confirmed": true,
        "remote": "origin",
        "branch": "main",
        "tags": ["v1.0.0", "release/v1.0.1+23"]
    });
    let plan = ok_plan(prepare_with(
        root,
        &confirmed_tags,
        &default_st,
        &default_st,
        None,
        SyncOps {
            run: unused_run,
            safe: safe_ok,
        },
    ));
    assert_eq!(
        plan.args,
        vec![
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--atomic",
            "--",
            "origin",
            "refs/heads/main:refs/heads/main",
            "refs/tags/v1.0.0",
            "refs/tags/release/v1.0.1+23",
        ]
    );
    assert!(
        !plan
            .args
            .iter()
            .any(|a| a.contains("force") || a == "-f" || a.starts_with('+'))
    );

    // Non-default branch push without tags runs without confirmed: true and without --atomic.
    let mut feat_st = base_status();
    feat_st["branch"] = json!("feat/x");
    feat_st["upstream"] = json!({ "name": "origin/feat/x", "ahead": 1, "behind": 0 });
    feat_st["push"] = json!({
        "kind": "remote",
        "remote": "origin",
        "branch": "feat/x",
        "setUpstream": false,
        "allowed": true
    });
    let feat_req = json!({
        "action": "push",
        "project": project,
        "version": 1,
        "remote": "origin",
        "branch": "feat/x"
    });
    let feat_plan = ok_plan(prepare_with(
        root,
        &feat_req,
        &feat_st,
        &feat_st,
        None,
        SyncOps {
            run: unused_run,
            safe: safe_ok,
        },
    ));
    assert_eq!(
        feat_plan.args,
        vec![
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--",
            "origin",
            "refs/heads/feat/x:refs/heads/feat/x",
        ]
    );

    // Non-default branch push with tags still requires confirmed: true.
    let feat_unconfirmed_tags = json!({
        "action": "push",
        "project": project,
        "version": 1,
        "remote": "origin",
        "branch": "feat/x",
        "tags": ["v1.0.0"]
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &feat_unconfirmed_tags,
            &feat_st,
            &feat_st,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        INVALID_REQUEST
    );

    // Behind branch refuses push (no force push).
    let mut behind_st = default_st.clone();
    behind_st["upstream"] = json!({ "name": "origin/main", "ahead": 1, "behind": 1 });
    assert_eq!(
        err_code(prepare_with(
            root,
            &confirmed_tags,
            &behind_st,
            &behind_st,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    // Target change between snapshot and fresh refuses push.
    let mut target_changed = default_st.clone();
    target_changed["push"]["branch"] = json!("release");
    assert_eq!(
        err_code(prepare_with(
            root,
            &confirmed_tags,
            &default_st,
            &target_changed,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    // Flag-injecting, refspec-injecting, duplicate, or extra-field requests are rejected.
    for bad_tag in ["--force", "v1:refs/heads/main", "v1..v2", "SECRET_TAG"] {
        let bad_req = json!({
            "action": "push",
            "project": project,
            "version": 1,
            "confirmed": true,
            "remote": "origin",
            "branch": "main",
            "tags": [bad_tag]
        });
        assert_eq!(
            err_code(prepare_with(
                root,
                &bad_req,
                &default_st,
                &default_st,
                None,
                SyncOps {
                    run: unused_run,
                    safe: safe_ok
                },
            )),
            INVALID_REQUEST,
            "should reject tag {bad_tag}"
        );
    }
    let dup_tags = json!({
        "action": "push",
        "project": project,
        "version": 1,
        "confirmed": true,
        "remote": "origin",
        "branch": "main",
        "tags": ["v1.0.0", "v1.0.0"]
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &dup_tags,
            &default_st,
            &default_st,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        INVALID_REQUEST
    );
    let force_field = json!({
        "action": "push",
        "project": project,
        "version": 1,
        "confirmed": true,
        "remote": "origin",
        "branch": "main",
        "force": true
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &force_field,
            &default_st,
            &default_st,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        INVALID_REQUEST
    );
}

#[test]
fn publish_branch_validates_confirmation_known_remote_and_upstream_absence() {
    let root = fake_root();
    let project = root.to_str().unwrap();
    let mut unpub = base_status();
    unpub["branch"] = json!("feat/pub");
    unpub["upstream"] = Value::Null;
    unpub["push"] = json!({
        "kind": "remote",
        "remote": "origin",
        "branch": "feat/pub",
        "setUpstream": true,
        "allowed": true
    });
    let branches = json!({
        "branches": [],
        "remotes": [
            { "name": "origin", "label": "github.com/acme/app" },
            { "name": "fork", "label": "github.com/me/app" }
        ],
        "omitted": 0
    });
    let cfg = "remote.origin.url\nhttps://github.com/acme/app.git\0remote.fork.url\nhttps://github.com/me/app.git\0";

    // Missing confirmed is invalid_request.
    let unconfirmed = json!({
        "action": "publishBranch",
        "project": project,
        "version": 1,
        "remote": "fork"
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &unconfirmed,
            &unpub,
            &unpub,
            Some(&branches),
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        INVALID_REQUEST
    );

    // Known remote from `branches` publishes with --set-upstream and atomic tags.
    let req = json!({
        "action": "publishBranch",
        "project": project,
        "version": 1,
        "confirmed": true,
        "remote": "fork",
        "tags": ["v2.0.0"]
    });
    let plan = ok_plan(prepare_with(
        root,
        &req,
        &unpub,
        &unpub,
        Some(&branches),
        SyncOps {
            run: |_: &Path, _: &[&str]| Ok(cfg.to_owned()),
            safe: safe_ok,
        },
    ));
    assert_eq!(
        plan.args,
        vec![
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--atomic",
            "--set-upstream",
            "--",
            "fork",
            "refs/heads/feat/pub:refs/heads/feat/pub",
            "refs/tags/v2.0.0",
        ]
    );

    // Unknown remote is operation_restricted.
    assert_eq!(
        err_code(prepare_with(
            root,
            &req,
            &unpub,
            &unpub,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    // Already published in fresh status is operation_restricted.
    let mut fresh_pub = unpub.clone();
    fresh_pub["upstream"] = json!({ "name": "origin/feat/pub", "ahead": 0, "behind": 0 });
    assert_eq!(
        err_code(prepare_with(
            root,
            &req,
            &unpub,
            &fresh_pub,
            Some(&branches),
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );
}

#[test]
fn push_before_pr_handles_publish_ahead_and_blocks_behind_or_detached() {
    let root = fake_root();
    let cfg = "remote.origin.url\nhttps://github.com/acme/app.git\0";

    // Unpublished feature branch -> --set-upstream push without tags.
    let mut unpub = base_status();
    unpub["branch"] = json!("feat/pr");
    unpub["upstream"] = Value::Null;
    unpub["push"] = json!({
        "kind": "remote",
        "remote": "origin",
        "branch": "feat/pr",
        "setUpstream": true,
        "allowed": true
    });
    let pub_plan = ok_plan(push_before_pr_with(
        root,
        &unpub,
        SyncOps {
            run: |_: &Path, _: &[&str]| Ok(cfg.to_owned()),
            safe: safe_ok,
        },
    ));
    assert_eq!(
        pub_plan.args,
        vec![
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--set-upstream",
            "--",
            "origin",
            "refs/heads/feat/pr:refs/heads/feat/pr",
        ]
    );

    // Ahead branch -> plain non-force push.
    let mut ahead = unpub.clone();
    ahead["upstream"] = json!({ "name": "origin/feat/pr", "ahead": 2, "behind": 0 });
    ahead["push"]["setUpstream"] = json!(false);
    let push_plan = ok_plan(push_before_pr_with(
        root,
        &ahead,
        SyncOps {
            run: unused_run,
            safe: safe_ok,
        },
    ));
    assert_eq!(
        push_plan.args,
        vec![
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--",
            "origin",
            "refs/heads/feat/pr:refs/heads/feat/pr",
        ]
    );

    // Behind branch or detached HEAD refuses push_before_pr.
    let mut behind = ahead.clone();
    behind["upstream"] = json!({ "name": "origin/feat/pr", "ahead": 1, "behind": 1 });
    assert_eq!(
        err_code(push_before_pr_with(
            root,
            &behind,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    let mut detached = ahead.clone();
    detached["detached"] = json!(true);
    detached["branch"] = Value::Null;
    assert_eq!(
        err_code(push_before_pr_with(
            root,
            &detached,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );
}

#[test]
fn push_tags_mock_handles_ls_remote_errors_pattern_cap_and_redaction() {
    let root = fake_root();
    let project = root.to_str().unwrap();
    let st = base_status();
    let req = json!({
        "action": "pushTags",
        "project": project,
        "version": 1,
        "remote": "origin",
        "branch": "main"
    });

    // Non-HOST ls-remote failure degrades cleanly to empty tags.
    let degraded = push_tags_with(
        root,
        &req,
        &st,
        None,
        SyncOps {
            run: |_: &Path, args: &[&str]| match args[0] {
                "config" => Ok("remote.origin.url\nhttps://example.com/r.git\0".to_owned()),
                "for-each-ref" if args.last() == Some(&"refs/tags") => {
                    Ok(format!("refs/tags/v1.0.0\0commit\0{OID_A}\0\0\n"))
                }
                "for-each-ref" => Ok("refs/remotes/origin/main\0commit\n".to_owned()),
                "rev-list" => Ok(format!("{OID_A}\n")),
                "ls-remote" => Err("request_failed"),
                _ => panic!("unexpected {args:?}"),
            },
            safe: safe_ok,
        },
    )
    .expect("degraded empty list");
    assert_eq!(degraded, json!({ "tags": [] }));

    // Any ls-remote failure (including HOST from command::run on non-zero exit)
    // degrades cleanly to empty tags, while local config/ref errors still propagate.
    let degraded_host = push_tags_with(
        root,
        &req,
        &st,
        None,
        SyncOps {
            run: |_: &Path, args: &[&str]| match args[0] {
                "config" => Ok("remote.origin.url\nhttps://example.com/r.git\0".to_owned()),
                "for-each-ref" if args.last() == Some(&"refs/tags") => {
                    Ok(format!("refs/tags/v1.0.0\0commit\0{OID_A}\0\0\n"))
                }
                "for-each-ref" => Ok("refs/remotes/origin/main\0commit\n".to_owned()),
                "rev-list" => Ok(format!("{OID_A}\n")),
                "ls-remote" => Err(super::super::HOST),
                _ => panic!("unexpected {args:?}"),
            },
            safe: safe_ok,
        },
    )
    .expect("degraded empty list on ls-remote error");
    assert_eq!(degraded_host, json!({ "tags": [] }));

    let config_err = push_tags_with(
        root,
        &req,
        &st,
        None,
        SyncOps {
            run: |_: &Path, _: &[&str]| Err(super::super::HOST),
            safe: safe_ok,
        },
    );
    assert_eq!(config_err, Err(super::super::HOST));

    // Over 50 tag candidates omits explicit ls-remote patterns and skips unsafe tags.
    let mut many_tags = String::new();
    for i in 0..55 {
        many_tags.push_str(&format!("refs/tags/v1.0.{i}\0commit\0{OID_B}\0\0\n"));
    }
    many_tags.push_str(&format!("refs/tags/SECRET-tag\0commit\0{OID_B}\0\0\n"));
    let seen_ls_args = RefCell::new(Vec::<String>::new());
    let result = push_tags_with(
        root,
        &req,
        &st,
        None,
        SyncOps {
            run: |_: &Path, args: &[&str]| match args[0] {
                "config" => Ok("remote.origin.url\nhttps://example.com/r.git\0".to_owned()),
                "for-each-ref" if args.last() == Some(&"refs/tags") => Ok(many_tags.clone()),
                "for-each-ref" => Ok("refs/remotes/origin/main\0commit\n".to_owned()),
                "rev-list" => Ok(format!("{OID_C}\n{OID_B}\n")),
                "ls-remote" => {
                    *seen_ls_args.borrow_mut() = args.iter().map(|s| (*s).to_owned()).collect();
                    Ok(format!("{OID_B}\trefs/tags/v1.0.0\n"))
                }
                _ => panic!("unexpected {args:?}"),
            },
            safe: safe_ok,
        },
    )
    .expect("over-50 tags");
    assert_eq!(
        *seen_ls_args.borrow(),
        vec!["ls-remote", "--tags", "--", "origin"]
    );
    let returned = result["tags"].as_array().expect("tags array");
    assert_eq!(returned.len(), 54);
    assert!(!returned.iter().any(|t| t["name"] == "v1.0.0"));
    assert!(!returned.iter().any(|t| t["name"] == "SECRET-tag"));
}

#[test]
fn real_repo_fetch_pull_inferred_and_push_tags_atomic_flow() {
    let fixture = TempSyncFixture::new(true);
    let project = fixture.local.to_str().unwrap();

    // 1. Branch pushed without -u: fetch + inferred pull fast-forwards cleanly.
    fixture.git(&fixture.local, &["checkout", "-q", "-b", "feat/no-u"]);
    fs::write(fixture.local.join("feat.txt"), "v1\n").expect("write feat");
    fixture.git(&fixture.local, &["add", "feat.txt"]);
    fixture.git(&fixture.local, &["commit", "-q", "-m", "feat: first"]);
    fixture.git(&fixture.local, &["push", "-q", "origin", "feat/no-u"]);
    let first_oid = fixture
        .git(&fixture.local, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    fixture.git(&fixture.peer, &["fetch", "-q", "origin"]);
    fixture.git(
        &fixture.peer,
        &["checkout", "-q", "-b", "feat/no-u", "origin/feat/no-u"],
    );
    fs::write(fixture.peer.join("peer.txt"), "peer\n").expect("write peer");
    fixture.git(&fixture.peer, &["add", "peer.txt"]);
    fixture.git(&fixture.peer, &["commit", "-q", "-m", "feat: peer"]);
    fixture.git(&fixture.peer, &["push", "-q", "origin", "feat/no-u"]);
    let peer_oid = fixture
        .git(&fixture.peer, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    let run_real = |dir: &Path, args: &[&str]| -> Result<String, &'static str> {
        let out = fixture.git_cmd(dir, args);
        if out.status.success() {
            String::from_utf8(out.stdout).map_err(|_| "request_failed")
        } else {
            Err("request_failed")
        }
    };

    let no_u_status = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "feat/no-u",
        "defaultBranch": "main",
        "oid": first_oid,
        "detached": false,
        "upstream": { "name": "origin/feat/no-u", "ahead": 0, "behind": 1 },
        "remote": { "name": "origin", "provider": null },
        "push": {
            "kind": "remote",
            "remote": "origin",
            "branch": "feat/no-u",
            "setUpstream": false,
            "allowed": true
        },
        "operation": null,
        "conflicts": 0
    });
    let fetch_req = json!({
        "action": "fetch",
        "project": project,
        "version": 1,
        "remote": "origin"
    });
    let fetch_plan = ok_plan(prepare_with(
        &fixture.local,
        &fetch_req,
        &no_u_status,
        &no_u_status,
        None,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    ));
    fixture.run_plan(&fixture.local, &fetch_plan);

    let pull_req = json!({
        "action": "pull",
        "project": project,
        "version": 1,
        "upstream": "origin/feat/no-u"
    });
    let pull_plan = ok_plan(prepare_with(
        &fixture.local,
        &pull_req,
        &no_u_status,
        &no_u_status,
        None,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    ));
    assert_eq!(
        pull_plan.args,
        vec![
            "pull",
            "--ff-only",
            "--no-rebase",
            "--",
            "origin",
            "refs/heads/feat/no-u"
        ]
    );
    fixture.run_plan(&fixture.local, &pull_plan);
    assert_eq!(
        fixture.git(&fixture.local, &["rev-parse", "HEAD"]).trim(),
        peer_oid
    );

    // 2. Unpushed tags detection: skips ls-remote when untagged, detects lightweight + annotated
    // tags newest-commit-first, and excludes tags already on the bare remote.
    fixture.git(&fixture.local, &["checkout", "-q", "main"]);
    fixture.git(&fixture.local, &["tag", "v0.1.0-old"]);
    fs::write(fixture.local.join("a.txt"), "c1\n").expect("write c1");
    fixture.git(&fixture.local, &["add", "a.txt"]);
    fixture.git(&fixture.local, &["commit", "-q", "-m", "First unpushed"]);
    let oid1 = fixture
        .git(&fixture.local, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    let mut main_ahead = base_status();
    main_ahead["oid"] = json!(oid1);
    let ls_remote_calls = RefCell::new(0usize);
    let counted_run = |dir: &Path, args: &[&str]| -> Result<String, &'static str> {
        if args.first() == Some(&"ls-remote") {
            *ls_remote_calls.borrow_mut() += 1;
        }
        run_real(dir, args)
    };
    let tags_req = json!({
        "action": "pushTags",
        "project": project,
        "version": 2,
        "remote": "origin",
        "branch": "main"
    });
    let empty_tags = push_tags_with(
        &fixture.local,
        &tags_req,
        &main_ahead,
        None,
        SyncOps {
            run: &counted_run,
            safe: safe_ok,
        },
    )
    .expect("untagged push_tags");
    assert_eq!(empty_tags, json!({ "tags": [] }));
    assert_eq!(*ls_remote_calls.borrow(), 0);

    fixture.git(&fixture.local, &["tag", "v1.0.0-rc.1+build.2"]);
    fs::write(fixture.local.join("a.txt"), "c2\n").expect("write c2");
    fixture.git(&fixture.local, &["add", "a.txt"]);
    fixture.git(&fixture.local, &["commit", "-q", "-m", "Second unpushed"]);
    let oid2 = fixture
        .git(&fixture.local, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    fixture.git(&fixture.local, &["tag", "v1.0.0-light"]);
    fixture.git(
        &fixture.local,
        &["tag", "-a", "v1.0.0-ann", "-m", "Release v1.0.0"],
    );
    main_ahead["oid"] = json!(oid2);

    let detected = push_tags_with(
        &fixture.local,
        &tags_req,
        &main_ahead,
        None,
        SyncOps {
            run: &counted_run,
            safe: safe_ok,
        },
    )
    .expect("detected tags");
    assert_eq!(*ls_remote_calls.borrow(), 1);
    let items = detected["tags"].as_array().expect("tags array");
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["oid"], oid2);
    assert_eq!(items[1]["oid"], oid2);
    assert_eq!(
        items[2],
        json!({ "name": "v1.0.0-rc.1+build.2", "oid": oid1, "annotated": false })
    );
    assert!(
        items
            .iter()
            .any(|t| t["name"] == "v1.0.0-light" && t["annotated"] == false)
    );
    assert!(
        items
            .iter()
            .any(|t| t["name"] == "v1.0.0-ann" && t["annotated"] == true)
    );

    // 3. Branch-only push with push.followTags=true must NOT push annotated tags.
    fixture.git(&fixture.local, &["config", "push.followTags", "true"]);
    let branch_only_req = json!({
        "action": "push",
        "project": project,
        "version": 2,
        "confirmed": true,
        "remote": "origin",
        "branch": "main"
    });
    let branch_only_plan = ok_plan(prepare_with(
        &fixture.local,
        &branch_only_req,
        &main_ahead,
        &main_ahead,
        None,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    ));
    fixture.run_plan(&fixture.local, &branch_only_plan);
    let refs_after_branch = fixture.bare_refs();
    assert_eq!(refs_after_branch.get("refs/heads/main"), Some(&oid2));
    assert!(!refs_after_branch.contains_key("refs/tags/v1.0.0-ann"));
    assert!(!refs_after_branch.contains_key("refs/tags/v1.0.0-light"));

    // 4. Atomic push with selected tag publishes only the selected tag.
    let selected_tag_req = json!({
        "action": "push",
        "project": project,
        "version": 2,
        "confirmed": true,
        "remote": "origin",
        "branch": "main",
        "tags": ["v1.0.0-light"]
    });
    let selected_plan = ok_plan(prepare_with(
        &fixture.local,
        &selected_tag_req,
        &main_ahead,
        &main_ahead,
        None,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    ));
    fixture.run_plan(&fixture.local, &selected_plan);
    let refs_after_tag = fixture.bare_refs();
    assert_eq!(refs_after_tag.get("refs/tags/v1.0.0-light"), Some(&oid2));
    assert!(!refs_after_tag.contains_key("refs/tags/v1.0.0-ann"));

    // 5. New publish branch detects only new-commit tags, publishes atomically with --set-upstream.
    fixture.git(&fixture.local, &["checkout", "-q", "-b", "release/v2"]);
    fs::write(fixture.local.join("rel.txt"), "v2\n").expect("write rel");
    fixture.git(&fixture.local, &["add", "rel.txt"]);
    fixture.git(&fixture.local, &["commit", "-q", "-m", "Prepare v2"]);
    let rel_oid = fixture
        .git(&fixture.local, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    fixture.git(&fixture.local, &["tag", "v2.0.0-light"]);

    let rel_status = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "release/v2",
        "defaultBranch": "main",
        "oid": rel_oid,
        "detached": false,
        "upstream": null,
        "remote": { "name": "origin", "provider": null },
        "push": {
            "kind": "remote",
            "remote": "origin",
            "branch": "release/v2",
            "setUpstream": true,
            "allowed": true
        },
        "operation": null,
        "conflicts": 0
    });
    let rel_tags_req = json!({
        "action": "pushTags",
        "project": project,
        "version": 3,
        "remote": "origin"
    });
    let rel_tags = push_tags_with(
        &fixture.local,
        &rel_tags_req,
        &rel_status,
        None,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    )
    .expect("new branch push_tags");
    assert_eq!(
        rel_tags,
        json!({ "tags": [{ "name": "v2.0.0-light", "oid": rel_oid, "annotated": false }] })
    );

    let pub_req = json!({
        "action": "publishBranch",
        "project": project,
        "version": 3,
        "confirmed": true,
        "remote": "origin",
        "tags": ["v2.0.0-light"]
    });
    let pub_plan = ok_plan(prepare_with(
        &fixture.local,
        &pub_req,
        &rel_status,
        &rel_status,
        None,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    ));
    fixture.run_plan(&fixture.local, &pub_plan);
    let refs_after_pub = fixture.bare_refs();
    assert_eq!(refs_after_pub.get("refs/heads/release/v2"), Some(&rel_oid));
    assert_eq!(refs_after_pub.get("refs/tags/v2.0.0-light"), Some(&rel_oid));
    assert_eq!(
        fixture
            .git(
                &fixture.local,
                &["config", "--get", "branch.release/v2.remote"]
            )
            .trim(),
        "origin"
    );

    // 6. push_before_pr publishes a brand-new branch cleanly against the bare remote.
    fixture.git(&fixture.local, &["checkout", "-q", "-b", "feat/pr-real"]);
    fs::write(fixture.local.join("pr.txt"), "pr\n").expect("write pr");
    fixture.git(&fixture.local, &["add", "pr.txt"]);
    fixture.git(&fixture.local, &["commit", "-q", "-m", "PR commit"]);
    let pr_oid = fixture
        .git(&fixture.local, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let pr_status = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "feat/pr-real",
        "defaultBranch": "main",
        "oid": pr_oid,
        "detached": false,
        "upstream": null,
        "remote": { "name": "origin", "provider": "github" },
        "push": {
            "kind": "remote",
            "remote": "origin",
            "branch": "feat/pr-real",
            "setUpstream": true,
            "allowed": true
        },
        "operation": null,
        "conflicts": 0
    });
    let pr_plan = ok_plan(push_before_pr_with(
        &fixture.local,
        &pr_status,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    ));
    fixture.run_plan(&fixture.local, &pr_plan);
    assert_eq!(
        fixture.bare_refs().get("refs/heads/feat/pr-real"),
        Some(&pr_oid)
    );
}

#[test]
fn real_repo_empty_remote_detects_initial_commit_tag() {
    let fixture = TempSyncFixture::new(false);
    let project = fixture.local.to_str().unwrap();
    let head_oid = fixture
        .git(&fixture.local, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    fixture.git(&fixture.local, &["tag", "v0.0.1"]);

    let status = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "defaultBranch": null,
        "oid": head_oid,
        "detached": false,
        "upstream": null,
        "remote": { "name": "origin", "provider": null },
        "push": {
            "kind": "remote",
            "remote": "origin",
            "branch": "main",
            "setUpstream": true,
            "allowed": true
        },
        "operation": null,
        "conflicts": 0
    });
    let req = json!({
        "action": "pushTags",
        "project": project,
        "version": 1,
        "remote": "origin"
    });
    let run_real = |dir: &Path, args: &[&str]| -> Result<String, &'static str> {
        let out = fixture.git_cmd(dir, args);
        if out.status.success() {
            String::from_utf8(out.stdout).map_err(|_| "request_failed")
        } else {
            Err("request_failed")
        }
    };
    let found = push_tags_with(
        &fixture.local,
        &req,
        &status,
        None,
        SyncOps {
            run: &run_real,
            safe: safe_ok,
        },
    )
    .expect("empty remote push_tags");
    assert_eq!(
        found,
        json!({ "tags": [{ "name": "v0.0.1", "oid": head_oid, "annotated": false }] })
    );
}

#[test]
fn tag_validation_and_edge_cases_match_shared_policy() {
    for good in ["v1.0.0", "v0.0.10+23", "release/v1.2.3-rc.1", "2026.12.01"] {
        assert!(is_valid_tag_name(good), "expected valid tag: {good}");
    }
    for bad in [
        "",
        "-v1.0.0",
        "--delete",
        "v1:refs/heads/main",
        "v1..v2",
        "v1@{0}",
        "v1 with space",
        "v1\nline",
        "release/.hidden",
        "release/v1.lock",
        "/leading",
        "trailing/",
        "trailing.",
        "@",
        "HEAD",
    ] {
        assert!(!is_valid_tag_name(bad), "expected invalid tag: {bad}");
    }
    assert!(is_valid_tag_name(&"a".repeat(250)));
    assert!(!is_valid_tag_name(&"a".repeat(251)));

    let root = fake_root();
    let project = root.to_str().unwrap();

    // Fetch target falls back from remote -> push.remote -> upstream prefix.
    let mut from_upstream = base_status();
    from_upstream["remote"] = Value::Null;
    from_upstream["push"] = json!({ "kind": "unknownRemote" });
    from_upstream["upstream"] = json!({ "name": "upstream/main", "ahead": 0, "behind": 1 });
    let fetch_up = json!({
        "action": "fetch",
        "project": project,
        "version": 1,
        "remote": "upstream"
    });
    assert_eq!(
        ok_plan(prepare_with(
            root,
            &fetch_up,
            &from_upstream,
            &from_upstream,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        ))
        .args,
        vec!["fetch", "--prune"]
    );

    // Push with setUpstream: true includes --set-upstream; fresh defaultBranch drift blocks.
    let mut set_up = base_status();
    set_up["branch"] = json!("feat/new");
    set_up["defaultBranch"] = json!("main");
    set_up["upstream"] = Value::Null;
    set_up["push"] = json!({
        "kind": "remote",
        "remote": "origin",
        "branch": "feat/new",
        "setUpstream": true,
        "allowed": true
    });
    let push_new = json!({
        "action": "push",
        "project": project,
        "version": 1,
        "remote": "origin",
        "branch": "feat/new"
    });
    assert_eq!(
        ok_plan(prepare_with(
            root,
            &push_new,
            &set_up,
            &set_up,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        ))
        .args,
        vec![
            "push",
            "--porcelain",
            "--no-follow-tags",
            "--set-upstream",
            "--",
            "origin",
            "refs/heads/feat/new:refs/heads/feat/new",
        ]
    );
    let mut fresh_default_drift = set_up.clone();
    fresh_default_drift["defaultBranch"] = json!("feat/new");
    assert_eq!(
        err_code(prepare_with(
            root,
            &push_new,
            &set_up,
            &fresh_default_drift,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );

    // pushTags rejects unknown remotes and returns empty for detached/unborn without running git.
    let st = base_status();
    let unknown_remote = json!({
        "action": "pushTags",
        "project": project,
        "version": 1,
        "remote": "other"
    });
    assert_eq!(
        err_code(push_tags_with(
            root,
            &unknown_remote,
            &st,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );
    let mut detached = base_status();
    detached["detached"] = json!(true);
    detached["branch"] = Value::Null;
    let known_req = json!({
        "action": "pushTags",
        "project": project,
        "version": 1,
        "remote": "origin"
    });
    assert_eq!(
        push_tags_with(
            root,
            &known_req,
            &detached,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        ),
        Ok(json!({ "tags": [] }))
    );

    // publishBranch refuses when live git config no longer contains the remote URL.
    let mut unpub = base_status();
    unpub["branch"] = json!("feat/gone-remote");
    unpub["upstream"] = Value::Null;
    let pub_req = json!({
        "action": "publishBranch",
        "project": project,
        "version": 1,
        "confirmed": true,
        "remote": "origin"
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &pub_req,
            &unpub,
            &unpub,
            None,
            SyncOps {
                run: |_: &Path, _: &[&str]| Ok(String::new()),
                safe: safe_ok
            },
        )),
        OPERATION_RESTRICTED
    );
}

#[test]
fn push_tags_allows_subfolder_workspace_status_while_writes_delegate() {
    let root = fake_root();
    let project = root.to_str().unwrap();
    let mut sub_status = base_status();
    sub_status["workspacePrefix"] = json!("packages/app");
    sub_status["detached"] = json!(true);
    sub_status["branch"] = Value::Null;

    let tags_req = json!({
        "action": "pushTags",
        "project": project,
        "version": 1,
        "remote": "origin"
    });
    assert_eq!(
        push_tags_with(
            root,
            &tags_req,
            &sub_status,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        ),
        Ok(json!({ "tags": [] }))
    );

    let mut sub_write_status = base_status();
    sub_write_status["workspacePrefix"] = json!("packages/app");
    let fetch_req = json!({
        "action": "fetch",
        "project": project,
        "version": 1,
        "remote": "origin"
    });
    assert_eq!(
        err_code(prepare_with(
            root,
            &fetch_req,
            &sub_write_status,
            &sub_write_status,
            None,
            SyncOps {
                run: unused_run,
                safe: safe_ok
            },
        )),
        "needs_host"
    );
}
