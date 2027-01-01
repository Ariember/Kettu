use super::*;
use serde_json::json;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "kettu-git-adv-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, content).expect("write file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    for &key in ["action", "project", "version"].iter().chain(required) {
        if !obj.contains_key(key) {
            return Err(INVALID_REQUEST);
        }
    }
    for key in obj.keys() {
        let k = key.as_str();
        if !matches!(k, "action" | "project" | "version")
            && !required.contains(&k)
            && !optional.contains(&k)
        {
            return Err(INVALID_REQUEST);
        }
    }
    Ok(())
}

fn test_is_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn test_safe(s: &str) -> bool {
    !s.contains("SECRET")
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn real_run_git(root: &Path, args: &[&str]) -> Result<String, &'static str> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()
        .map_err(|_| REQUEST_FAILED)?;
    if !out.status.success() {
        return Err(REQUEST_FAILED);
    }
    String::from_utf8(out.stdout).map_err(|_| REQUEST_FAILED)
}

fn git_ok(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_AUTHOR_NAME", "Test Author")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test Author")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("LC_ALL", "C")
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8")
}

fn git_exec_plan(root: &Path, plan: &super::super::WritePlan) -> bool {
    use std::io::Write;
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .arg("--literal-pathspecs")
        .args(&plan.args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_AUTHOR_NAME", "Test Author")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test Author")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if plan.stdin.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().expect("spawn plan");
    if let Some(bytes) = &plan.stdin {
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(bytes)
            .expect("write stdin");
    }
    child.wait_with_output().expect("wait").status.success()
}

fn init_real_repo(tag: &str) -> (TempDir, String) {
    let dir = TempDir::new(tag);
    git_ok(dir.path(), &["init", "-b", "main"]);
    git_ok(dir.path(), &["config", "user.name", "Test Author"]);
    git_ok(dir.path(), &["config", "user.email", "test@example.com"]);
    git_ok(dir.path(), &["config", "commit.gpgsign", "false"]);
    git_ok(dir.path(), &["config", "tag.gpgsign", "false"]);
    git_ok(dir.path(), &["config", "core.autocrlf", "false"]);
    dir.write("a.txt", "v1\n");
    git_ok(dir.path(), &["add", "a.txt"]);
    git_ok(dir.path(), &["commit", "-m", "initial"]);
    let head = git_ok(dir.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    (dir, head)
}

fn clean_status(oid: Option<&str>, branch: Option<&str>, detached: bool) -> Value {
    json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": branch,
        "oid": oid,
        "detached": detached,
        "operation": null,
        "conflicts": 0,
        "tracked": 0,
        "untracked": 0,
        "omitted": 0,
        "files": [],
    })
}

fn ok_plan(res: Result<ExecutionPlan, &'static str>) -> super::super::WritePlan {
    match res {
        Ok(ExecutionPlan::Single(plan)) => plan,
        Ok(plan) => panic!("expected single plan, got {plan:?}"),
        Err(err) => panic!("expected Ok(WritePlan), got Err({err})"),
    }
}

fn err_code(res: Result<ExecutionPlan, &'static str>) -> &'static str {
    match res {
        Err(code) => code,
        Ok(plan) => panic!("expected Err, got Ok({plan:?})"),
    }
}

fn real_deps<'a>() -> Deps<'a> {
    Deps {
        fields: &test_fields,
        is_oid: &test_is_oid,
        run: &real_run_git,
        safe_text: &test_safe,
    }
}

#[test]
fn init_plans_empty_dir_and_rejects_existing_or_nested_repo() {
    let dir = TempDir::new("init");
    let deps = real_deps();
    let empty = json!({ "kind": "empty" });
    let req = json!({ "action": "init", "project": dir.path().to_str().unwrap(), "version": 1 });

    let plan = ok_plan(prepare_with(dir.path(), &req, &empty, &empty, &deps));
    assert_eq!(plan.args, vec!["init"]);
    assert!(plan.stdin.is_none());

    // Execute `git init` and confirm subsequent init is refused as operation_restricted.
    assert!(git_exec_plan(dir.path(), &plan));
    assert!(dir.path().join(".git").is_dir());
    assert_eq!(
        err_code(prepare_with(dir.path(), &req, &empty, &empty, &deps)),
        OPERATION_RESTRICTED
    );

    // Nested subdirectory inside an existing repository is also refused.
    let sub = dir.path().join("sub");
    fs::create_dir_all(&sub).expect("mkdir sub");
    let sub_req = json!({ "action": "init", "project": sub.to_str().unwrap(), "version": 1 });
    assert_eq!(
        err_code(prepare_with(&sub, &sub_req, &empty, &empty, &deps)),
        OPERATION_RESTRICTED
    );

    // Repo status or invalid confirmed/extra field rejected appropriately.
    let repo_st = clean_status(Some(&"a".repeat(40)), Some("main"), false);
    assert_eq!(
        err_code(prepare_with(dir.path(), &req, &repo_st, &empty, &deps)),
        OPERATION_RESTRICTED
    );
    let bad_confirm =
        json!({ "action": "init", "project": "/p", "version": 1, "confirmed": false });
    assert_eq!(
        err_code(prepare_with(
            dir.path(),
            &bad_confirm,
            &empty,
            &empty,
            &deps
        )),
        INVALID_REQUEST
    );
    let extra = json!({ "action": "init", "project": "/p", "version": 1, "extra": 1 });
    assert_eq!(
        err_code(prepare_with(dir.path(), &extra, &empty, &empty, &deps)),
        INVALID_REQUEST
    );
}

#[test]
fn amend_reuses_selected_prepare_and_enforces_amend_guards() {
    let (repo, head1) = init_real_repo("amend");
    let deps = real_deps();

    repo.write("a.txt", "v2\n");
    git_ok(repo.path(), &["add", "a.txt"]);
    git_ok(repo.path(), &["commit", "-m", "second"]);
    let head2 = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    // Modify selected file, stage an unrelated file, and dirty another tracked file.
    repo.write("a.txt", "v3\n");
    repo.write("staged-other.txt", "keep staged\n");
    git_ok(repo.path(), &["add", "staged-other.txt"]);
    repo.write("untracked.txt", "untracked\n");

    let st = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "oid": head2,
        "detached": false,
        "operation": null,
        "conflicts": 0,
        "tracked": 2,
        "untracked": 1,
        "omitted": 0,
        "files": [
            {"path": "a.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 1},
            {"path": "staged-other.txt", "oldPath": null, "status": "added", "insertions": 1, "deletions": 0},
            {"path": "untracked.txt", "oldPath": null, "status": "untracked", "insertions": 1, "deletions": 0}
        ]
    });

    // Empty paths is rejected (matches git.amendCommit RPC validator).
    let empty_paths = json!({
        "action": "amend",
        "project": repo.path().to_str().unwrap(),
        "version": 1,
        "expectedHead": head2,
        "message": "updated",
        "paths": []
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &empty_paths, &st, &st, &deps)),
        INVALID_REQUEST
    );

    // Path missing from snapshot is rejected with invalid_request.
    let unknown_path = json!({
        "action": "amend",
        "project": repo.path().to_str().unwrap(),
        "version": 1,
        "expectedHead": head2,
        "message": "updated",
        "paths": ["not-in-snapshot.txt"]
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &unknown_path, &st, &st, &deps)),
        INVALID_REQUEST
    );

    // The selected file is added separately and the commit itself is amended.
    let untracked_req = json!({
        "action": "amend",
        "project": repo.path().to_str().unwrap(),
        "version": 1,
        "expectedHead": head2,
        "message": "updated",
        "paths": ["untracked.txt"]
    });
    let untracked = prepare_with(repo.path(), &untracked_req, &st, &st, &deps).unwrap();
    let ExecutionPlan::CommitWithUntracked {
        add,
        commit,
        rollback,
    } = untracked
    else {
        panic!("expected a reversible add")
    };
    assert_eq!(add.args, ["add", "--", "untracked.txt"]);
    assert_eq!(&commit.args[..3], ["commit", "--amend", "--only"]);
    assert_eq!(rollback.args.last().unwrap(), "untracked.txt");

    // Wrong expectedHead is refused before touching anything.
    let wrong_head = json!({
        "action": "amend",
        "project": repo.path().to_str().unwrap(),
        "version": 1,
        "expectedHead": head1,
        "message": "updated",
        "paths": ["a.txt"]
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &wrong_head, &st, &st, &deps)),
        OPERATION_RESTRICTED
    );

    // Valid amend produces `commit --amend --only -F - -- a.txt` and preserves unrelated staged file.
    let ok_req = json!({
        "action": "amend",
        "project": repo.path().to_str().unwrap(),
        "version": 1,
        "expectedHead": head2.to_ascii_uppercase(),
        "message": "  second amended  ",
        "paths": ["a.txt"]
    });
    let plan = ok_plan(prepare_with(repo.path(), &ok_req, &st, &st, &deps));
    assert_eq!(
        plan.args,
        vec!["commit", "--amend", "--only", "-F", "-", "--", "a.txt"]
    );
    assert_eq!(plan.stdin, Some(b"second amended".to_vec()));

    assert!(git_exec_plan(repo.path(), &plan));
    let head3 = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    assert_ne!(head3, head2);
    assert_eq!(git_ok(repo.path(), &["rev-parse", "HEAD^"]).trim(), head1);
    assert_eq!(
        git_ok(repo.path(), &["log", "-1", "--format=%s"]).trim(),
        "second amended"
    );
    assert_eq!(git_ok(repo.path(), &["show", "HEAD:a.txt"]).trim(), "v3");
    assert_eq!(
        git_ok(repo.path(), &["status", "--short"]),
        "A  staged-other.txt\n?? untracked.txt\n"
    );

    // Pushing to a bare remote blocks amending HEAD.
    let remote = TempDir::new("amend-remote");
    git_ok(remote.path(), &["init", "--bare"]);
    git_ok(
        repo.path(),
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    git_ok(repo.path(), &["push", "-u", "origin", "main"]);
    repo.write("a.txt", "v4\n");
    let pushed_st = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "oid": head3,
        "detached": false,
        "operation": null,
        "conflicts": 0,
        "tracked": 2,
        "untracked": 1,
        "omitted": 0,
        "files": [
            {"path": "a.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 1}
        ]
    });
    let pushed_req = json!({
        "action": "amend",
        "project": repo.path().to_str().unwrap(),
        "version": 2,
        "expectedHead": head3,
        "message": "should fail",
        "paths": ["a.txt"]
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &pushed_req,
            &pushed_st,
            &pushed_st,
            &deps
        )),
        OPERATION_RESTRICTED
    );
}

#[test]
fn amend_refuses_merge_commit() {
    let (repo, _head1) = init_real_repo("amend-merge");
    let deps = real_deps();

    git_ok(repo.path(), &["checkout", "-b", "side"]);
    repo.write("side.txt", "side\n");
    git_ok(repo.path(), &["add", "side.txt"]);
    git_ok(repo.path(), &["commit", "-m", "side"]);

    git_ok(repo.path(), &["checkout", "main"]);
    repo.write("main.txt", "main\n");
    git_ok(repo.path(), &["add", "main.txt"]);
    git_ok(repo.path(), &["commit", "-m", "main"]);

    git_ok(
        repo.path(),
        &["merge", "--no-ff", "-m", "merge side", "side"],
    );
    let merge_head = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    repo.write("a.txt", "after merge\n");

    let st = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "oid": merge_head,
        "detached": false,
        "operation": null,
        "conflicts": 0,
        "tracked": 1,
        "untracked": 0,
        "omitted": 0,
        "files": [
            {"path": "a.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 1}
        ]
    });
    let req = json!({
        "action": "amend",
        "project": repo.path().to_str().unwrap(),
        "version": 1,
        "expectedHead": merge_head,
        "message": "cannot amend merge",
        "paths": ["a.txt"]
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &req, &st, &st, &deps)),
        OPERATION_RESTRICTED
    );
}

#[test]
fn create_branch_handles_checkout_no_checkout_dirty_and_collisions() {
    let (repo, head1) = init_real_repo("branch");
    let deps = real_deps();

    repo.write("a.txt", "v2\n");
    git_ok(repo.path(), &["add", "a.txt"]);
    git_ok(repo.path(), &["commit", "-m", "second"]);
    let head2 = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let clean = clean_status(Some(&head2), Some("main"), false);

    // Invalid branch name or non-bool checkout rejected with invalid_request.
    let bad_name = json!({
        "action": "createBranch", "project": "/p", "version": 1,
        "branch": "-bad", "from": head1
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &bad_name, &clean, &clean, &deps)),
        INVALID_REQUEST
    );
    let bad_checkout = json!({
        "action": "createBranch", "project": "/p", "version": 1,
        "branch": "feat/ok", "from": head1, "checkout": "yes"
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &bad_checkout,
            &clean,
            &clean,
            &deps
        )),
        INVALID_REQUEST
    );

    // Default checkout = true creates and switches at target commit.
    let switch_req = json!({
        "action": "createBranch", "project": "/p", "version": 1,
        "branch": "feat/from-first", "from": head1
    });
    let plan = ok_plan(prepare_with(
        repo.path(),
        &switch_req,
        &clean,
        &clean,
        &deps,
    ));
    assert_eq!(
        plan.args,
        vec![
            "switch",
            "--no-track",
            "--create",
            "feat/from-first",
            &head1
        ]
    );
    assert!(plan.stdin.is_none());
    assert!(git_exec_plan(repo.path(), &plan));
    assert_eq!(
        git_ok(repo.path(), &["branch", "--show-current"]).trim(),
        "feat/from-first"
    );
    assert_eq!(git_ok(repo.path(), &["rev-parse", "HEAD"]).trim(), head1);

    // Existing branch and D/F prefix collision return conflict.
    let on_feat = clean_status(Some(&head1), Some("feat/from-first"), false);
    let dup = json!({
        "action": "createBranch", "project": "/p", "version": 2,
        "branch": "feat/from-first", "from": head2, "checkout": false
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &dup, &on_feat, &on_feat, &deps)),
        CONFLICT
    );
    let df_conflict = json!({
        "action": "createBranch", "project": "/p", "version": 2,
        "branch": "feat", "from": head2, "checkout": false
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &df_conflict,
            &on_feat,
            &on_feat,
            &deps
        )),
        CONFLICT
    );

    // Switch without forcing. Git refuses if local changes would be lost.
    let mut dirty = on_feat.clone();
    dirty["tracked"] = json!(1);
    let dirty_checkout = json!({
        "action": "createBranch", "project": "/p", "version": 3,
        "branch": "topic/dirty", "from": head2, "checkout": true
    });
    let checkout = ok_plan(prepare_with(
        repo.path(),
        &dirty_checkout,
        &dirty,
        &dirty,
        &deps,
    ));
    assert_eq!(
        checkout.args,
        ["switch", "--no-track", "--create", "topic/dirty", &head2]
    );
    let no_checkout = json!({
        "action": "createBranch", "project": "/p", "version": 3,
        "branch": "topic/no-checkout", "from": head2, "checkout": false
    });
    let branch_plan = ok_plan(prepare_with(
        repo.path(),
        &no_checkout,
        &dirty,
        &dirty,
        &deps,
    ));
    assert_eq!(
        branch_plan.args,
        vec!["branch", "--no-track", "--", "topic/no-checkout", &head2]
    );
    assert!(git_exec_plan(repo.path(), &branch_plan));
    assert_eq!(
        git_ok(repo.path(), &["rev-parse", "refs/heads/topic/no-checkout"]).trim(),
        head2
    );
}

#[test]
fn create_tag_handles_lightweight_annotated_collisions_and_signing() {
    let (repo, head1) = init_real_repo("tag");
    let deps = real_deps();
    let st = clean_status(Some(&head1), Some("main"), false);

    // Blank message normalizes to lightweight tag.
    let light_req = json!({
        "action": "createTag", "project": "/p", "version": 1,
        "name": "v1.0.0", "oid": head1, "message": "   "
    });
    let light_plan = ok_plan(prepare_with(repo.path(), &light_req, &st, &st, &deps));
    assert_eq!(light_plan.args, vec!["tag", "--", "v1.0.0", &head1]);
    assert!(light_plan.stdin.is_none());
    assert!(git_exec_plan(repo.path(), &light_plan));
    assert_eq!(
        git_ok(repo.path(), &["cat-file", "-t", "refs/tags/v1.0.0"]).trim(),
        "commit"
    );

    // Duplicate tag returns conflict.
    assert_eq!(
        err_code(prepare_with(repo.path(), &light_req, &st, &st, &deps)),
        CONFLICT
    );

    // Annotated tag passes message over stdin with `-F -`.
    let ann_req = json!({
        "action": "createTag", "project": "/p", "version": 2,
        "name": "v1.0.1", "oid": head1, "message": "Release 1.0.1\n\nNotes"
    });
    let ann_plan = ok_plan(prepare_with(repo.path(), &ann_req, &st, &st, &deps));
    assert_eq!(
        ann_plan.args,
        vec![
            "tag",
            "-a",
            "--cleanup=whitespace",
            "-F",
            "-",
            "--",
            "v1.0.1",
            &head1
        ]
    );
    assert_eq!(ann_plan.stdin, Some(b"Release 1.0.1\n\nNotes".to_vec()));
    assert!(git_exec_plan(repo.path(), &ann_plan));
    assert_eq!(
        git_ok(repo.path(), &["cat-file", "-t", "refs/tags/v1.0.1"]).trim(),
        "tag"
    );
    assert_eq!(
        git_ok(
            repo.path(),
            &["for-each-ref", "--format=%(contents)", "refs/tags/v1.0.1"]
        )
        .trim(),
        "Release 1.0.1\n\nNotes"
    );

    // A missing signing program must fail without creating an unsigned tag.
    git_ok(repo.path(), &["config", "gpg.format", "openpgp"]);
    git_ok(
        repo.path(),
        &["config", "gpg.program", "kettu-nonexistent-signer"],
    );
    git_ok(repo.path(), &["config", "tag.gpgsign", "true"]);
    let signed_req = json!({
        "action": "createTag", "project": "/p", "version": 3,
        "name": "v1.0.2", "oid": head1
    });
    let signed = ok_plan(prepare_with(repo.path(), &signed_req, &st, &st, &deps));
    assert!(!git_exec_plan(repo.path(), &signed));
    assert!(git_ok(repo.path(), &["tag", "--list", "v1.0.2"]).is_empty());

    // Invalid tag name or message containing NUL/secret rejected as invalid_request.
    let bad_tag = json!({
        "action": "createTag", "project": "/p", "version": 3,
        "name": "bad..tag", "oid": head1
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &bad_tag, &st, &st, &deps)),
        INVALID_REQUEST
    );
    let secret_msg = json!({
        "action": "createTag", "project": "/p", "version": 3,
        "name": "v1.0.3", "oid": head1, "message": "contains SECRET"
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &secret_msg, &st, &st, &deps)),
        INVALID_REQUEST
    );
}

#[test]
fn cherry_pick_and_revert_order_commits_and_enforce_guards() {
    let (repo, _) = init_real_repo("cp-rev");
    let deps = real_deps();

    git_ok(repo.path(), &["checkout", "-b", "feature"]);
    repo.write("f1.txt", "one\n");
    git_ok(repo.path(), &["add", "f1.txt"]);
    git_ok(repo.path(), &["commit", "-m", "feat one"]);
    let feat1 = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    repo.write("f2.txt", "two\n");
    git_ok(repo.path(), &["add", "f2.txt"]);
    git_ok(repo.path(), &["commit", "-m", "feat two"]);
    let feat2 = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    git_ok(repo.path(), &["checkout", "main"]);
    // A cherry-pick performed in the same second can reproduce the original
    // commit exactly. Diverge first so the final merge really has two parents.
    git_ok(
        repo.path(),
        &["commit", "--allow-empty", "-m", "main diverges"],
    );
    let head1 = git_ok(repo.path(), &["rev-parse", "HEAD"]);
    let main_st = clean_status(Some(head1.trim()), Some("main"), false);

    // Passing both oid and oids, or neither, is invalid_request.
    let both = json!({
        "action": "cherryPick", "project": "/p", "version": 1,
        "oid": feat1, "oids": [feat1]
    });
    assert_eq!(
        err_code(prepare_with(repo.path(), &both, &main_st, &main_st, &deps)),
        INVALID_REQUEST
    );
    let neither = json!({ "action": "revert", "project": "/p", "version": 1 });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &neither,
            &main_st,
            &main_st,
            &deps
        )),
        INVALID_REQUEST
    );

    // Cherry-pick orders oldest-first even when supplied newest-first (with duplicates).
    let cp_req = json!({
        "action": "cherryPick", "project": "/p", "version": 1,
        "oids": [feat2, feat1, feat2]
    });
    let cp_plan = ok_plan(prepare_with(
        repo.path(),
        &cp_req,
        &main_st,
        &main_st,
        &deps,
    ));
    assert_eq!(cp_plan.args, vec!["cherry-pick", &feat1, &feat2]);
    assert!(git_exec_plan(repo.path(), &cp_plan));

    let subjects = git_ok(repo.path(), &["log", "-n", "2", "--format=%s"]);
    assert_eq!(subjects, "feat two\nfeat one\n");

    let cp_head = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let cp_parent = git_ok(repo.path(), &["rev-parse", "HEAD^"])
        .trim()
        .to_owned();
    let after_cp = clean_status(Some(&cp_head), Some("main"), false);

    // Cherry-picking a commit already on HEAD is refused as operation_restricted.
    let already = json!({
        "action": "cherryPick", "project": "/p", "version": 2,
        "oid": cp_parent
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &already,
            &after_cp,
            &after_cp,
            &deps
        )),
        OPERATION_RESTRICTED
    );

    // Revert orders newest-first even when supplied oldest-first.
    let rev_req = json!({
        "action": "revert", "project": "/p", "version": 2,
        "oids": [cp_parent, cp_head]
    });
    let rev_plan = ok_plan(prepare_with(
        repo.path(),
        &rev_req,
        &after_cp,
        &after_cp,
        &deps,
    ));
    assert_eq!(
        rev_plan.args,
        vec!["revert", "--no-edit", &cp_head, &cp_parent]
    );
    assert!(git_exec_plan(repo.path(), &rev_plan));
    assert!(!repo.path().join("f1.txt").exists());
    assert!(!repo.path().join("f2.txt").exists());

    // Existing changes are left to Git's normal overwrite checks.
    let mut dirty = after_cp.clone();
    dirty["tracked"] = json!(1);
    let dirty_rev = json!({
        "action": "revert", "project": "/p", "version": 3, "oid": cp_head
    });
    let guarded = ok_plan(prepare_with(repo.path(), &dirty_rev, &dirty, &dirty, &deps));
    assert_eq!(guarded.args, ["revert", "--no-edit", &cp_head]);
    let unborn = clean_status(None, Some("main"), false);
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &dirty_rev,
            &unborn,
            &unborn,
            &deps
        )),
        OPERATION_RESTRICTED
    );

    git_ok(
        repo.path(),
        &["merge", "--no-ff", "-m", "merge feature", "feature"],
    );
    let merge_oid = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    assert_eq!(
        git_ok(repo.path(), &["show", "-s", "--format=%P", "HEAD"])
            .split_whitespace()
            .count(),
        2
    );
    let merge_st = clean_status(Some(&merge_oid), Some("main"), false);
    let rev_merge = json!({
        "action": "revert", "project": "/p", "version": 4, "oid": merge_oid
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &rev_merge,
            &merge_st,
            &merge_st,
            &deps
        )),
        OPERATION_RESTRICTED
    );

    // Missing commit OID returns not_found.
    let missing_oid = "f".repeat(40);
    let missing_tag = json!({
        "action": "createTag", "project": "/p", "version": 4,
        "name": "v9.9.9", "oid": missing_oid
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &missing_tag,
            &merge_st,
            &merge_st,
            &deps
        )),
        NOT_FOUND
    );
}

#[test]
fn continue_and_abort_handle_real_cherry_pick_and_revert_conflicts() {
    let (repo, _head1) = init_real_repo("conflict");
    let deps = real_deps();

    git_ok(repo.path(), &["checkout", "-b", "side"]);
    repo.write("a.txt", "side version\n");
    git_ok(repo.path(), &["add", "a.txt"]);
    git_ok(repo.path(), &["commit", "-m", "side edit"]);
    let side_oid = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    git_ok(repo.path(), &["checkout", "main"]);
    repo.write("a.txt", "main version\n");
    git_ok(repo.path(), &["add", "a.txt"]);
    git_ok(repo.path(), &["commit", "-m", "main edit"]);
    let main_oid = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();

    // Trigger a real cherry-pick conflict.
    let cp_out = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["cherry-pick", &side_oid])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .output()
        .expect("run conflicting cherry-pick");
    assert!(!cp_out.status.success());

    let conflicted_st = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "oid": main_oid,
        "detached": false,
        "operation": "cherry-pick",
        "conflicts": 1,
        "tracked": 0,
        "untracked": 0,
        "omitted": 0,
        "files": []
    });

    // Wrong kind or merge/rebase operation is refused.
    let wrong_kind = json!({
        "action": "abortOperation", "project": "/p", "version": 1, "kind": "revert"
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &wrong_kind,
            &conflicted_st,
            &conflicted_st,
            &deps
        )),
        OPERATION_RESTRICTED
    );
    let invalid_kind = json!({
        "action": "abortOperation", "project": "/p", "version": 1, "kind": "merge"
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &invalid_kind,
            &conflicted_st,
            &conflicted_st,
            &deps
        )),
        INVALID_REQUEST
    );

    // Continue is refused while conflicts remain (both in fresh and in live index).
    let cont_req = json!({
        "action": "continueOperation", "project": "/p", "version": 1, "kind": "cherry-pick"
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &cont_req,
            &conflicted_st,
            &conflicted_st,
            &deps
        )),
        OPERATION_RESTRICTED
    );
    let falsely_clear = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "oid": main_oid,
        "detached": false,
        "operation": "cherry-pick",
        "conflicts": 0,
        "tracked": 1,
        "untracked": 0,
        "omitted": 0,
        "files": []
    });
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &cont_req,
            &conflicted_st,
            &falsely_clear,
            &deps
        )),
        OPERATION_RESTRICTED
    );

    // Abort succeeds while conflicted and restores clean state.
    let abort_req = json!({
        "action": "abortOperation", "project": "/p", "version": 1, "kind": "cherry-pick"
    });
    let abort_plan = ok_plan(prepare_with(
        repo.path(),
        &abort_req,
        &conflicted_st,
        &conflicted_st,
        &deps,
    ));
    assert_eq!(abort_plan.args, vec!["cherry-pick", "--abort"]);
    assert!(git_exec_plan(repo.path(), &abort_plan));
    assert!(!repo.path().join(".git").join("CHERRY_PICK_HEAD").exists());
    assert_eq!(
        fs::read_to_string(repo.path().join("a.txt"))
            .unwrap()
            .trim(),
        "main version"
    );

    // Missing CHERRY_PICK_HEAD after abort is refused even if status claims cherry-pick.
    assert_eq!(
        err_code(prepare_with(
            repo.path(),
            &abort_req,
            &conflicted_st,
            &conflicted_st,
            &deps
        )),
        OPERATION_RESTRICTED
    );

    // Re-trigger conflict, resolve it, and verify continueOperation finishes cleanly.
    let _ = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["cherry-pick", &side_oid])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .output()
        .expect("re-run conflicting cherry-pick");
    repo.write("a.txt", "resolved version\n");
    git_ok(repo.path(), &["add", "a.txt"]);

    let cont_plan = ok_plan(prepare_with(
        repo.path(),
        &cont_req,
        &conflicted_st,
        &falsely_clear,
        &deps,
    ));
    assert_eq!(cont_plan.args, vec!["cherry-pick", "--continue"]);
    assert!(git_exec_plan(repo.path(), &cont_plan));
    assert!(!repo.path().join(".git").join("CHERRY_PICK_HEAD").exists());
    assert_eq!(
        git_ok(repo.path(), &["show", "HEAD:a.txt"]).trim(),
        "resolved version"
    );

    // Also verify revert --continue / --abort path with a real revert conflict.
    let resolved_oid = git_ok(repo.path(), &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    let rev_out = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["revert", "--no-edit", &main_oid])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_EDITOR", "true")
        .env("LC_ALL", "C")
        .output()
        .expect("run conflicting revert");
    assert!(!rev_out.status.success());

    let rev_conflicted = json!({
        "kind": "repo",
        "workspacePrefix": null,
        "branch": "main",
        "oid": resolved_oid,
        "detached": false,
        "operation": "revert",
        "conflicts": 1,
        "tracked": 0,
        "untracked": 0,
        "omitted": 0,
        "files": []
    });
    let rev_abort = json!({
        "action": "abortOperation", "project": "/p", "version": 2, "kind": "revert"
    });
    let rev_abort_plan = ok_plan(prepare_with(
        repo.path(),
        &rev_abort,
        &rev_conflicted,
        &rev_conflicted,
        &deps,
    ));
    assert_eq!(rev_abort_plan.args, vec!["revert", "--abort"]);
    assert!(git_exec_plan(repo.path(), &rev_abort_plan));
    assert!(!repo.path().join(".git").join("REVERT_HEAD").exists());
}

#[test]
fn prepare_entrypoint_binds_parent_helpers() {
    let dir = TempDir::new("entry");
    let empty = json!({ "kind": "empty" });
    let req = json!({
        "action": "init",
        "project": dir.path().to_str().unwrap(),
        "version": 1
    });
    let plan = ok_plan(prepare(dir.path(), &req, &empty, &empty));
    assert_eq!(plan.args, vec!["init"]);
    assert!(plan.stdin.is_none());

    let extra = json!({
        "action": "init",
        "project": dir.path().to_str().unwrap(),
        "version": 1,
        "unexpected": true
    });
    assert_eq!(
        err_code(prepare(dir.path(), &extra, &empty, &empty)),
        INVALID_REQUEST
    );
}
