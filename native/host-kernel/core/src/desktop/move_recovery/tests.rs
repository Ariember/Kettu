use super::*;
use rusqlite::{Connection, params};

fn canon(path: &Path) -> String {
    fs_safe::canonical_existing_dir(path.to_str().unwrap())
        .unwrap_or_else(|| path.to_str().unwrap().to_owned())
}

fn write_json(path: &Path, val: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(
        path,
        format!("{}\n", serde_json::to_string_pretty(val).unwrap()),
    )
    .unwrap();
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

struct SeededProfile {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    from: String,
    to: String,
    sibling: String,
}

impl SeededProfile {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = PathBuf::from(canon(dir.path()));
        let profile = root.join("Oinas");
        let from_dir = root.join("code").join("proj");
        let to_dir = root.join("moved").join("proj new");
        let sibling_dir = root.join("code").join("proj-2");
        fs::create_dir_all(profile.join("state")).unwrap();
        fs::create_dir_all(&from_dir).unwrap();
        fs::create_dir_all(&to_dir).unwrap();
        fs::create_dir_all(&sibling_dir).unwrap();

        let from = canon(&from_dir);
        let to = canon(&to_dir);
        let sibling = canon(&sibling_dir);
        let nested = Path::new(&from).join("packages").join("sub");
        let nested_str = nested.to_str().unwrap().to_owned();
        let said = format!("{from}/src/a.ts is done");

        write_json(
            &profile.join("state").join("projects.json"),
            &json!({
                "version": 1,
                "pinnedProjectOrder": [from, sibling],
                "projects": [
                    {
                        "path": from,
                        "name": "proj",
                        "addedAt": 10,
                        "lastOpenedAt": 10,
                        "order": 0
                    },
                    {
                        "path": sibling,
                        "name": "proj-2",
                        "addedAt": 11,
                        "lastOpenedAt": 11,
                        "order": 1
                    },
                    {
                        "path": nested_str,
                        "name": "sub",
                        "addedAt": 12,
                        "lastOpenedAt": 12,
                        "order": 2
                    }
                ]
            }),
        );
        write_json(
            &profile.join("state").join("sessions.json"),
            &json!({
                "version": 1,
                "sessions": [
                    {
                        "id": "s1",
                        "agentId": "codex",
                        "acpSessionId": "acp-1",
                        "projectPath": from,
                        "title": from,
                        "origin": "user",
                        "description": null,
                        "parentId": null,
                        "branch": null,
                        "createdAt": 1,
                        "updatedAt": 10,
                        "lastViewedAt": 10,
                        "role": {"title": "Dev", "instructions": said}
                    },
                    {
                        "id": "s2",
                        "agentId": "codex",
                        "acpSessionId": "acp-2",
                        "projectPath": sibling,
                        "title": "Other",
                        "origin": "user",
                        "description": null,
                        "parentId": null,
                        "branch": null,
                        "createdAt": 2,
                        "updatedAt": 10,
                        "lastViewedAt": 10
                    }
                ]
            }),
        );
        write_json(
            &profile.join("state").join("routines.json"),
            &json!({
                "version": 1,
                "routines": [{"id": "r1", "name": "Nightly", "projectPath": from, "prompt": from}]
            }),
        );
        write_json(
            &profile.join("state").join("project-mcp.json"),
            &json!({
                "version": 3,
                "folders": {
                    path_key(&from, HOST_IS_WINDOWS): {
                        "servers": {"yes": true, "no": false}
                    }
                }
            }),
        );
        write_json(
            &profile.join("state").join("dispatches.json"),
            &json!({"version": 1, "items": [{"projectPath": from}]}),
        );
        write_json(
            &profile.join("bots").join("bot-1").join("bot.json"),
            &json!({
                "id": "bot-1",
                "targets": [
                    {"hostId": null, "projects": [{"path": from}]},
                    {"hostId": "remote-1", "projects": [{"path": from}]}
                ]
            }),
        );
        write_json(
            &profile.join("settings.json"),
            &json!({
                "version": 1,
                "marketplace": {
                    "mcp": [{"id": "m1", "projects": {"paths": [from]}}],
                    "skills": [{
                        "id": "sk1",
                        "source": "local",
                        "origin": Path::new(&from).join("skills").to_str().unwrap(),
                        "projects": {"paths": [from]}
                    }]
                }
            }),
        );

        let src_mem = profile
            .join("memory")
            .join("projects")
            .join(rewrite::project_memory_dir_name(&from, HOST_IS_WINDOWS));
        write_json(
            &src_mem.join("project.json"),
            &json!({"version": 1, "path": from}),
        );
        fs::write(
            src_mem.join("MEMORY.md"),
            "# Project memory: proj\n\n- [One](one.md)\n",
        )
        .unwrap();
        fs::write(src_mem.join("one.md"), "the fact").unwrap();

        let threads = Connection::open(profile.join("state").join("threads.db")).unwrap();
        threads
            .execute_batch(
                "PRAGMA user_version = 20;
                 CREATE TABLE threads (
                   session_id TEXT PRIMARY KEY,
                   agent_id TEXT NOT NULL,
                   acp_session_id TEXT NOT NULL,
                   session_json TEXT NOT NULL,
                   next_pos INTEGER NOT NULL,
                   updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE artifacts (id TEXT PRIMARY KEY, project TEXT NOT NULL);
                 CREATE TABLE workflow_tasks (task_id TEXT PRIMARY KEY, project_path TEXT NOT NULL, json TEXT NOT NULL);
                 CREATE TABLE autofix_watches (pr_url TEXT PRIMARY KEY, project_path TEXT NOT NULL);",
            )
            .unwrap();
        threads
            .execute(
                "INSERT INTO threads VALUES ('s1', 'codex', 'acp-1', ?1, 0, 10)",
                params![json!({"projectPath": from, "title": from}).to_string()],
            )
            .unwrap();
        threads
            .execute(
                "INSERT INTO artifacts VALUES ('a1', ?1), ('a2', ?2)",
                params![from, sibling],
            )
            .unwrap();
        threads
            .execute(
                "INSERT INTO workflow_tasks VALUES ('t1', ?1, ?2)",
                params![
                    from,
                    json!({"projectPath": from, "rounds": [{"hostId": "h", "cwd": from}]})
                        .to_string()
                ],
            )
            .unwrap();
        threads
            .execute(
                "INSERT INTO autofix_watches VALUES ('pr1', ?1)",
                params![from],
            )
            .unwrap();
        drop(threads);

        let usage = Connection::open(profile.join("state").join("usage.db")).unwrap();
        usage
            .execute_batch(
                "CREATE TABLE usage (key TEXT PRIMARY KEY, project TEXT) STRICT, WITHOUT ROWID;
                 CREATE TABLE buckets (
                   quarter INTEGER, source TEXT, agent_id TEXT, model TEXT, project TEXT,
                   reported INTEGER, rows INTEGER NOT NULL, cost REAL NOT NULL,
                   PRIMARY KEY (quarter, source, agent_id, model, project, reported)
                 ) STRICT, WITHOUT ROWID;",
            )
            .unwrap();
        usage
            .execute(
                "INSERT INTO usage VALUES ('u1', ?1), ('u2', NULL)",
                params![from],
            )
            .unwrap();
        usage
            .execute(
                "INSERT INTO buckets VALUES (1, 'kettu', 'c', 'm', ?1, 0, 2, 1.5), (1, 'kettu', 'c', 'm', ?2, 0, 3, 0.5)",
                params![from, to],
            )
            .unwrap();
        drop(usage);

        let bots = Connection::open(profile.join("state").join("bots.db")).unwrap();
        bots.execute_batch("CREATE TABLE requests (id TEXT PRIMARY KEY, json TEXT NOT NULL)")
            .unwrap();
        bots.execute(
            "INSERT INTO requests VALUES ('q1', ?1)",
            params![json!({"projectPath": from}).to_string()],
        )
        .unwrap();
        drop(bots);

        Self {
            _dir: dir,
            profile,
            from,
            to,
            sibling,
        }
    }

    fn write_request(&self, id: &str, from: &str, to: &str, at: u64) {
        write_json(
            &self.profile.join("state").join("project-move-request.json"),
            &json!({"id": id, "from": from, "to": to, "at": at}),
        );
    }
}

#[test]
fn normal_profiles_take_no_actions() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("Oinas");
    assert_eq!(recover(&missing, 1000), Ok(()));
    assert!(!missing.exists());

    fs::create_dir(&missing).unwrap();
    assert_eq!(recover(&missing, 1000), Ok(()));
    assert!(!missing.join("state").exists());

    let seeded = SeededProfile::new();
    let before = fs::read(seeded.profile.join("state").join("projects.json")).unwrap();
    assert_eq!(recover(&seeded.profile, 1000), Ok(()));
    assert_eq!(
        fs::read(seeded.profile.join("state").join("projects.json")).unwrap(),
        before
    );
    assert!(
        !seeded
            .profile
            .join("state")
            .join("project-move-result.json")
            .exists()
    );
}

#[test]
fn executes_pending_request_with_colliding_memory_and_databases() {
    let s = SeededProfile::new();
    let dst_mem = s
        .profile
        .join("memory")
        .join("projects")
        .join(rewrite::project_memory_dir_name(&s.to, HOST_IS_WINDOWS));
    write_json(
        &dst_mem.join("project.json"),
        &json!({"version": 1, "path": s.to}),
    );
    fs::write(
        dst_mem.join("MEMORY.md"),
        "# Project memory: proj new\n\n- [Existing](one.md)\n",
    )
    .unwrap();
    fs::write(dst_mem.join("one.md"), "existing fact").unwrap();

    s.write_request("move-1", &s.from, &s.to, 42);
    assert_eq!(recover(&s.profile, 1000), Ok(()));

    assert!(
        !s.profile
            .join("state")
            .join("project-move-request.json")
            .exists()
    );
    assert!(!s.profile.join("state").join("project-move").exists());

    let result = read_json(&s.profile.join("state").join("project-move-result.json"));
    assert_eq!(result["id"], "move-1");
    assert_eq!(result["ok"], true);
    assert_eq!(result["from"], s.from);
    assert_eq!(result["to"], s.to);

    let moves = read_json(&s.profile.join("state").join("project-moves.json"));
    assert_eq!(moves["version"], 1);
    assert_eq!(moves["moves"][0]["id"], "move-1");

    let projects = read_json(&s.profile.join("state").join("projects.json"));
    assert_eq!(projects["projects"][0]["path"], s.to);
    assert_eq!(projects["projects"][0]["name"], "proj new");
    assert_eq!(projects["projects"][1]["path"], s.sibling);
    assert_eq!(
        projects["projects"][2]["path"],
        Path::new(&s.to)
            .join("packages")
            .join("sub")
            .to_str()
            .unwrap()
    );

    let sessions = read_json(&s.profile.join("state").join("sessions.json"));
    assert_eq!(sessions["sessions"][0]["projectPath"], s.to);
    assert_eq!(sessions["sessions"][0]["folderMoved"], true);
    assert_eq!(sessions["sessions"][0]["title"], s.from);
    assert_eq!(sessions["sessions"][1]["projectPath"], s.sibling);
    assert!(sessions["sessions"][1].get("folderMoved").is_none());

    let routines = read_json(&s.profile.join("state").join("routines.json"));
    assert_eq!(routines["routines"][0]["projectPath"], s.to);
    assert_eq!(routines["routines"][0]["prompt"], s.from);

    let mcp = read_json(&s.profile.join("state").join("project-mcp.json"));
    assert!(
        mcp["folders"]
            .get(path_key(&s.from, HOST_IS_WINDOWS))
            .is_none()
    );
    assert_eq!(
        mcp["folders"][path_key(&s.to, HOST_IS_WINDOWS)]["servers"],
        json!({"no": false})
    );

    let dispatches = read_json(&s.profile.join("state").join("dispatches.json"));
    assert_eq!(dispatches["items"][0]["projectPath"], s.from);

    let bot = read_json(&s.profile.join("bots").join("bot-1").join("bot.json"));
    assert_eq!(bot["targets"][0]["projects"][0]["path"], s.to);
    assert_eq!(bot["targets"][1]["projects"][0]["path"], s.from);

    let settings = read_json(&s.profile.join("settings.json"));
    assert_eq!(
        settings["marketplace"]["mcp"][0]["projects"]["paths"],
        json!([s.to])
    );
    assert_eq!(settings["projectMoves"], json!(["move-1"]));

    // Colliding memory folder merged cleanly without losing either entry.
    assert_eq!(
        fs::read_to_string(dst_mem.join("one.md")).unwrap(),
        "existing fact"
    );
    assert_eq!(
        fs::read_to_string(dst_mem.join("one-2.md")).unwrap(),
        "the fact"
    );
    let merged_idx = fs::read_to_string(dst_mem.join("MEMORY.md")).unwrap();
    assert!(merged_idx.contains("- [Existing](one.md)"));
    assert!(merged_idx.contains("- [One](one-2.md)"));
    assert_eq!(
        fs::read_dir(s.profile.join("memory").join("projects"))
            .unwrap()
            .count(),
        1
    );

    // All three databases updated and tagged with move-1.
    let threads = Connection::open(s.profile.join("state").join("threads.db")).unwrap();
    let art: String = threads
        .query_row("SELECT project FROM artifacts WHERE id = 'a1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(art, s.to);
    let task_json: String = threads
        .query_row(
            "SELECT json FROM workflow_tasks WHERE task_id = 't1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let task_val: Value = serde_json::from_str(&task_json).unwrap();
    assert_eq!(task_val["projectPath"], s.to);
    assert_eq!(task_val["rounds"][0]["cwd"], s.from);

    let usage = Connection::open(s.profile.join("state").join("usage.db")).unwrap();
    let (rows, cost): (i64, f64) = usage
        .query_row(
            "SELECT rows, cost FROM buckets WHERE project = ?1",
            params![s.to],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(rows, 5);
    assert!((cost - 2.0).abs() < 1e-9);

    let bots = Connection::open(s.profile.join("state").join("bots.db")).unwrap();
    let req_json: String = bots
        .query_row("SELECT json FROM requests WHERE id = 'q1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&req_json).unwrap()["projectPath"],
        s.to
    );

    // Cold catalog loads cleanly after recovery.
    let cat = crate::desktop::catalog::catalog(&s.profile).unwrap();
    assert_eq!(cat["op"], "catalog");
}

#[test]
fn settles_refused_request_without_mutating_stores() {
    let s = SeededProfile::new();
    let before_projects = fs::read(s.profile.join("state").join("projects.json")).unwrap();
    let missing_dest = s.profile.join("does-not-exist");
    s.write_request("move-refuse", &s.from, missing_dest.to_str().unwrap(), 99);
    assert_eq!(recover(&s.profile, 1000), Ok(()));

    assert!(
        !s.profile
            .join("state")
            .join("project-move-request.json")
            .exists()
    );
    assert_eq!(
        fs::read(s.profile.join("state").join("projects.json")).unwrap(),
        before_projects
    );
    let result = read_json(&s.profile.join("state").join("project-move-result.json"));
    assert_eq!(result["id"], "move-refuse");
    assert_eq!(result["ok"], false);
    assert!(result["error"].as_str().unwrap().contains("missing"));
}

#[test]
fn recovery_rejects_deleting_settings_or_indexes_even_with_backups() {
    let s = SeededProfile::new();
    let state = s.profile.join("state");
    let work = state.join("project-move");
    fs::create_dir_all(work.join("old")).unwrap();
    for file in [
        s.profile.join("settings.json"),
        state.join("projects.json"),
        state.join("sessions.json"),
    ] {
        let original = fs::read(&file).unwrap();
        fs::write(work.join("old/0"), &original).unwrap();
        let marker = work.join("plan.json");
        write_json(
            &marker,
            &json!({
                "version":1, "id":"bad-remove", "data":{"from":s.from, "to":s.to},
                "ops":[{"kind":"remove","file":file,"staged":null,"backup":"old/0"}]
            }),
        );
        assert_eq!(recover(&s.profile, 1000), Err(ERR_RESTRICTED));
        assert_eq!(fs::read(&file).unwrap(), original);
        assert_eq!(fs::read(work.join("old/0")).unwrap(), original);
        assert!(marker.exists());
    }
}

#[test]
fn memory_removal_needs_a_matching_log_and_the_original_copy() {
    let s = SeededProfile::new();
    let state = s.profile.join("state");
    let work = state.join("project-move");
    fs::create_dir_all(work.join("old")).unwrap();
    let moves = state.join("project-moves.json");
    let staged = state.join("project-moves.json.kettu-move");
    let source = s
        .profile
        .join("memory/projects")
        .join(rewrite::project_memory_dir_name(&s.from, HOST_IS_WINDOWS))
        .join("one.md");
    let mut plan = json!({
        "version":1, "id":"memory", "data":{"from":s.from,"to":s.to},
        "ops":[
            {"kind":"write","file":moves,"staged":staged,"backup":null},
            {"kind":"remove","file":source,"staged":null,"backup":null}
        ]
    });
    let marker = work.join("plan.json");
    write_json(
        &staged,
        &json!({"version":1,"moves":[{"id":"memory","from":s.from,"to":s.to,"at":1}]}),
    );
    write_json(&marker, &plan);
    assert_eq!(recover(&s.profile, 1000), Err(ERR_RECOVERY));
    plan["ops"][1]["backup"] = json!("old/1");
    write_json(&marker, &plan);
    fs::write(work.join("old/1"), "stale").unwrap();
    assert_eq!(recover(&s.profile, 1000), Err(ERR_RECOVERY));
    fs::copy(&source, work.join("old/1")).unwrap();
    write_json(&staged, &json!({"version":1,"moves":[]}));
    assert_eq!(recover(&s.profile, 1000), Err(ERR_RECOVERY));
    assert_eq!(fs::read_to_string(&source).unwrap(), "the fact");
    assert!(!moves.exists());
    assert!(marker.exists() && staged.exists());
}

#[test]
fn completes_interrupted_plan_and_partially_committed_databases() {
    let s = SeededProfile::new();
    let state = s.profile.join("state");
    let work = state.join("project-move");
    let old = work.join("old");
    fs::create_dir_all(&old).unwrap();

    let proj_file = state.join("projects.json");
    let moves_file = state.join("project-moves.json");
    let orig_projects = fs::read(&proj_file).unwrap();
    fs::write(old.join("1"), &orig_projects).unwrap();

    // Op 0 (project-moves.json) already renamed before crash; Op 1 (projects.json) still staged.
    write_json(
        &moves_file,
        &json!({"version": 1, "moves": [{"id": "plan-1", "from": s.from, "to": s.to, "at": 7}]}),
    );
    let mut moved_proj = read_json(&proj_file);
    moved_proj["projects"][0]["path"] = json!(s.to);
    moved_proj["projects"][0]["name"] = json!("proj new");
    let staged_proj = PathBuf::from(format!("{}.kettu-move", proj_file.to_str().unwrap()));
    write_json(&staged_proj, &moved_proj);

    // Simulate threads.db already committed before crash while usage.db and bots.db have not.
    {
        let threads = Connection::open(state.join("threads.db")).unwrap();
        threads
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS project_moves (id TEXT PRIMARY KEY NOT NULL)",
            )
            .unwrap();
        threads
            .execute("INSERT INTO project_moves (id) VALUES ('plan-1')", [])
            .unwrap();
        threads
            .execute(
                "UPDATE artifacts SET project = ?1 WHERE id = 'a1'",
                params![s.to],
            )
            .unwrap();
    }

    let plan = json!({
        "version": 1,
        "id": "plan-1",
        "ops": [
            {
                "kind": "write",
                "file": moves_file.to_str().unwrap(),
                "staged": format!("{}.kettu-move", moves_file.to_str().unwrap()),
                "backup": null
            },
            {
                "kind": "write",
                "file": proj_file.to_str().unwrap(),
                "staged": staged_proj.to_str().unwrap(),
                "backup": "old/1"
            }
        ],
        "data": {"from": s.from, "to": s.to}
    });
    write_json(&work.join("intent.json"), &plan);
    write_json(&work.join("plan.json"), &plan);
    s.write_request("plan-1", &s.from, &s.to, 7);

    assert_eq!(recover(&s.profile, 1000), Ok(()));
    assert!(!work.exists());
    assert!(!state.join("project-move-request.json").exists());
    assert!(!staged_proj.exists());
    assert_eq!(read_json(&proj_file)["projects"][0]["path"], s.to);
    assert_eq!(
        read_json(&state.join("project-move-result.json"))["ok"],
        true
    );
    assert_eq!(
        read_json(&s.profile.join("settings.json"))["projectMoves"],
        json!(["plan-1"])
    );

    // usage.db and bots.db were finished too.
    let usage = Connection::open(state.join("usage.db")).unwrap();
    let merged: i64 = usage
        .query_row(
            "SELECT rows FROM buckets WHERE project = ?1",
            params![s.to],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(merged, 5);
    let bots = Connection::open(state.join("bots.db")).unwrap();
    let req_json: String = bots
        .query_row("SELECT json FROM requests WHERE id = 'q1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&req_json).unwrap()["projectPath"],
        s.to
    );
}

#[test]
fn finishes_interrupted_undo_and_restores_original_files() {
    let s = SeededProfile::new();
    let state = s.profile.join("state");
    let work = state.join("project-move");
    let old = work.join("old");
    fs::create_dir_all(&old).unwrap();

    let proj_file = state.join("projects.json");
    let moves_file = state.join("project-moves.json");
    let orig_projects = fs::read(&proj_file).unwrap();
    fs::write(old.join("1"), &orig_projects).unwrap();

    // Simulate both ops already applied before revert started.
    write_json(
        &moves_file,
        &json!({"version": 1, "moves": [{"id": "undo-1", "from": s.from, "to": s.to, "at": 8}]}),
    );
    write_json(&proj_file, &json!({"version": 1, "projects": []}));

    let undo = json!({
        "version": 1,
        "id": "undo-1",
        "ops": [
            {
                "kind": "write",
                "file": moves_file.to_str().unwrap(),
                "staged": format!("{}.kettu-move", moves_file.to_str().unwrap()),
                "backup": null
            },
            {
                "kind": "write",
                "file": proj_file.to_str().unwrap(),
                "staged": format!("{}.kettu-move", proj_file.to_str().unwrap()),
                "backup": "old/1"
            }
        ],
        "data": {"from": s.from, "to": s.to}
    });
    write_json(&work.join("undo.json"), &undo);
    s.write_request("undo-1", &s.from, &s.to, 8);

    assert_eq!(recover(&s.profile, 1000), Ok(()));
    assert!(!work.exists());
    assert!(!moves_file.exists());
    assert!(!state.join("project-move-request.json").exists());
    assert_eq!(fs::read(&proj_file).unwrap(), orig_projects);
    let result = read_json(&state.join("project-move-result.json"));
    assert_eq!(result["id"], "undo-1");
    assert_eq!(result["ok"], false);
}

#[test]
fn cleans_done_undone_and_intent_markers() {
    let s = SeededProfile::new();
    let state = s.profile.join("state");
    let work = state.join("project-move");
    let proj_file = state.join("projects.json");
    let orig_projects = fs::read(&proj_file).unwrap();

    // 1. intent.json alone discards staged file and leaves projects.json untouched.
    fs::create_dir_all(work.join("old")).unwrap();
    let staged_proj = PathBuf::from(format!("{}.kettu-move", proj_file.to_str().unwrap()));
    fs::write(&staged_proj, "{}").unwrap();
    write_json(
        &work.join("intent.json"),
        &json!({
            "version": 1,
            "id": "int-1",
            "ops": [{
                "kind": "write",
                "file": proj_file.to_str().unwrap(),
                "staged": staged_proj.to_str().unwrap(),
                "backup": "old/0"
            }]
        }),
    );
    assert_eq!(recover(&s.profile, 1000), Ok(()));
    assert!(!work.exists());
    assert!(!staged_proj.exists());
    assert_eq!(fs::read(&proj_file).unwrap(), orig_projects);

    // 2. done.json cleans up and settles matching request as ok.
    fs::create_dir_all(work.join("old")).unwrap();
    fs::write(work.join("old").join("0"), &orig_projects).unwrap();
    write_json(
        &work.join("done.json"),
        &json!({
            "version": 1,
            "id": "done-1",
            "ops": [{
                "kind": "write",
                "file": proj_file.to_str().unwrap(),
                "staged": staged_proj.to_str().unwrap(),
                "backup": "old/0"
            }],
            "data": {"from": s.from, "to": s.to}
        }),
    );
    s.write_request("done-1", &s.from, &s.to, 50);
    assert_eq!(recover(&s.profile, 1000), Ok(()));
    assert!(!work.exists());
    assert!(!state.join("project-move-request.json").exists());
    assert_eq!(
        read_json(&state.join("project-move-result.json"))["ok"],
        true
    );
}

#[test]
fn rejects_untrusted_corrupt_or_contradictory_markers_and_preserves_evidence() {
    let s = SeededProfile::new();
    let state = s.profile.join("state");
    let proj_file = state.join("projects.json");
    let orig_projects = fs::read(&proj_file).unwrap();

    // 1. Malformed request JSON is rejected and preserved untouched.
    let req_path = state.join("project-move-request.json");
    fs::write(&req_path, "{ broken").unwrap();
    assert_eq!(recover(&s.profile, 1000), Err("recovery_required"));
    assert_eq!(fs::read_to_string(&req_path).unwrap(), "{ broken");

    // 2. Relative path in request is rejected and preserved untouched.
    write_json(
        &req_path,
        &json!({"id": "r1", "from": "../escape", "to": s.to, "at": 1}),
    );
    assert_eq!(recover(&s.profile, 1000), Err("operation_restricted"));
    assert!(req_path.exists());
    fs::remove_file(&req_path).unwrap();

    // 3. Forged plan.json targeting a file outside profile is rejected before any side effects.
    let work = state.join("project-move");
    let outside = s.profile.parent().unwrap().join("outside.json");
    fs::write(&outside, "secret").unwrap();
    fs::create_dir_all(work.join("old")).unwrap();
    fs::write(work.join("old").join("0"), "old").unwrap();
    let outside_staged = PathBuf::from(format!("{}.kettu-move", outside.to_str().unwrap()));
    fs::write(&outside_staged, "evil").unwrap();
    write_json(
        &work.join("plan.json"),
        &json!({
            "version": 1,
            "id": "evil-1",
            "ops": [{
                "kind": "write",
                "file": outside.to_str().unwrap(),
                "staged": outside_staged.to_str().unwrap(),
                "backup": "old/0"
            }],
            "data": {"from": s.from, "to": s.to}
        }),
    );
    assert_eq!(recover(&s.profile, 1000), Err("operation_restricted"));
    assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");
    assert!(work.join("plan.json").exists());
    fs::remove_dir_all(&work).unwrap();

    // 4. Forged plan.json lacking backup evidence in old/ is rejected and preserved.
    fs::create_dir_all(work.join("old")).unwrap();
    write_json(
        &work.join("plan.json"),
        &json!({
            "version": 1,
            "id": "missing-bak",
            "ops": [{
                "kind": "write",
                "file": proj_file.to_str().unwrap(),
                "staged": format!("{}.kettu-move", proj_file.to_str().unwrap()),
                "backup": "old/0"
            }],
            "data": {"from": s.from, "to": s.to}
        }),
    );
    assert_eq!(recover(&s.profile, 1000), Err("recovery_required"));
    assert!(work.join("plan.json").exists());
    assert_eq!(fs::read(&proj_file).unwrap(), orig_projects);
    fs::remove_dir_all(&work).unwrap();

    // 5. Forged undo.json attempting to delete projects.json via backup: null is rejected.
    fs::create_dir_all(work.join("old")).unwrap();
    write_json(
        &work.join("undo.json"),
        &json!({
            "version": 1,
            "id": "forged-undo",
            "ops": [{
                "kind": "write",
                "file": proj_file.to_str().unwrap(),
                "staged": format!("{}.kettu-move", proj_file.to_str().unwrap()),
                "backup": null
            }]
        }),
    );
    assert_eq!(recover(&s.profile, 1000), Err("recovery_required"));
    assert_eq!(fs::read(&proj_file).unwrap(), orig_projects);
    assert!(work.join("undo.json").exists());
    fs::remove_dir_all(&work).unwrap();

    // 6. Conflicting plan.json + undo.json markers are rejected and preserved.
    fs::create_dir_all(work.join("old")).unwrap();
    let sample = json!({
        "version": 1,
        "id": "both-1",
        "ops": [{
            "kind": "write",
            "file": proj_file.to_str().unwrap(),
            "staged": format!("{}.kettu-move", proj_file.to_str().unwrap()),
            "backup": "old/0"
        }],
        "data": {"from": s.from, "to": s.to}
    });
    write_json(&work.join("plan.json"), &sample);
    write_json(&work.join("undo.json"), &sample);
    assert_eq!(recover(&s.profile, 1000), Err("recovery_required"));
    assert!(work.join("plan.json").exists());
    assert!(work.join("undo.json").exists());
}
