use super::*;
use crate::desktop::worktrees::{CreateWorktreeRequest, Worktrees};
use std::process::Command;

struct ForkFixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    profile: PathBuf,
    manager: Management,
    projects: Vec<(String, String)>,
    sessions: Vec<(String, String)>,
}

impl ForkFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("create tempdir");
        let root = clean_canonical(tmp.path());
        let profile = root.join("profile");
        fs::create_dir_all(profile.join("state")).expect("create profile state");
        Self {
            _tmp: tmp,
            root,
            profile,
            manager: Management::default(),
            projects: Vec::new(),
            sessions: Vec::new(),
        }
    }

    fn init_repo(&self, rel: &str) -> (PathBuf, String) {
        let repo = self.root.join(rel);
        fs::create_dir_all(&repo).expect("create repo dir");
        run_git(&repo, &["init", "-b", "main"]);
        fs::write(repo.join("README.md"), "initial\n").expect("write readme");
        run_git(&repo, &["add", "README.md"]);
        run_git(&repo, &["commit", "-m", "initial commit"]);
        let oid = run_git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        (clean_canonical(&repo), oid)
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
        clean_canonical(&wt)
    }

    fn commit_file(&self, repo_or_wt: &Path, name: &str, content: &str, msg: &str) -> String {
        fs::write(repo_or_wt.join(name), content).expect("write file");
        run_git(repo_or_wt, &["add", name]);
        run_git(repo_or_wt, &["commit", "-m", msg]);
        run_git(repo_or_wt, &["rev-parse", "HEAD"])
            .trim()
            .to_owned()
    }

    fn write_json(&self, rel: &str, value: &Value) {
        let path = self.profile.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, serde_json::to_vec_pretty(value).unwrap()).expect("write json");
    }

    fn read_json(&self, rel: &str) -> Value {
        let raw = fs::read_to_string(self.profile.join(rel)).expect("read json");
        serde_json::from_str(&raw).expect("parse json")
    }

    fn write_projects(&mut self, projects: Value) {
        self.projects = projects
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    p["path"].as_str().unwrap().to_owned(),
                    format!("proj-h-{i}"),
                )
            })
            .collect();
        self.write_json(
            "state/projects.json",
            &json!({"version": 1, "projects": projects}),
        );
    }

    fn write_sessions(&mut self, sessions: Value) {
        self.sessions = sessions
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["archivedAt"].is_null())
            .map(|s| {
                let id = s["id"].as_str().unwrap().to_owned();
                (id.clone(), format!("h-{id}"))
            })
            .collect();
        self.write_json(
            "state/sessions.json",
            &json!({"version": 1, "sessions": sessions}),
        );
    }

    fn fork(&mut self, data: Value, now: u64) -> ResultOf<Value> {
        self.manager
            .sessions(&self.profile, &data, &self.projects, &self.sessions, now)
    }
}

fn clean_canonical(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        if let Some(s) = resolved.to_str()
            && let Some(stripped) = s.strip_prefix(r"\\?\")
        {
            return PathBuf::from(stripped);
        }
    }
    resolved
}

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Oinas Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Oinas Test")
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

fn make_project(path: &Path, name: &str) -> Value {
    json!({
        "name": name,
        "path": path.to_string_lossy(),
        "addedAt": 1,
        "lastOpenedAt": 1,
        "archivedAt": null,
        "folders": [],
        "ignoreRepositories": [],
        "rememberedRepositories": [],
    })
}

fn make_session(
    id: &str,
    agent_id: &str,
    project_path: &Path,
    title: &str,
    worktree: Option<Value>,
) -> Value {
    let mut row = json!({
        "id": id,
        "agentId": agent_id,
        "acpSessionId": "",
        "projectPath": project_path.to_string_lossy(),
        "title": title,
        "createdAt": 100,
        "updatedAt": 200,
        "lastViewedAt": 200,
        "parentId": null,
        "origin": "user",
        "description": null,
        "branch": null,
    });
    if let Some(wt) = worktree {
        row["worktree"] = wt;
    }
    row
}

fn find_persisted_session<'a>(stored: &'a Value, id: &str) -> &'a Value {
    stored["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"].as_str() == Some(id))
        .expect("persisted session row")
}

#[test]
fn fork_single_repo_supports_same_and_new_creates_threads_db_and_runs_broker_setup() {
    let mut fx = ForkFixture::new();
    let (repo, base_oid) = fx.init_repo("repo");
    fs::write(repo.join(".env.local"), "APP_MODE=local\n").expect("write env");
    let src_wt = fx.add_worktree(&repo, "wt-root/src-branch", "kettu/src-branch");
    let src_tip = fx.commit_file(&src_wt, "feature.txt", "from source branch\n", "source tip");

    #[cfg(windows)]
    let setup_cmd = "echo setup-ok > setup-marker.txt";
    #[cfg(not(windows))]
    let setup_cmd = "printf 'setup-ok\n' > setup-marker.txt";

    let mut proj = make_project(&repo, "Repo");
    proj["worktree"] = json!({
        "branchTemplate": "kettu/{slug}",
        "copy": [".env.local"],
        "setup": setup_cmd,
        "setupMinutes": 10,
    });
    fx.write_projects(json!([proj]));

    let mut src = make_session(
        "src-single",
        "codex",
        &repo,
        "Auth Flow",
        Some(json!({
            "path": src_wt.to_string_lossy(),
            "branch": "kettu/src-branch",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    src["folders"] = json!([repo.to_string_lossy(), fx.root.to_string_lossy()]);
    src["externalWorktree"] = json!(true);
    fx.write_sessions(json!([src]));

    // threads.db does not exist yet before the first fork.
    assert!(!fx.profile.join("state").join("threads.db").exists());

    // 1. `worktree: "same"` shares the existing checkout without pending/setup and creates threads.db.
    let same_reply = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-single", "worktree": "same"}),
            1_000,
        )
        .expect("fork same");
    assert_eq!(same_reply["action"], "fork");
    assert_eq!(same_reply["session"]["title"], "Auth Flow (fork)");
    assert_eq!(
        same_reply["session"]["worktree"]["path"],
        src_wt.to_string_lossy().as_ref()
    );
    assert_eq!(
        same_reply["session"]["worktree"]["branch"],
        "kettu/src-branch"
    );
    assert_eq!(same_reply["session"]["worktree"]["state"], "ready");
    let same_id = same_reply["session"]["id"].as_str().unwrap().to_owned();
    assert!(fx.profile.join("state").join("threads.db").is_file());

    let stored_after_same = fx.read_json("state/sessions.json");
    let same_row = find_persisted_session(&stored_after_same, &same_id);
    assert!(same_row["worktree"].get("pending").is_none());
    assert!(same_row.get("folders").is_some());

    // 2. Omitted `worktree` defaults to `"new"`: creates owned linked checkout cut from src_tip.
    let new_reply = fx
        .fork(json!({"action": "fork", "handle": "h-src-single"}), 1_001)
        .expect("fork new");
    assert_eq!(new_reply["action"], "fork");
    assert_eq!(new_reply["session"]["title"], "Auth Flow (fork 1)");
    assert_eq!(new_reply["session"]["worktree"]["state"], "setup");
    let new_id = new_reply["session"]["id"].as_str().unwrap().to_owned();
    let new_wt_path = PathBuf::from(new_reply["session"]["worktree"]["path"].as_str().unwrap());
    let new_branch = new_reply["session"]["worktree"]["branch"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(
        path_key(&new_wt_path.to_string_lossy(), HOST_IS_WINDOWS),
        path_key(&src_wt.to_string_lossy(), HOST_IS_WINDOWS)
    );
    assert_ne!(new_branch, "kettu/src-branch");
    assert_eq!(
        run_git(&new_wt_path, &["rev-parse", "HEAD"]).trim(),
        src_tip
    );
    assert!(new_wt_path.join("feature.txt").is_file());

    // Persisted record flags pending: true, clears folders & externalWorktree; setup not run yet.
    let stored_after_new = fx.read_json("state/sessions.json");
    let new_row = find_persisted_session(&stored_after_new, &new_id);
    assert_eq!(new_row["worktree"]["pending"], true);
    assert!(new_row.get("folders").is_none());
    assert!(new_row.get("externalWorktree").is_none());
    assert!(!new_wt_path.join(".env.local").exists());
    assert!(!new_wt_path.join("setup-marker.txt").exists());

    // Verify forked thread header was written into threads.db.
    let conn = rusqlite::Connection::open(fx.profile.join("state").join("threads.db")).unwrap();
    let stored_thread = db::read_stored_thread(&conn, &new_id)
        .unwrap()
        .expect("fork thread row exists");
    assert_eq!(stored_thread.agent_id, "codex");
    assert!(stored_thread.entries.is_empty());
    drop(conn);

    // 3. Broker post-commit trusted init calls prepare_worktree on the newly flagged fork.
    let wt_svc = Worktrees::default();
    let ready = wt_svc
        .prepare_worktree(&fx.profile, &new_id)
        .expect("prepare_worktree starts setup");
    assert!(!ready, "configured setup command runs asynchronously");
    wt_svc.wait_for_setup_idle().expect("setup finishes");

    assert_eq!(
        fs::read_to_string(new_wt_path.join(".env.local")).unwrap(),
        "APP_MODE=local\n"
    );
    assert!(new_wt_path.join("setup-marker.txt").is_file());
    assert!(!src_wt.join("setup-marker.txt").exists());

    let stored_ready = fx.read_json("state/sessions.json");
    let ready_row = find_persisted_session(&stored_ready, &new_id);
    assert!(ready_row["worktree"].get("pending").is_none());
}

#[test]
fn fork_single_repo_subdir_does_not_expand_into_multi_repo_task_folder() {
    let mut fx = ForkFixture::new();
    let workspace = fx.root.join("multi-ws");
    fs::create_dir_all(&workspace).unwrap();
    let (repo0, oid0) = fx.init_repo("multi-ws/repo-0");
    let (_repo1, _) = fx.init_repo("multi-ws/repo-1");
    let (_repo2, _) = fx.init_repo("multi-ws/repo-2");

    let subdir = repo0.join("packages").join("app");
    fs::create_dir_all(&subdir).unwrap();
    fs::write(subdir.join("index.txt"), "ok\n").unwrap();
    run_git(&repo0, &["add", "packages/app/index.txt"]);
    run_git(&repo0, &["commit", "-m", "add subdir"]);

    let src_wt = fx.add_worktree(&repo0, "wt-single/src", "kettu/sub-src");
    let src_cwd = src_wt.join("packages").join("app");
    fs::create_dir_all(&src_cwd).unwrap();

    fx.write_projects(json!([make_project(&workspace, "MultiWS")]));
    let mut src = make_session(
        "src-sub",
        "codex",
        &subdir,
        "Subdir Work",
        Some(json!({
            "path": src_wt.to_string_lossy(),
            "cwd": src_cwd.to_string_lossy(),
            "branch": "kettu/sub-src",
            "base": "main",
            "baseOid": oid0,
        })),
    );
    src["projectOwner"] = json!(workspace.to_string_lossy());
    fx.write_sessions(json!([src]));

    let reply = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-sub", "worktree": "new"}),
            2_000,
        )
        .expect("single-repo subdir fork");
    let fork_id = reply["session"]["id"].as_str().unwrap();
    let stored = fx.read_json("state/sessions.json");
    let row = find_persisted_session(&stored, fork_id);

    // Must stay a single-repo worktree (no `repositories` expansion) with subdir `cwd`.
    assert!(row["worktree"].get("repositories").is_none());
    let new_wt_path = PathBuf::from(row["worktree"]["path"].as_str().unwrap());
    let new_cwd = PathBuf::from(row["worktree"]["cwd"].as_str().unwrap());
    assert_eq!(
        path_key(&new_cwd.to_string_lossy(), HOST_IS_WINDOWS),
        path_key(
            &new_wt_path.join("packages").join("app").to_string_lossy(),
            HOST_IS_WINDOWS
        )
    );
}

#[test]
fn fork_multi_repo_task_folder_resolves_branch_conflict_runs_setup_and_rejects_broken_repo() {
    let mut fx = ForkFixture::new();
    let workspace = fx.root.join("ws");
    fs::create_dir_all(&workspace).unwrap();
    let (repo_a, oid_a) = fx.init_repo("ws/repo-a");
    let (repo_b, oid_b) = fx.init_repo("ws/repo-b");
    fs::write(repo_a.join(".env.local"), "A=1\n").unwrap();
    fs::write(repo_b.join(".env.local"), "B=2\n").unwrap();

    let src_container = fx.root.join("wt-multi-src");
    let src_a = fx.add_worktree(&repo_a, "wt-multi-src/repo-a", "kettu/multi-src");
    let src_b = fx.add_worktree(&repo_b, "wt-multi-src/repo-b", "kettu/multi-src");
    let tip_a = fx.commit_file(&src_a, "a.txt", "from a\n", "a commit");
    let tip_b = fx.commit_file(&src_b, "b.txt", "from b\n", "b commit");

    // Pre-create a conflicting branch name in repo_b ONLY to force cross-repo suffixing.
    run_git(&repo_b, &["branch", "kettu/multi-task"]);

    let mut proj = make_project(&workspace, "WS");
    proj["worktree"] = json!({
        "branchTemplate": "kettu/{slug}",
        "copy": [".env.local"],
    });
    fx.write_projects(json!([proj]));

    let mut src = make_session(
        "src-multi",
        "codex",
        &repo_a,
        "Multi Task",
        Some(json!({
            "path": src_container.to_string_lossy(),
            "cwd": src_a.to_string_lossy(),
            "branch": "kettu/multi-src",
            "base": "main",
            "baseOid": oid_a,
            "repositories": [
                {
                    "repo": repo_a.to_string_lossy(),
                    "path": src_a.to_string_lossy(),
                    "base": "main",
                    "baseOid": oid_a,
                },
                {
                    "repo": repo_b.to_string_lossy(),
                    "path": src_b.to_string_lossy(),
                    "base": "main",
                    "baseOid": oid_b,
                },
            ],
        })),
    );
    src["projectOwner"] = json!(workspace.to_string_lossy());
    fx.write_sessions(json!([src]));

    // 1. Fork with `worktree: "new"` resolves the branch conflict in repo_b across both repos.
    let reply = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-multi", "worktree": "new"}),
            3_000,
        )
        .expect("multi-repo fork new");
    assert_eq!(reply["session"]["worktree"]["state"], "setup");
    let fork_id = reply["session"]["id"].as_str().unwrap().to_owned();
    let branch = reply["session"]["worktree"]["branch"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(branch, "kettu/multi-task", "must avoid conflicting branch");
    assert_eq!(branch, "kettu/multi-task-2");

    let stored = fx.read_json("state/sessions.json");
    let row = find_persisted_session(&stored, &fork_id);
    assert_eq!(row["worktree"]["pending"], true);
    let repos = row["worktree"]["repositories"].as_array().unwrap();
    assert_eq!(repos.len(), 2);
    let new_a = PathBuf::from(repos[0]["path"].as_str().unwrap());
    let new_b = PathBuf::from(repos[1]["path"].as_str().unwrap());
    assert_eq!(run_git(&new_a, &["rev-parse", "HEAD"]).trim(), tip_a);
    assert_eq!(run_git(&new_b, &["rev-parse", "HEAD"]).trim(), tip_b);
    assert_eq!(
        path_key(row["worktree"]["cwd"].as_str().unwrap(), HOST_IS_WINDOWS),
        path_key(&new_a.to_string_lossy(), HOST_IS_WINDOWS)
    );

    // 2. Broker `prepare_worktree` copies `.env.local` into both repos and clears `pending`.
    let wt_svc = Worktrees::default();
    assert_eq!(wt_svc.prepare_worktree(&fx.profile, &fork_id), Ok(true));
    assert_eq!(
        fs::read_to_string(new_a.join(".env.local")).unwrap(),
        "A=1\n"
    );
    assert_eq!(
        fs::read_to_string(new_b.join(".env.local")).unwrap(),
        "B=2\n"
    );
    let stored_ready = fx.read_json("state/sessions.json");
    assert!(
        find_persisted_session(&stored_ready, &fork_id)["worktree"]
            .get("pending")
            .is_none()
    );

    // 3. `worktree: "same"` shares the multi-repo container and repos with no `pending`.
    let same = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-multi", "worktree": "same"}),
            3_001,
        )
        .expect("multi-repo fork same");
    assert_eq!(same["session"]["worktree"]["state"], "ready");
    assert_eq!(
        path_key(
            same["session"]["worktree"]["path"].as_str().unwrap(),
            HOST_IS_WINDOWS
        ),
        path_key(&src_container.to_string_lossy(), HOST_IS_WINDOWS)
    );

    // 4. Multi-repo conflict when a source repository is missing from the project fails cleanly
    // without mutating sessions.json.
    let missing_repo = workspace.join("repo-deleted");
    let mut broken = make_session(
        "src-broken",
        "codex",
        &repo_a,
        "Broken Multi",
        Some(json!({
            "path": src_container.to_string_lossy(),
            "cwd": src_a.to_string_lossy(),
            "branch": "kettu/multi-src",
            "base": "main",
            "baseOid": oid_a,
            "repositories": [
                {
                    "repo": repo_a.to_string_lossy(),
                    "path": src_a.to_string_lossy(),
                    "base": "main",
                    "baseOid": oid_a,
                },
                {
                    "repo": missing_repo.to_string_lossy(),
                    "path": src_container.join("repo-deleted").to_string_lossy(),
                    "base": "main",
                    "baseOid": oid_b,
                },
            ],
        })),
    );
    broken["projectOwner"] = json!(workspace.to_string_lossy());
    fx.write_sessions(json!([broken]));
    let before = fs::read(fx.profile.join("state/sessions.json")).unwrap();
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-broken", "worktree": "new"}),
            3_002,
        ),
        Err(INVALID)
    );
    assert_eq!(
        fs::read(fx.profile.join("state/sessions.json")).unwrap(),
        before
    );
}

#[test]
fn fork_rollback_guard_cleans_multi_repo_checkout_on_save_conflict_and_protects_dirty_checkout() {
    let mut fx = ForkFixture::new();
    let workspace = fx.root.join("rb-ws");
    fs::create_dir_all(&workspace).unwrap();
    let (repo_a, oid_a) = fx.init_repo("rb-ws/repo-a");
    let (repo_b, oid_b) = fx.init_repo("rb-ws/repo-b");

    let src_container = fx.root.join("rb-wt-src");
    let src_a = fx.add_worktree(&repo_a, "rb-wt-src/repo-a", "kettu/rb-src");
    let src_b = fx.add_worktree(&repo_b, "rb-wt-src/repo-b", "kettu/rb-src");

    fx.write_projects(json!([make_project(&workspace, "RollbackWS")]));
    let mut src = make_session(
        "src-rb",
        "codex",
        &repo_a,
        "Rollback Multi",
        Some(json!({
            "path": src_container.to_string_lossy(),
            "cwd": src_a.to_string_lossy(),
            "branch": "kettu/rb-src",
            "base": "main",
            "baseOid": oid_a,
            "repositories": [
                {
                    "repo": repo_a.to_string_lossy(),
                    "path": src_a.to_string_lossy(),
                    "base": "main",
                    "baseOid": oid_a,
                },
                {
                    "repo": repo_b.to_string_lossy(),
                    "path": src_b.to_string_lossy(),
                    "base": "main",
                    "baseOid": oid_b,
                },
            ],
        })),
    );
    src["projectOwner"] = json!(workspace.to_string_lossy());
    fx.write_sessions(json!([src]));

    let wt_list_a_before = run_git(&repo_a, &["worktree", "list", "--porcelain"]);
    let wt_list_b_before = run_git(&repo_b, &["worktree", "list", "--porcelain"]);
    let branches_a_before = run_git(&repo_a, &["branch", "--list"]);
    let branches_b_before = run_git(&repo_b, &["branch", "--list"]);

    // Load store, then mutate sessions.json on disk to trigger a real `store.save()` conflict
    // AFTER worktree creation and threads.db insertion have both executed.
    let mut store = Index::sessions(&fx.profile).unwrap();
    let records = parse_sessions_file(&store.value).unwrap();
    let owners = parse_projects_file(
        &Index::projects(&fx.profile).unwrap().value,
        HOST_IS_WINDOWS,
    )
    .unwrap();
    let directory = Directory::load(&fx.profile, &records, &owners.projects).unwrap();

    let mut mutated = store.value.clone();
    mutated["sessions"][0]["updatedAt"] = json!(999);
    fs::write(
        fx.profile.join("state/sessions.json"),
        serde_json::to_vec(&mutated).unwrap(),
    )
    .unwrap();

    let wt_svc = Worktrees::default();
    let res = fork_session_with_worktrees(
        &fx.manager,
        &fx.profile,
        &directory,
        &records,
        &mut store,
        &json!({"action": "fork", "handle": "h-src-rb", "worktree": "new"}),
        &fx.sessions,
        &wt_svc,
        4_000,
    );
    // Must return terminal `conflict`, with full worktree + thread rollback.
    assert_eq!(res, Err("conflict"));
    assert_eq!(
        run_git(&repo_a, &["worktree", "list", "--porcelain"]),
        wt_list_a_before
    );
    assert_eq!(
        run_git(&repo_b, &["worktree", "list", "--porcelain"]),
        wt_list_b_before
    );
    assert_eq!(run_git(&repo_a, &["branch", "--list"]), branches_a_before);
    assert_eq!(run_git(&repo_b, &["branch", "--list"]), branches_b_before);

    let conn = rusqlite::Connection::open(fx.profile.join("state/threads.db")).unwrap();
    let thread_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM threads", params![], |r| r.get(0))
        .unwrap();
    assert_eq!(thread_count, 0, "orphaned thread row must be rolled back");

    // Verify rollback guard refuses destructive removal when a checkout was dirtied before rollback.
    let repo_a_str = repo_a.to_string_lossy().into_owned();
    let req = CreateWorktreeRequest {
        project_path: repo_a_str.clone(),
        project_root: None,
        base: Some("refs/heads/kettu/rb-src".to_owned()),
        branch: None,
        repositories: None,
        single_repository: true,
        text: "Dirty Guard".to_owned(),
        branch_type: None,
        issue: None,
    };
    let mut guard = CheckoutRollbackGuard::create(&wt_svc, &fx.profile, &repo_a_str, &req)
        .expect("create checkout for dirty rollback test");
    let dirty_file = PathBuf::from(&guard.created().path).join("untracked.txt");
    fs::write(&dirty_file, "user work\n").unwrap();
    assert_eq!(guard.rollback_now(), Err("conflict"));
    assert!(dirty_file.is_file(), "dirty checkout must not be deleted");
}

#[test]
fn fork_preserves_provider_semantics_and_refuses_unrelated_or_unsafe_sessions() {
    let mut fx = ForkFixture::new();
    let (repo, base_oid) = fx.init_repo("prov-repo");
    let src_wt = fx.add_worktree(&repo, "prov-wt/src", "kettu/prov-src");
    fx.write_projects(json!([make_project(&repo, "ProvRepo")]));

    // Provider metadata on empty local session is preserved across fork.
    let mut prov = make_session(
        "src-prov",
        "codex",
        &repo,
        "Provider Chat",
        Some(json!({
            "path": src_wt.to_string_lossy(),
            "branch": "kettu/prov-src",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    prov["provider"] = json!({"providerId": "acme", "model": "gpt-5", "protocol": "responses"});
    prov["config"] = json!({"mode": "agent"});

    let mut upstream = make_session(
        "src-up",
        "codex",
        &repo,
        "Upstream",
        Some(json!({
            "path": src_wt.to_string_lossy(),
            "branch": "kettu/prov-src",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    upstream["acpSessionId"] = json!("acp-live-1");

    let mut child = make_session("src-child", "codex", &repo, "Child", None);
    child["parentId"] = json!("src-prov");

    let mut bot_work = make_session("src-bot", "codex", &repo, "Bot", None);
    bot_work["origin"] = json!("bot_work");

    let mut gone = make_session(
        "src-gone",
        "codex",
        &repo,
        "Gone",
        Some(json!({
            "path": src_wt.to_string_lossy(),
            "branch": "kettu/prov-src",
            "base": "main",
            "baseOid": base_oid,
            "removed": "branch",
        })),
    );
    gone["updatedAt"] = json!(201);

    let plain = make_session("src-plain", "codex", &repo, "Plain", None);

    fx.write_sessions(json!([prov, upstream, child, bot_work, gone, plain]));

    // Forking empty local session preserves provider & config.
    let forked = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-prov", "worktree": "same"}),
            5_000,
        )
        .expect("fork preserves provider");
    let fork_id = forked["session"]["id"].as_str().unwrap();
    let stored = fx.read_json("state/sessions.json");
    let row = find_persisted_session(&stored, fork_id);
    assert_eq!(row["provider"]["providerId"], "acme");
    assert_eq!(row["provider"]["model"], "gpt-5");
    assert_eq!(row["config"]["mode"], "agent");

    let wt_list_before = run_git(&repo, &["worktree", "list", "--porcelain"]);

    // Upstream session with missing thread row fails closed without creating any worktree.
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-up", "worktree": "new"}),
            5_001,
        ),
        Err("conflict")
    );
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );

    // Unrelated sessions: child, bot_work, gone worktree, and `same` without worktree.
    assert_eq!(
        fx.fork(json!({"action": "fork", "handle": "h-src-child"}), 5_002),
        Err(RESTRICTED)
    );
    assert_eq!(
        fx.fork(json!({"action": "fork", "handle": "h-src-bot"}), 5_003),
        Err(RESTRICTED)
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-gone", "worktree": "new"}),
            5_004,
        ),
        Err(RESTRICTED)
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-plain", "worktree": "same"}),
            5_005,
        ),
        Err(RESTRICTED)
    );

    // Non-Antigravity session with non-empty stored history and empty acpSessionId forks via carried takeover.
    let conn = rusqlite::Connection::open(fx.profile.join("state/threads.db")).unwrap();
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('src-plain', 'codex', '', '{}', 1, 200)",
        params![],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('src-plain', 0, 0, 'e:1', 'user', '{\"kind\":\"user\",\"id\":\"e:1\",\"content\":[]}', NULL)",
        params![],
    )
    .unwrap();
    drop(conn);
    let forked_plain = fx
        .fork(json!({"action": "fork", "handle": "h-src-plain"}), 5_006)
        .expect("non-empty local codex session forks via carried takeover");
    let plain_fork_id = forked_plain["session"]["id"].as_str().unwrap();
    let plain_stored = fx.read_json("state/sessions.json");
    let plain_row = find_persisted_session(&plain_stored, plain_fork_id);
    assert_eq!(plain_row["acpSessionId"], "");
    assert!(plain_row["carry"]["entryId"].is_string());

    // Disabled agent in settings.json or forkSession: false in agents.json returns agent_unavailable.
    fx.write_json(
        "settings.json",
        &json!({"version": 1, "disabledAgents": ["codex"]}),
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-prov", "worktree": "new"}),
            5_007,
        ),
        Err("agent_unavailable")
    );
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );
    fs::remove_file(fx.profile.join("settings.json")).unwrap();

    fx.write_json(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": { "codex": { "init": { "capabilities": { "forkSession": false } } } }
        }),
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-prov", "worktree": "new"}),
            5_008,
        ),
        Err("agent_unavailable")
    );
    fs::remove_file(fx.profile.join("state/agents.json")).unwrap();

    // Orphan threads.db-wal without threads.db fails before creating DB or worktree.
    fs::remove_file(fx.profile.join("state/threads.db")).unwrap();
    fs::write(fx.profile.join("state/threads.db-wal"), b"orphan").unwrap();
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-prov", "worktree": "new"}),
            5_009,
        ),
        Err("host_start_failed")
    );
    assert!(!fx.profile.join("state/threads.db").exists());
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );
    fs::remove_file(fx.profile.join("state/threads.db-wal")).unwrap();

    // Unsafe Git repository (`include.path`) fails with operation_restricted before any side effect,
    // even when threads.db does not exist yet.
    run_git(
        &repo,
        &["config", "include.path", "/tmp/external.gitconfig"],
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-prov", "worktree": "new"}),
            5_010,
        ),
        Err(RESTRICTED)
    );
    assert!(
        !fx.profile.join("state/threads.db").exists(),
        "must not create threads.db before rejecting unsafe repo"
    );
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );
}

fn seed_thread(
    profile: &Path,
    session_id: &str,
    agent_id: &str,
    acp_session_id: &str,
    session_json: &Value,
    entries: &[(i64, &str, &str, Value)],
    blobs: &[(&str, &str, &[u8])],
) {
    crate::desktop::threads::create_if_missing(profile).expect("create threads.db");
    let conn = rusqlite::Connection::open(profile.join("state/threads.db")).unwrap();
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, 200)",
        params![
            session_id,
            agent_id,
            acp_session_id,
            session_json.to_string(),
            entries.len() as i64,
        ],
    )
    .unwrap();
    for (idx, (turn, entry_id, kind, val)) in entries.iter().enumerate() {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params![
                session_id,
                idx as i64,
                *turn,
                *entry_id,
                *kind,
                val.to_string()
            ],
        )
        .unwrap();
    }
    for &(hash, mime, data) in blobs {
        conn.execute(
            "INSERT INTO blobs (session_id, hash, mime, data) VALUES (?1, ?2, ?3, ?4)",
            params![session_id, hash, mime, data],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_refs (session_id, hash, mime, size) VALUES (?1, ?2, ?3, ?4)",
            params![session_id, hash, mime, data.len() as i64],
        )
        .unwrap();
    }
}

#[test]
fn fork_to_earlier_multi_agent_populated_session_with_new_and_same_worktree() {
    let mut fx = ForkFixture::new();
    let (repo, base_oid) = fx.init_repo("multi-agent-repo");
    let src_wt = fx.add_worktree(&repo, "ma-wt/src", "kettu/ma-src");
    let src_tip = fx.commit_file(&src_wt, "work.txt", "branched state\n", "work tip");
    fx.write_projects(json!([make_project(&repo, "MultiAgentRepo")]));

    // Target earlier writer (`claude-code`) has `forkSession: false`, proving `forkToEarlier`
    // creates a carried takeover session without requiring native SDK fork capability.
    fx.write_json(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": {
                "claude-code": { "init": { "capabilities": { "forkSession": false } } },
                "codex": { "init": { "capabilities": { "forkSession": true } } },
            }
        }),
    );
    fx.write_json(
        "state/agent-options.json",
        &json!({
            "version": 1,
            "agents": {
                "claude-code": {
                    "config": [{ "id": "mode", "name": "Mode", "category": "mode", "value": "plan" }]
                }
            }
        }),
    );

    let mut src = make_session(
        "src-ma",
        "codex",
        &repo,
        "Multi Agent Flow",
        Some(json!({
            "path": src_wt.to_string_lossy(),
            "branch": "kettu/ma-src",
            "base": "main",
            "baseOid": base_oid,
        })),
    );
    src["acpSessionId"] = json!("acp-codex-live");
    src["earlier"] = json!([{
        "agentId": "claude-code",
        "acpSessionId": "acp-claude-1",
        "endedAt": "e:4",
    }]);
    src["configDir"] = json!("/old/codex");
    src["model"] = json!("gpt-5");
    src["cache"] = json!({"lastRequestAt": 1000, "ttl": null});
    src["config"] = json!({"mode": "agent"});
    src["manualUnread"] = json!(true);
    src["remoteStartedBy"] = json!({"hostId": "remote-1", "sessionId": "rs-1"});
    src["folders"] = json!([repo.to_string_lossy()]);
    fx.write_sessions(json!([src]));

    let blob_hash = "d".repeat(64);
    seed_thread(
        &fx.profile,
        "src-ma",
        "codex",
        "acp-codex-live",
        &json!({"config": [{"id": "mode", "value": "agent"}]}),
        &[
            (
                0,
                "e:1",
                "user",
                json!({
                    "kind": "user",
                    "id": "e:1",
                    "agentRef": "ref-1",
                    "content": [
                        {"type": "text", "text": "start"},
                        {"type": "ref", "ref": {"kind": "image", "blob": blob_hash}}
                    ],
                    "quickReply": {"text": "draft", "pendingReply": true}
                }),
            ),
            (
                0,
                "t:1",
                "tool",
                json!({
                    "kind": "tool",
                    "id": "t:1",
                    "status": "in_progress",
                    "drawing": {"state": "drawing"},
                    "permission": {"id": "p1", "questions": [{"q": "ok?"}]}
                }),
            ),
            (
                0,
                "m:claude-1",
                "agent",
                json!({"kind": "agent", "id": "m:claude-1", "markdown": "claude answer", "streaming": true}),
            ),
            (
                0,
                "e:2",
                "subagent",
                json!({"kind": "subagent", "id": "e:2", "sessionId": "child-1"}),
            ),
            (
                0,
                "e:3",
                "turn_end",
                json!({"kind": "turn_end", "id": "e:3"}),
            ),
            (
                0,
                "e:4",
                "takeover",
                json!({"kind": "takeover", "id": "e:4", "agentId": "codex", "turns": 1, "omitted": 0, "carried": ""}),
            ),
            (
                6,
                "e:5",
                "user",
                json!({"kind": "user", "id": "e:5", "content": [{"type": "text", "text": "codex turn 1"}]}),
            ),
            (
                6,
                "m:codex-1",
                "agent",
                json!({"kind": "agent", "id": "m:codex-1", "markdown": "codex answer 1", "streaming": false}),
            ),
            (
                8,
                "e:6",
                "user",
                json!({"kind": "user", "id": "e:6", "content": [{"type": "text", "text": "codex turn 2"}]}),
            ),
            (
                8,
                "m:codex-2",
                "agent",
                json!({"kind": "agent", "id": "m:codex-2", "markdown": "codex answer 2", "streaming": false}),
            ),
        ],
        &[(blob_hash.as_str(), "image/png", b"\x89PNG".as_slice())],
    );

    // 1. Fork at earlier agent's reply (`m:claude-1`) with default `"new"` worktree.
    let anchor_a1 = message_anchor("src-ma", "m:claude-1");
    let reply = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-ma", "anchor": anchor_a1}),
            6_000,
        )
        .expect("forkToEarlier with new worktree");
    assert_eq!(reply["session"]["agentId"], "claude-code");
    assert_eq!(reply["session"]["worktree"]["state"], "setup");
    let fork_id = reply["session"]["id"].as_str().unwrap().to_owned();
    let new_wt_path = PathBuf::from(reply["session"]["worktree"]["path"].as_str().unwrap());
    assert_eq!(
        run_git(&new_wt_path, &["rev-parse", "HEAD"]).trim(),
        src_tip
    );

    let stored_sessions = fx.read_json("state/sessions.json");
    let fork_row = find_persisted_session(&stored_sessions, &fork_id);
    assert_eq!(fork_row["agentId"], "claude-code");
    assert_eq!(fork_row["acpSessionId"], "");
    assert_eq!(fork_row["worktree"]["pending"], true);
    assert_eq!(fork_row["startedOutside"], true);
    assert!(fork_row.get("earlier").is_none());
    assert!(fork_row.get("folders").is_none());
    assert!(fork_row.get("configDir").is_none());
    assert!(fork_row.get("model").is_none());
    assert!(fork_row.get("cache").is_none());
    assert!(fork_row.get("config").is_none());
    assert!(fork_row.get("manualUnread").is_none());
    assert!(fork_row.get("remoteStartedBy").is_none());

    let carry_eid = fork_row["carry"]["entryId"].as_str().unwrap().to_owned();
    assert!(!carry_eid.starts_with(FORK_CARRY_PREFIX));
    assert_eq!(fork_row["carry"]["fromTurn"], 1);

    let conn = rusqlite::Connection::open(fx.profile.join("state/threads.db")).unwrap();
    let thread = db::read_stored_thread(&conn, &fork_id).unwrap().unwrap();
    assert_eq!(thread.agent_id, "claude-code");
    assert_eq!(thread.acp_session_id, "");
    assert_eq!(thread.session_json["config"][0]["id"], "mode");
    assert_eq!(thread.session_json["config"][0]["value"], "plan");
    // Entries: u1, t1, a1, turn_end, appended takeover (subagent dropped, turn 2/3 excluded).
    assert_eq!(thread.entries.len(), 5);
    assert!(thread.entries[0].value.get("agentRef").is_none());
    assert_eq!(
        thread.entries[0].value["quickReply"],
        json!({"text": "draft"})
    );
    assert!(thread.entries[1].entry_id.starts_with("e:"));
    assert_eq!(thread.entries[1].value["status"], "cancelled");
    assert_eq!(thread.entries[1].value["drawing"]["state"], "left");
    assert!(thread.entries[1].value["permission"].is_null());
    assert_eq!(thread.entries[1].value["permissionResult"], "withdrawn");
    assert_eq!(thread.entries[1].value["questionEnd"], "interrupted");
    assert!(thread.entries[2].entry_id.starts_with("e:"));
    assert_eq!(thread.entries[2].value["streaming"], false);
    assert_eq!(thread.entries[3].kind, "turn_end");
    assert_eq!(thread.entries[4].kind, "takeover");
    assert_eq!(thread.entries[4].entry_id, carry_eid);
    assert_eq!(thread.entries[4].value["agentId"], "claude-code");
    assert_eq!(thread.entries[4].value["after"], thread.entries[2].entry_id);

    let blob_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM blobs WHERE session_id = ?1 AND hash = ?2",
            params![fork_id, blob_hash],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(blob_count, 1);
    drop(conn);

    // 2. Fork at `m:claude-1` with `worktree: "same"` shares source checkout with no pending flag.
    let same = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-ma", "anchor": anchor_a1, "worktree": "same"}),
            6_001,
        )
        .expect("forkToEarlier with same worktree");
    assert_eq!(same["session"]["agentId"], "claude-code");
    assert_eq!(same["session"]["worktree"]["state"], "ready");
    assert_eq!(
        path_key(
            same["session"]["worktree"]["path"].as_str().unwrap(),
            HOST_IS_WINDOWS
        ),
        path_key(&src_wt.to_string_lossy(), HOST_IS_WINDOWS)
    );

    // 3. Post-takeover replies (`m:codex-1`, `m:codex-2`) and whole-session fork require a live agent.
    let wt_list_before = run_git(&repo, &["worktree", "list", "--porcelain"]);
    for req in [
        json!({"action": "fork", "handle": "h-src-ma", "anchor": message_anchor("src-ma", "m:codex-1")}),
        json!({"action": "fork", "handle": "h-src-ma", "anchor": message_anchor("src-ma", "m:codex-2")}),
        json!({"action": "fork", "handle": "h-src-ma"}),
    ] {
        assert_eq!(fx.fork(req, 6_002), Err("agent_unavailable"));
    }
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );

    // 4. Disabled target writer in settings.json fails before creating any worktree.
    fx.write_json(
        "settings.json",
        &json!({"version": 1, "disabledAgents": ["claude-code"]}),
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-ma", "anchor": anchor_a1}),
            6_003,
        ),
        Err("agent_unavailable")
    );
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );
}

#[test]
fn fork_to_earlier_same_agent_before_takeover_and_recovered_carry_filters_earlier() {
    let mut fx = ForkFixture::new();
    let (repo, _) = fx.init_repo("roundtrip-repo");
    fx.write_projects(json!([make_project(&repo, "RoundtripRepo")]));

    let mut rt = make_session("src-rt", "claude-code", &repo, "Roundtrip", None);
    rt["acpSessionId"] = json!("acp-claude-2");
    rt["earlier"] = json!([
        {"agentId": "claude-code", "acpSessionId": "acp-claude-1", "endedAt": "e:3"},
        {"agentId": "codex", "acpSessionId": "acp-codex-1", "endedAt": "e:6"},
    ]);

    let mut rec = make_session("src-rec", "codex", &repo, "Recovered", None);
    rec["acpSessionId"] = json!("acp-codex-rec");
    rec["carry"] = json!({"entryId": "__recovered__", "fromTurn": 1});

    fx.write_sessions(json!([rt, rec]));

    seed_thread(
        &fx.profile,
        "src-rt",
        "claude-code",
        "acp-claude-2",
        &json!({"config": []}),
        &[
            (
                0,
                "e:1",
                "user",
                json!({"kind": "user", "id": "e:1", "content": []}),
            ),
            (
                0,
                "e:2",
                "agent",
                json!({"kind": "agent", "id": "e:2", "markdown": "turn 1 claude"}),
            ),
            (
                0,
                "e:3",
                "takeover",
                json!({"kind": "takeover", "id": "e:3", "agentId": "codex", "turns": 1, "omitted": 0, "carried": ""}),
            ),
            (
                3,
                "e:4",
                "user",
                json!({"kind": "user", "id": "e:4", "content": []}),
            ),
            (
                3,
                "e:5",
                "agent",
                json!({"kind": "agent", "id": "e:5", "markdown": "turn 2 codex"}),
            ),
            (
                3,
                "e:6",
                "takeover",
                json!({"kind": "takeover", "id": "e:6", "agentId": "claude-code", "turns": 2, "omitted": 0, "carried": ""}),
            ),
            (
                6,
                "e:7",
                "user",
                json!({"kind": "user", "id": "e:7", "content": []}),
            ),
            (
                6,
                "e:8",
                "agent",
                json!({"kind": "agent", "id": "e:8", "markdown": "turn 3 claude"}),
            ),
        ],
        &[],
    );
    seed_thread(
        &fx.profile,
        "src-rec",
        "codex",
        "acp-codex-rec",
        &json!({"config": []}),
        &[
            (
                0,
                "e:1",
                "user",
                json!({"kind": "user", "id": "e:1", "content": []}),
            ),
            (
                0,
                "e:2",
                "agent",
                json!({"kind": "agent", "id": "e:2", "markdown": "recovered reply"}),
            ),
        ],
        &[],
    );

    // 1. Same-agent reply (`e:2`, claude-code) before takeover boundary (`e:6`) -> local forkToEarlier.
    let f1 = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-rt", "anchor": message_anchor("src-rt", "e:2")}),
            7_000,
        )
        .expect("same-agent pre-boundary fork");
    let f1_id = f1["session"]["id"].as_str().unwrap();
    let s1 = fx.read_json("state/sessions.json");
    let f1_row = find_persisted_session(&s1, f1_id);
    assert_eq!(f1_row["agentId"], "claude-code");
    assert_eq!(f1_row["acpSessionId"], "");
    assert!(f1_row.get("earlier").is_none());

    // 2. Middle agent reply (`e:5`, codex) keeps only `e:3` in `earlier` with empty acpSessionId.
    let f2 = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-rt", "anchor": message_anchor("src-rt", "e:5")}),
            7_001,
        )
        .expect("middle-agent pre-boundary fork");
    let f2_id = f2["session"]["id"].as_str().unwrap();
    let s2 = fx.read_json("state/sessions.json");
    let f2_row = find_persisted_session(&s2, f2_id);
    assert_eq!(f2_row["agentId"], "codex");
    assert_eq!(
        f2_row["earlier"],
        json!([{"agentId": "claude-code", "acpSessionId": "", "endedAt": "e:3"}])
    );

    // 3. Post-boundary latest reply (`e:8`) requires live agent fork.
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-rt", "anchor": message_anchor("src-rt", "e:8")}),
            7_002,
        ),
        Err("agent_unavailable")
    );

    // 4. Session with `__recovered__` carry forks at its latest reply via `forkToEarlier`,
    // while whole-session fork without anchor requires a live agent.
    let frec = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-rec", "anchor": message_anchor("src-rec", "e:2")}),
            7_003,
        )
        .expect("recovered-carry reply fork");
    assert_eq!(frec["session"]["agentId"], "codex");
    assert_eq!(
        fx.fork(json!({"action": "fork", "handle": "h-src-rec"}), 7_004),
        Err("agent_unavailable")
    );
}

#[test]
fn fork_antigravity_populated_carried_routes_worktree_branch_recovery_and_native_guards() {
    let mut fx = ForkFixture::new();
    let (repo, base_oid) = fx.init_repo("agy-repo");
    let src_wt = fx.add_worktree(&repo, "agy-wt/src", "kettu/agy-src");
    let src_tip = fx.commit_file(&src_wt, "agy.txt", "agy branch commit\n", "agy commit");
    // Simulate a removed worktree folder whose branch was kept (`removed: "worktree"`).
    run_git(&repo, &["worktree", "remove", &src_wt.to_string_lossy()]);
    fx.write_projects(json!([make_project(&repo, "AgyRepo")]));

    let mut agy = make_session(
        "src-agy",
        "antigravity",
        &repo,
        "Agy Chat",
        Some(json!({
            "path": src_wt.to_string_lossy(),
            "branch": "kettu/agy-src",
            "base": "main",
            "baseOid": base_oid,
            "removed": "worktree",
        })),
    );
    agy["acpSessionId"] = json!("acp-agy-live");
    agy["model"] = json!("gemini-4-hydrogen");
    agy["config"] = json!({"mode": "plan"});
    fx.write_sessions(json!([agy]));

    let gen_img = fx
        .profile
        .join("generated-images")
        .join("src-agy")
        .join("pic.png");
    seed_thread(
        &fx.profile,
        "src-agy",
        "antigravity",
        "acp-agy-live",
        &json!({"config": [{"id": "model", "value": "gemini-4-hydrogen"}]}),
        &[
            (
                0,
                "e:1",
                "user",
                json!({"kind": "user", "id": "e:1", "content": []}),
            ),
            (
                0,
                "e:2",
                "agent",
                json!({"kind": "agent", "id": "e:2", "markdown": "turn 1 no msg id"}),
            ),
            (
                2,
                "e:3",
                "user",
                json!({"kind": "user", "id": "e:3", "content": []}),
            ),
            (
                2,
                "m:agy-2",
                "agent",
                json!({"kind": "agent", "id": "m:agy-2", "markdown": "turn 2 with msg id"}),
            ),
            (
                4,
                "e:4",
                "user",
                json!({"kind": "user", "id": "e:4", "content": []}),
            ),
            (
                4,
                "e:5",
                "tool",
                json!({
                    "kind": "tool",
                    "id": "e:5",
                    "drawing": {"state": "done"},
                    "locations": [{"path": gen_img.to_string_lossy()}]
                }),
            ),
            (
                4,
                "e:6",
                "agent",
                json!({"kind": "agent", "id": "e:6", "markdown": "turn 3 with drawing"}),
            ),
            (
                7,
                "e:7",
                "user",
                json!({"kind": "user", "id": "e:7", "content": []}),
            ),
            (
                7,
                "m:agy-4",
                "agent",
                json!({"kind": "agent", "id": "m:agy-4", "markdown": "latest turn"}),
            ),
        ],
        &[],
    );

    let wt_list_before = run_git(&repo, &["worktree", "list", "--porcelain"]);

    // 1. Without `agents.json` confirming `forkSession: true`, upstream Antigravity returns agent_unavailable.
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "e:2")}),
            8_000,
        ),
        Err("agent_unavailable")
    );
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );

    // 2. With `forkSession: true, forkAtMessage: true`:
    //    - `m:agy-2` (has messageId) requires live `session/fork` with ForkPoint.
    //    - `m:agy-4` (latest reply) requires live whole-session `session/fork`.
    //    - `worktree: "same"` on `removed: "worktree"` returns `operation_restricted`.
    //    - `e:2` (no messageId) forks locally via carried context and cuts a fresh worktree
    //      from the kept branch `refs/heads/kettu/agy-src`.
    fx.write_json(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": {
                "antigravity": {
                    "init": { "capabilities": { "forkSession": true, "forkAtMessage": true } }
                }
            }
        }),
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "m:agy-2")}),
            8_001,
        ),
        Err("agent_unavailable")
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "m:agy-4")}),
            8_002,
        ),
        Err("agent_unavailable")
    );
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "e:2"), "worktree": "same"}),
            8_003,
        ),
        Err(RESTRICTED)
    );
    // Drawing referencing `generated-images` fails with operation_restricted before creating any worktree.
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "e:6")}),
            8_004,
        ),
        Err(RESTRICTED)
    );
    assert_eq!(
        run_git(&repo, &["worktree", "list", "--porcelain"]),
        wt_list_before
    );

    let f_e2 = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "e:2")}),
            8_005,
        )
        .expect("agy earlier reply without messageId forks locally from kept branch");
    let f_e2_id = f_e2["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(f_e2["session"]["worktree"]["state"], "setup");
    let f_e2_wt = PathBuf::from(f_e2["session"]["worktree"]["path"].as_str().unwrap());
    assert_eq!(run_git(&f_e2_wt, &["rev-parse", "HEAD"]).trim(), src_tip);
    assert!(f_e2_wt.join("agy.txt").is_file());

    let s = fx.read_json("state/sessions.json");
    let f_e2_row = find_persisted_session(&s, &f_e2_id);
    assert_eq!(f_e2_row["model"], "gemini-4-hydrogen");
    assert_eq!(f_e2_row["config"]["mode"], "plan");
    assert!(f_e2_row["worktree"].get("removed").is_none());
    assert!(
        f_e2_row["carry"]["entryId"]
            .as_str()
            .unwrap()
            .starts_with(FORK_CARRY_PREFIX)
    );

    // 3. With `forkSession: true, forkAtMessage: false` + zh-CN locale:
    //    `m:agy-2` degrades to local carried fork with zh-CN notice & title; re-forking the
    //    pending carried fork keeps exactly one notice without duplication.
    fx.write_json(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": {
                "antigravity": {
                    "init": { "capabilities": { "forkSession": true, "forkAtMessage": false } }
                }
            }
        }),
    );
    fx.write_json(
        "settings.json",
        &json!({"version": 1, "general": {"language": "zh-CN"}}),
    );
    let f_m2 = fx
        .fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "m:agy-2")}),
            8_006,
        )
        .expect("agy forkAtMessage=false degrades m:agy-2 to carried fork");
    assert_eq!(f_m2["session"]["title"], "Agy Chat（副本）");
    let f_m2_id = f_m2["session"]["id"].as_str().unwrap().to_owned();

    // Latest reply still requires live whole-session fork even when forkAtMessage is false.
    assert_eq!(
        fx.fork(
            json!({"action": "fork", "handle": "h-src-agy", "anchor": message_anchor("src-agy", "m:agy-4")}),
            8_007,
        ),
        Err("agent_unavailable")
    );

    // Re-fork the pending carried fork without anchor (using `same` after clearing pending).
    let mut sessions_val = fx.read_json("state/sessions.json");
    for row in sessions_val["sessions"].as_array_mut().unwrap() {
        if row["id"].as_str() == Some(f_m2_id.as_str()) {
            row["worktree"].as_object_mut().unwrap().remove("pending");
        }
    }
    fx.write_json("state/sessions.json", &sessions_val);
    fx.sessions.push((f_m2_id.clone(), "h-f-m2".to_owned()));

    let refork = fx
        .fork(
            json!({"action": "fork", "handle": "h-f-m2", "worktree": "same"}),
            8_008,
        )
        .expect("re-fork pending carried fork");
    assert_eq!(refork["session"]["title"], "Agy Chat（副本 1）");
    let refork_id = refork["session"]["id"].as_str().unwrap().to_owned();
    let conn = rusqlite::Connection::open(fx.profile.join("state/threads.db")).unwrap();
    let refork_thread = db::read_stored_thread(&conn, &refork_id).unwrap().unwrap();
    let notices: Vec<_> = refork_thread
        .entries
        .iter()
        .filter(|e| e.kind == "notice")
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "re-fork must not duplicate carried notice"
    );
    assert_eq!(notices[0].value["title"], FORK_CARRIED_TITLE_ZH);
    assert_eq!(
        refork_thread.session_json["config"][0]["value"],
        "gemini-4-hydrogen"
    );
}

#[test]
fn fork_handles_missing_threads_data_cleanly() {
    let mut fx = ForkFixture::new();
    let (repo, _) = fx.init_repo("missing-threads-repo");
    fx.write_projects(json!([make_project(&repo, "MissingThreadsRepo")]));

    let local_empty = make_session("src-empty", "antigravity", &repo, "Empty Local", None);
    let mut upstream_missing = make_session("src-up", "antigravity", &repo, "Upstream", None);
    upstream_missing["acpSessionId"] = json!("acp-missing-thread");
    fx.write_sessions(json!([local_empty, upstream_missing]));

    assert!(!fx.profile.join("state/threads.db").exists());

    // 1. Forking an empty local session without threads.db succeeds cleanly.
    let forked = fx
        .fork(json!({"action": "fork", "handle": "h-src-empty"}), 9_000)
        .expect("empty local fork without threads.db");
    assert_eq!(forked["session"]["title"], "Empty Local (fork)");

    // 2. Requesting an anchor when thread entries are missing returns invalid_entry.
    assert_eq!(
        fx.fork(
            json!({
                "action": "fork",
                "handle": "h-src-empty",
                "anchor": message_anchor("src-empty", "e:1"),
            }),
            9_001,
        ),
        Err("invalid_entry")
    );

    // 3. Forking an upstream session with missing thread row returns conflict.
    assert_eq!(
        fx.fork(json!({"action": "fork", "handle": "h-src-up"}), 9_002),
        Err("conflict")
    );
}
