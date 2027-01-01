//! Exercise the same versioned request boundary as the local broker.

use super::*;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Fixture {
    git: Git,
    root: PathBuf,
    profile: PathBuf,
    version: u32,
    token: u32,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn empty() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("selected files");
        let profile = dir.path().join("profile");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(profile.join("state")).unwrap();
        let projects = json!({"version":1,"projects":[
            {"path":root,"name":"test","addedAt":1,"lastOpenedAt":1}
        ]});
        fs::write(profile.join("state/projects.json"), projects.to_string()).unwrap();
        Self {
            git: Git::new(|_, _| {}),
            _dir: dir,
            root,
            profile,
            token: 0,
            version: 0,
        }
    }

    fn init() -> Self {
        let repo = Self::empty();
        repo.git(&["init", "-q", "-b", "main"]);
        repo.configure();
        repo
    }

    fn configure(&self) {
        for (k, v) in [
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
            ("user.name", "Fixture"),
            ("user.email", "fixture@example.invalid"),
            ("core.autocrlf", "false"),
            ("core.hooksPath", ".git/hooks"),
        ] {
            self.git(&["config", k, v]);
        }
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "fixture git {args:?} failed with {:?}",
            out.status.code()
        );
        String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn send(&mut self, mut data: Value) -> Result<Value, &'static str> {
        self.token += 1;
        data["project"] = json!(self.root);
        if data["action"] == "status" {
            self.version = self.token;
        } else if data.get("version").is_none() {
            data["version"] = json!(self.version);
        }
        self.git
            .handle(&self.profile, &self.root, 2, self.token, &data)
    }

    fn status(&mut self) -> Value {
        self.send(json!({"action":"status"}))
            .expect("native status")
    }

    fn done(&mut self, data: Value) {
        let action = data["action"].clone();
        assert_eq!(self.send(data), Ok(json!({"kind":"done"})), "{action}");
    }
}

#[test]
fn discard_rechecks_selected_content_even_when_line_counts_match() {
    let mut repo = Fixture::init();
    repo.write("color", "red\n");
    repo.git(&["add", "color"]);
    repo.git(&["commit", "-qm", "base"]);
    let discard = json!({"action":"discard","confirmed":true,
        "entries":[{"path":"color","status":"modified"}]});
    repo.write("color", "blue\n");
    let reviewed = repo.status();
    repo.write("color", "pink\n");
    assert_eq!(repo.send(discard.clone()), Err(RESTRICTED));
    assert_eq!(fs::read(repo.root.join("color")).unwrap(), b"pink\n");
    assert_eq!(repo.status()["files"], reviewed["files"]);
    repo.write("unrelated", "preserve\n");
    repo.done(discard);
    assert_eq!(fs::read(repo.root.join("color")).unwrap(), b"red\n");
    assert_eq!(
        fs::read(repo.root.join("unrelated")).unwrap(),
        b"preserve\n"
    );
}

#[test]
fn discard_protects_untracked_bytes_and_staged_content_independently() {
    let mut repo = Fixture::init();
    let discard = json!({"action":"discard","confirmed":true,"paths":["note"]});
    repo.write("note", "first\0");
    repo.status();
    repo.write("note", "other\0");
    assert_eq!(repo.send(discard.clone()), Err(RESTRICTED));
    assert_eq!(fs::read(repo.root.join("note")).unwrap(), b"other\0");

    repo.write("note", "first\n");
    repo.git(&["add", "note"]);
    repo.write("note", "worktree\n");
    repo.status();
    repo.write("note", "other\n");
    repo.git(&["add", "note"]);
    repo.write("note", "worktree\n");
    assert_eq!(repo.send(discard), Err(RESTRICTED));
    assert_eq!(repo.git(&["show", ":note"]), "other");
    assert_eq!(fs::read(repo.root.join("note")).unwrap(), b"worktree\n");
}

#[test]
fn discard_refuses_unverified_large_files_without_blocking_other_changes() {
    let mut repo = Fixture::init();
    let large = repo.root.join("large.bin");
    let size = 20 * 1024 * 1024 + 1;
    fs::File::create(&large).unwrap().set_len(size).unwrap();
    repo.write("small", "ok\n");
    assert_eq!(repo.status()["files"].as_array().unwrap().len(), 2);
    assert_eq!(
        repo.send(json!({"action":"discard","confirmed":true,"paths":["small","large.bin"]})),
        Err("discard_unverified")
    );
    assert_eq!(fs::metadata(&large).unwrap().len(), size);
    assert_eq!(fs::read(repo.root.join("small")).unwrap(), b"ok\n");
    repo.status();
    repo.done(json!({"action":"discard","confirmed":true,"paths":["small"]}));
    assert!(!repo.root.join("small").exists());
    assert_eq!(fs::metadata(&large).unwrap().len(), size);
}

#[test]
fn discard_deletion_keeps_the_unselected_replacement() {
    let mut repo = Fixture::init();
    repo.write("note", "first\n");
    repo.git(&["add", "note"]);
    repo.git(&["commit", "-qm", "base"]);
    repo.git(&["rm", "-q", "note"]);
    repo.write("note", "other\n");
    assert_eq!(repo.status()["files"].as_array().unwrap().len(), 2);
    repo.done(json!({"action":"discard","confirmed":true,
        "entries":[{"path":"note","status":"deleted"}]}));
    assert_eq!(repo.git(&["show", ":note"]), "first");
    assert_eq!(fs::read(repo.root.join("note")).unwrap(), b"other\n");
}

#[test]
fn init_and_first_commit_keep_unselected_entries_staged() {
    let mut repo = Fixture::empty();
    assert_eq!(repo.status()["kind"], "empty");
    repo.done(json!({"action":"init"}));
    repo.configure();
    repo.write("chosen.txt", "first\n");
    repo.write("later.txt", "later\n");
    repo.git(&["add", "later.txt"]);
    assert!(repo.status()["oid"].is_null());
    repo.done(json!({"action":"commit","message":"first","paths":["chosen.txt"]}));
    assert_eq!(repo.git(&["ls-tree", "--name-only", "HEAD"]), "chosen.txt");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "later.txt");
}

#[test]
fn file_to_directory_and_back_do_not_capture_other_staged_entries() {
    let mut repo = Fixture::init();
    repo.write("slot", "old\n");
    repo.git(&["add", "slot"]);
    repo.git(&["commit", "-qm", "first"]);
    repo.git(&["rm", "-q", "slot"]);
    repo.write("slot/new", "replacement\n");
    repo.write("slot/unrelated", "staged\n");
    repo.git(&["add", "slot/unrelated"]);
    repo.status();
    repo.done(json!({"action":"commit","message":"replace","paths":["slot","slot/new"]}));
    assert_eq!(
        repo.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "slot/new"
    );
    assert_eq!(repo.git(&["show", "HEAD:slot/new"]), "replacement");
    assert_eq!(
        repo.git(&["diff", "--cached", "--name-only"]),
        "slot/unrelated"
    );
    repo.git(&["rm", "-q", "-f", "slot/unrelated", "slot/new"]);
    repo.write("slot", "file again\n");
    repo.write("later", "unrelated\n");
    repo.git(&["add", "later"]);
    repo.status();
    repo.done(json!({"action":"commit","message":"reverse","paths":["slot","slot/new"]}));
    assert_eq!(repo.git(&["ls-tree", "-r", "--name-only", "HEAD"]), "slot");
    assert_eq!(repo.git(&["show", "HEAD:slot"]), "file again");
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "later");
}

#[test]
fn recased_rename_preserves_executable_mode_and_amends_only_the_selection() {
    let mut repo = Fixture::init();
    repo.write("Tool.sh", "#!/bin/sh\nexit 0\n");
    repo.git(&["add", "--chmod=+x", "Tool.sh"]);
    repo.git(&["commit", "-qm", "original"]);
    repo.git(&["mv", "Tool.sh", "intermediate"]);
    repo.git(&["mv", "intermediate", "tool.sh"]);
    repo.git(&["update-index", "--chmod=+x", "tool.sh"]);
    repo.write("held", "held\n");
    repo.git(&["add", "held"]);
    let old = repo.status();
    assert!(
        old["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "tool.sh" && f["oldPath"] == "Tool.sh")
    );
    repo.done(json!({"action":"amend","expectedHead":old["oid"],"message":"new spelling","paths":["tool.sh"]}));
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "new spelling");
    assert_eq!(repo.git(&["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(repo.git(&["ls-tree", "--name-only", "HEAD"]), "tool.sh");
    assert!(
        repo.git(&["ls-tree", "HEAD", "tool.sh"])
            .starts_with("100755 ")
    );
    assert_eq!(repo.git(&["diff", "--cached", "--name-only"]), "held");
}

#[test]
fn only_a_matching_cancel_can_interrupt_an_open_read() {
    let graph = json!({"action":"graph","project":"p","version":9,"skip":15,"requestId":"a","handle":"nested"});
    let cancel =
        json!({"action":"cancelGraph","project":"p","version":9,"requestId":"a","handle":"nested"});
    assert!(Cancellation::matches(&graph, &cancel));
    for (key, value) in [
        ("handle", Value::Null),
        ("version", json!(8)),
        ("project", json!("q")),
        ("requestId", json!("b")),
        ("extra", json!(true)),
    ] {
        let mut invalid = cancel.clone();
        invalid[key] = value;
        assert!(!Cancellation::matches(&graph, &invalid));
    }
    let gate = Cancellation::default();
    let result = gate
        .run(&graph, || {
            assert!(gate.cancel());
            assert!(command::cancelled());
            Err(FAILED)
        })
        .unwrap();
    assert_eq!(result["cancelled"], true);
    assert_eq!(result["nextSkip"], 15);
    assert!(!command::cancelled());
    let scan = json!({"action":"deepScanRepositories","version":3,"project":"p","scanId":"scan"});
    assert!(Cancellation::matches(
        &scan,
        &json!({"action":"cancelDeepScan","version":3,"project":"p","scanId":"scan"})
    ));
    assert!(!Cancellation::matches(
        &scan,
        &json!({"action":"cancelDeepScan","version":3,"project":"p","scanId":"other"})
    ));
    let gate = Cancellation::default();
    gate.run(&scan, || {
        assert!(command::finish_read());
        assert!(!gate.cancel());
        Ok(Value::Null)
    })
    .unwrap();
}

#[test]
fn switch_reports_overwrites_without_losing_local_edits() {
    let mut repo = Fixture::init();
    repo.write("local.txt", "first\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "base"]);
    repo.git(&["switch", "-qc", "topic"]);
    repo.write("local.txt", "second\n");
    repo.git(&["commit", "-qam", "topic"]);
    repo.git(&["switch", "-q", "main"]);
    repo.write("local.txt", "held\n");
    repo.status();
    repo.send(json!({"action":"branches"})).unwrap();
    assert_eq!(
        repo.send(json!({"action":"switch","branch":"topic"}))
            .unwrap(),
        json!({"kind":"dirtyConflict","files":["local.txt"],"mentionsUntracked":false})
    );
    assert_eq!(repo.git(&["branch", "--show-current"]), "main");
    assert_eq!(
        fs::read_to_string(repo.root.join("local.txt")).unwrap(),
        "held\n"
    );
    let status = repo.status();
    repo.done(json!({"action":"createBranch","branch":"carried","from":status["oid"]}));
    assert_eq!(repo.git(&["branch", "--show-current"]), "carried");
    assert_eq!(
        fs::read_to_string(repo.root.join("local.txt")).unwrap(),
        "held\n"
    );
}

#[test]
fn resume_a_batch_after_manually_committing_a_resolved_conflict() {
    let mut repo = Fixture::init();
    repo.write("story", "base\n");
    repo.git(&["add", "story"]);
    repo.git(&["commit", "-qm", "base"]);
    repo.git(&["switch", "-qc", "topic"]);
    repo.write("story", "topic\n");
    repo.git(&["commit", "-qam", "edit"]);
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.write("next", "applied\n");
    repo.git(&["add", "next"]);
    repo.git(&["commit", "-qm", "next"]);
    let next = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["switch", "-q", "main"]);
    repo.write("story", "local\n");
    repo.git(&["commit", "-qam", "local"]);
    let old = repo.status();
    let pick = json!({"action":"cherryPick","oids":[next,first]});
    repo.done(pick.clone());
    let stopped = repo.status();
    assert_eq!(stopped["operation"], "cherry-pick");
    assert_eq!(stopped["conflicts"], 1);
    repo.done(json!({"action":"abortOperation","kind":"cherry-pick"}));
    assert_eq!(repo.status()["oid"], old["oid"]);
    assert_eq!(repo.git(&["show", "HEAD:story"]), "local");
    repo.done(pick);
    repo.write("story", "resolved\n");
    repo.git(&["add", "story"]);
    repo.git(&["commit", "-qm", "resolved"]);
    let pending = repo.status();
    assert_eq!(pending["operation"], "cherry-pick");
    assert_eq!(pending["conflicts"], 0);
    repo.done(json!({"action":"continueOperation","kind":"cherry-pick"}));
    assert_eq!(repo.status()["operation"], Value::Null);
    assert_eq!(repo.git(&["show", "HEAD:story"]), "resolved");
    assert_eq!(repo.git(&["show", "HEAD:next"]), "applied");
}

#[test]
fn fetch_incoming_pull_push_and_publish_use_a_local_bare_remote() {
    let mut repo = Fixture::init();
    let bare = repo._dir.path().join("upstream.git");
    let remote = bare.to_str().unwrap();
    repo.git(&["init", "--bare", "-q", "-b", "main", remote]);
    repo.git(&["remote", "add", "origin", remote]);
    repo.write("story", "one\n");
    repo.git(&["add", "story"]);
    repo.git(&["commit", "-qm", "start"]);
    repo.git(&["push", "-qu", "origin", "main"]);

    let peer = Fixture::init();
    peer.git(&["remote", "add", "origin", remote]);
    peer.git(&["pull", "-q", "--ff-only", "origin", "main"]);
    peer.write("story", "two\n");
    peer.git(&["commit", "-qam", "updated elsewhere"]);
    peer.git(&["push", "-q", "origin", "main"]);

    repo.status();
    repo.done(json!({"action":"fetch","remote":"origin"}));
    assert_eq!(repo.status()["upstream"]["behind"], 1);
    let incoming = repo
        .send(json!({"action":"incoming","from":"upstream"}))
        .unwrap();
    assert_eq!(incoming["commits"][0]["subject"], "updated elsewhere");
    repo.done(json!({"action":"pull","upstream":"origin/main"}));
    assert_eq!(repo.git(&["show", "HEAD:story"]), "two");

    repo.write("story", "three\n");
    repo.git(&["commit", "-qam", "local"]);
    let head = repo.status()["oid"].clone();
    repo.done(json!({"action":"createTag","name":"test-v1","oid":head,"message":"release"}));
    repo.status();
    let tags = repo
        .send(json!({"action":"pushTags","remote":"origin","branch":"main"}))
        .unwrap();
    assert_eq!(tags["tags"][0]["name"], "test-v1");
    assert_eq!(tags["tags"][0]["annotated"], true);
    let mut push = json!({"action":"push","branch":"main","remote":"origin","tags":["test-v1"]});
    assert_eq!(repo.send(push.clone()), Err(INVALID));
    push["confirmed"] = json!(true);
    repo.done(push);
    assert_eq!(repo.git(&["-C", remote, "rev-parse", "main"]), head);
    assert_eq!(repo.git(&["-C", remote, "rev-parse", "test-v1^{}"]), head);
    repo.status();
    repo.done(json!({"action":"createBranch","from":head,"branch":"publish-me"}));
    repo.status();
    repo.send(json!({"action":"branches"})).unwrap();
    repo.done(json!({"action":"publishBranch","remote":"origin","confirmed":true}));
    assert_eq!(repo.git(&["-C", remote, "rev-parse", "publish-me"]), head);
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "origin/publish-me"
    );
}

#[test]
fn commit_message_validates_sanitizes_and_reports_unavailable_without_agents() {
    let mut repo = Fixture::init();
    fs::write(
        repo.profile.join("settings.json"),
        json!({ "disabledAgents": crate::desktop::agents::catalog::HARNESS_ORDER }).to_string(),
    )
    .unwrap();
    repo.write("story", "first\n");
    repo.git(&["add", "story"]);
    repo.git(&["commit", "-qm", "start"]);
    repo.write("story", "changed\npassword=fixture-only-value\n");
    repo.write("other", "outside the selection\n");
    let status = repo.status();
    assert_eq!(
        repo.send(json!({"action":"commitMessage","paths":["../elsewhere"]})),
        Err(INVALID)
    );
    let mut context = drafts::context(
        &repo.root,
        &status,
        &json!({"action":"commitMessage","project":repo.root,"version":repo.version,"paths":["story"]}),
    )
    .expect("commit message context");
    drafts::sanitize(&mut context);
    assert_eq!(context["files"][0]["path"], "story");
    assert!(context["diff"].as_str().unwrap().contains("+changed"));
    assert!(!context.to_string().contains("outside the selection"));
    assert!(!context.to_string().contains("fixture-only-value"));
    assert_eq!(
        repo.send(json!({"action":"commitMessage","paths":["story"]})),
        Err("agent_unavailable")
    );
    assert_eq!(
        repo.send(json!({"action":"pr"})).unwrap()["kind"],
        "unsupported"
    );
    assert_eq!(
        repo.send(json!({"action":"searchReferences","query":"test"}))
            .unwrap()["items"],
        json!([])
    );
    assert_eq!(
        repo.send(
            json!({"action":"searchReferences","query":"test","owner":"other","repo":"outside"})
        ),
        Err(RESTRICTED)
    );
}

#[test]
fn pull_request_draft_uses_the_checked_out_branch_and_requested_base() {
    let mut repo = Fixture::init();
    fs::write(
        repo.profile.join("settings.json"),
        json!({ "disabledAgents": crate::desktop::agents::catalog::HARNESS_ORDER }).to_string(),
    )
    .unwrap();
    repo.git(&["commit", "--allow-empty", "-qm", "base commit"]);
    repo.git(&["switch", "-qc", "topic"]);
    repo.write("story", "one line\n");
    repo.git(&["add", "story"]);
    repo.git(&["commit", "-qm", "write story"]);
    let status = repo.status();
    let context = drafts::context(
        &repo.root,
        &status,
        &json!({"action":"prDraft","project":repo.root,"version":repo.version,"base":"main"}),
    )
    .expect("pr draft context");
    assert_eq!(context["branch"], "topic");
    assert_eq!(context["base"], "main");
    assert_eq!(
        context["commits"],
        json!([{"subject":"write story","body":""}])
    );
    assert_eq!(context["files"][0]["path"], "story");
    assert_eq!(context["files"][0]["insertions"], 1);
    assert_eq!(
        repo.send(json!({"action":"prDraft","base":"main"})),
        Err("agent_unavailable")
    );
    assert_eq!(
        repo.send(json!({"action":"prDraft","base":"--all"})),
        Err(INVALID)
    );
}

#[test]
fn discussion_writes_recheck_the_repository_before_contacting_the_forge() {
    let mut repo = Fixture::init();
    repo.git(&["commit", "--allow-empty", "-qm", "base"]);
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/example/first.git",
    ]);
    repo.status();
    let before = &repo.git.view.as_ref().unwrap().main;
    before.verify_discussion_target().unwrap();
    repo.git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/example/second.git",
    ]);
    assert_eq!(before.verify_discussion_target(), Err(RESTRICTED));
    let url = "https://github.com/example/first/pull/1";
    assert_eq!(
        repo.send(json!({"action":"replyPrDiscussion","url":url,"threadId":"thread","body":"ok"})),
        Err(RESTRICTED)
    );
    repo.status();
    repo.git(&["switch", "-qc", "other"]);
    assert_eq!(
        repo.git
            .view
            .as_ref()
            .unwrap()
            .main
            .verify_discussion_target(),
        Err(RESTRICTED)
    );
    assert_eq!(
        repo.send(json!({"action":"resolvePrDiscussion","url":"https://github.com/example/second/pull/1","threadId":"thread","resolved":true})),
        Err(RESTRICTED)
    );
}

#[test]
fn changing_only_the_push_url_cannot_redirect_a_confirmed_write() {
    let mut repo = Fixture::init();
    let original = repo._dir.path().join("original.git");
    let other = repo._dir.path().join("other.git");
    for bare in [&original, &other] {
        repo.git(&["init", "--bare", "-q", "-b", "main", bare.to_str().unwrap()]);
    }
    repo.git(&["remote", "add", "origin", original.to_str().unwrap()]);
    repo.git(&["commit", "--allow-empty", "-qm", "base"]);
    repo.git(&["push", "-qu", "origin", "main"]);
    repo.git(&["commit", "--allow-empty", "-qm", "private changes"]);
    let displayed = repo.status();
    assert_eq!(displayed["push"]["remote"], "origin");
    repo.git(&[
        "remote",
        "set-url",
        "--push",
        "origin",
        other.to_str().unwrap(),
    ]);
    assert_eq!(
        repo.send(json!({"action":"push","branch":"main","remote":"origin","confirmed":true})),
        Err(RESTRICTED)
    );
    assert_eq!(
        repo.git(&["-C", other.to_str().unwrap(), "for-each-ref", "refs/heads"]),
        ""
    );
    assert_eq!(
        repo.git(&["-C", original.to_str().unwrap(), "log", "-1", "--format=%s"]),
        "base"
    );
}

#[test]
fn subfolder_workspace_supports_reads_encoding_and_writes() {
    let repo = Fixture::init();
    repo.write("packages/app/main.txt", "before\n");
    repo.write("shared/note.txt", "shared-before\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "initial commit"]);
    repo.write("packages/app/main.txt", "after\n");

    let sub_root = repo.root.join("packages").join("app");
    let mut git = Git::new(|_, _| {});
    let mut token = 0u32;
    let mut send = |mut data: Value, version: Option<u32>| -> Result<Value, &'static str> {
        token += 1;
        data["project"] = json!(sub_root);
        if let Some(v) = version {
            data["version"] = json!(v);
        }
        git.handle(&repo.profile, &sub_root, 7, token, &data)
    };

    let status = send(json!({"action":"status"}), None).expect("subfolder status");
    let ver = 1u32;
    assert_eq!(status["kind"], "repo");
    assert_eq!(status["workspacePrefix"], "packages/app");
    let head_oid = status["oid"].as_str().unwrap().to_owned();

    let diff = send(
        json!({"action":"diff","path":"packages/app/main.txt","oid":null}),
        Some(ver),
    )
    .expect("subfolder diff");
    assert_eq!(diff["kind"], "text");

    assert_eq!(
        send(
            json!({"action":"setEncoding","path":"packages/app/main.txt","encoding":"utf-8","oid":null}),
            Some(ver)
        ),
        Ok(json!({"kind":"done"}))
    );

    let details = send(json!({"action":"details","oid":head_oid}), Some(ver))
        .expect("subfolder commit details");
    assert_eq!(details["subject"], "initial commit");

    let graph =
        send(json!({"action":"graph","limit":10,"skip":0}), Some(ver)).expect("subfolder graph");
    assert_eq!(graph["commits"].as_array().unwrap().len(), 1);

    let branches = send(json!({"action":"branches"}), Some(ver)).expect("subfolder branches");
    assert_eq!(branches["branches"][0]["name"], "main");

    let stashes = send(json!({"action":"stashes"}), Some(ver)).expect("subfolder stashes");
    assert_eq!(stashes["entries"], json!([]));

    // Subfolder writes commit natively against the repository root.
    assert_eq!(
        send(
            json!({"action":"commit","message":"sub write","paths":["packages/app/main.txt"]}),
            Some(ver)
        ),
        Ok(json!({"kind":"done"}))
    );
    assert_eq!(repo.git(&["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(repo.git(&["show", "HEAD:packages/app/main.txt"]), "after");
}

#[test]
fn workspace_switch_handles_existing_branch_noop_and_creation() {
    let mut repo = Fixture::init();
    repo.write("story", "first\n");
    repo.git(&["add", "story"]);
    repo.git(&["commit", "-qm", "start"]);

    // Creating an already-existing branch reports `exists` without failing the transport.
    let exists = repo
        .git
        .handle(
            &repo.profile,
            &repo.root,
            9,
            1,
            &json!({"action":"workspaceSwitch","project":repo.root,"branch":"main","create":true}),
        )
        .expect("workspaceSwitch existing");
    assert_eq!(
        exists,
        json!({"ok":false,"kind":"exists","suggestWorktree":false})
    );

    // Switching to the already-current branch succeeds as a clean no-op.
    let noop = repo
        .git
        .handle(
            &repo.profile,
            &repo.root,
            9,
            2,
            &json!({"action":"workspaceSwitch","project":repo.root,"branch":"main","create":false}),
        )
        .expect("workspaceSwitch noop");
    assert_eq!(noop["ok"], true);
    assert_eq!(noop["branch"], "main");

    // Creating and switching to a new branch succeeds natively.
    let created = repo
        .git
        .handle(
            &repo.profile,
            &repo.root,
            9,
            3,
            &json!({"action":"workspaceSwitch","project":repo.root,"branch":"feat/native","create":true}),
        )
        .expect("workspaceSwitch create");
    assert_eq!(created["ok"], true);
    assert_eq!(created["branch"], "feat/native");
    assert_eq!(repo.git(&["branch", "--show-current"]), "feat/native");
}

#[test]
fn multi_repo_workspace_authorizes_subrepos_and_validates_workspace_switch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    let app = root.join("app");
    let outside = dir.path().join("outside");
    let profile = dir.path().join("profile");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(profile.join("state")).unwrap();

    for repo_dir in [&app, &outside] {
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "commit.gpgsign", "false"][..],
            &["config", "user.name", "Fixture"][..],
            &["config", "user.email", "fixture@example.invalid"][..],
        ] {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(repo_dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fs::write(repo_dir.join("readme.md"), "hi\n").unwrap();
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(repo_dir)
                .args(["add", "."])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(repo_dir)
                .args(["commit", "-qm", "init"])
                .status()
                .unwrap()
                .success()
        );
    }

    fs::write(
        profile.join("state/projects.json"),
        json!({
            "version": 1,
            "projects": [{
                "path": root,
                "name": "workspace",
                "addedAt": 1,
                "lastOpenedAt": 1
            }]
        })
        .to_string(),
    )
    .unwrap();

    let mut git = Git::new(|_, _| {});
    let ws = git
        .handle(
            &profile,
            &root,
            3,
            1,
            &json!({"action":"workspace","project":root}),
        )
        .expect("multi-repo workspace");
    assert_eq!(ws["kind"], "repo");
    assert_eq!(ws["multiRepo"], true);
    assert_eq!(ws["plainRoot"], true);
    assert_eq!(ws["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(ws["candidates"][0]["name"], "app");

    let sub_branches = git
        .handle(
            &profile,
            &root,
            3,
            2,
            &json!({"action":"workspaceBranches","project":root,"repo":app}),
        )
        .expect("authorized subrepo workspaceBranches");
    assert_eq!(sub_branches["branches"][0]["name"], "main");

    assert_eq!(
        git.handle(
            &profile,
            &root,
            3,
            3,
            &json!({"action":"workspaceBranches","project":root,"repo":outside}),
        ),
        Err(RESTRICTED)
    );

    // Malformed workspaceSwitch returns invalid_request even on a non-git root.
    assert_eq!(
        git.handle(
            &profile,
            &root,
            3,
            4,
            &json!({"action":"workspaceSwitch","project":root,"branch":"-bad","create":false}),
        ),
        Err(INVALID)
    );
}

#[test]
fn redacted_commit_and_stash_text_stay_native() {
    let mut repo = Fixture::init();
    repo.write("story", "first\n");
    repo.git(&["add", "story"]);
    repo.git(&["commit", "-qm", "chore: password=fixture-only-value"]);
    repo.write("story", "second\n");
    repo.git(&["stash", "push", "-m", "wip password=fixture-only-value"]);

    let status = repo.status();
    let oid = status["oid"].as_str().unwrap().to_owned();
    let subject = status["commits"][0]["subject"].as_str().unwrap();
    assert!(!subject.contains("fixture-only-value"));

    let details = repo
        .send(json!({"action":"details","oid":oid}))
        .expect("redacted details");
    assert!(
        !details["subject"]
            .as_str()
            .unwrap()
            .contains("fixture-only-value")
    );

    let graph = repo
        .send(json!({"action":"graph","limit":5,"skip":0}))
        .expect("redacted graph");
    assert!(
        !graph["commits"][0]["subject"]
            .as_str()
            .unwrap()
            .contains("fixture-only-value")
    );

    let stashes = repo
        .send(json!({"action":"stashes"}))
        .expect("redacted stashes");
    assert!(
        !stashes["entries"][0]["message"]
            .as_str()
            .unwrap()
            .contains("fixture-only-value")
    );
}
