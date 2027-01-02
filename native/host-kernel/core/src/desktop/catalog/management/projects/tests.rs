use super::*;
use rusqlite::{Connection, params};

fn canon(path: &Path) -> String {
    repositories::canonicalize_existing_dir(path.to_str().unwrap())
        .unwrap_or_else(|| path.to_str().unwrap().to_owned())
}

fn minimal_png() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0, 1]);
    bytes
}

struct Fixture {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    primary: String,
    manager: Management,
    handles: Vec<(String, String)>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = PathBuf::from(canon(dir.path()));
        let state = profile.join("state");
        let primary_dir = profile.join("alpha");
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&primary_dir).unwrap();
        let primary = canon(&primary_dir);
        fs::write(
            state.join("projects.json"),
            json!({
                "version": 1,
                "projects": [{
                    "name": "alpha",
                    "path": primary,
                    "addedAt": 10,
                    "lastOpenedAt": 10
                }]
            })
            .to_string(),
        )
        .unwrap();
        Self {
            _dir: dir,
            profile,
            primary: primary.clone(),
            manager: Management::default(),
            handles: vec![(primary, "h-alpha".to_owned())],
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.profile.join("state")
    }

    fn call(&mut self, request: Value) -> ResultOf<(Value, Vec<Value>)> {
        self.manager
            .projects_with_events(&self.profile, &request, &self.handles, 500)
    }

    fn call_ok(&mut self, request: Value) -> (Value, Vec<Value>) {
        self.call(request).unwrap()
    }
}

fn seed_threads_db(profile: &Path) {
    let db = profile.join("state").join("threads.db");
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA user_version = 20;
         CREATE TABLE IF NOT EXISTS threads (
           session_id TEXT PRIMARY KEY,
           agent_id TEXT NOT NULL,
           acp_session_id TEXT NOT NULL,
           session_json TEXT NOT NULL,
           next_pos INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS entries (
           session_id TEXT NOT NULL,
           pos INTEGER NOT NULL,
           turn INTEGER NOT NULL,
           kind TEXT NOT NULL,
           json TEXT NOT NULL,
           json_zstd BLOB,
           PRIMARY KEY (session_id, pos),
           FOREIGN KEY (session_id) REFERENCES threads(session_id) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS set_aside (
           session_id TEXT NOT NULL,
           pos INTEGER NOT NULL,
           entry_id TEXT NOT NULL,
           json TEXT NOT NULL,
           PRIMARY KEY (session_id, pos),
           FOREIGN KEY (session_id) REFERENCES threads(session_id) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS session_blob_refs (
           session_id TEXT NOT NULL,
           hash TEXT NOT NULL,
           PRIMARY KEY (session_id, hash),
           FOREIGN KEY (session_id) REFERENCES threads(session_id) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS artifacts (
           id TEXT PRIMARY KEY,
           project TEXT NOT NULL,
           title TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS workflow_tasks (
           task_id TEXT PRIMARY KEY,
           project_path TEXT NOT NULL,
           json TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS autofix_watches (
           pr_url TEXT PRIMARY KEY,
           project_path TEXT NOT NULL,
           phase TEXT NOT NULL
         );",
    )
    .unwrap();
}

#[test]
fn remove_cleans_durable_state_preserves_routines_and_shared_owners_and_fails_closed() {
    let mut f = Fixture::new();
    let shared_dir = f.profile.join("shared-extra");
    let beta_dir = f.profile.join("beta");
    let scratch_dir = f.profile.join("scratch-2026-01-01-abcdef");
    fs::create_dir_all(&shared_dir).unwrap();
    fs::create_dir_all(&beta_dir).unwrap();
    fs::create_dir_all(&scratch_dir).unwrap();
    let shared = canon(&shared_dir);
    let beta = canon(&beta_dir);
    let scratch = canon(&scratch_dir);

    let icons_dir = f.state_dir().join("project-icons");
    fs::create_dir_all(&icons_dir).unwrap();
    let unused_icon = "0123456789abcdef0123456789abcdef.png";
    let shared_icon = "fedcba9876543210fedcba9876543210.png";
    fs::write(icons_dir.join(unused_icon), minimal_png()).unwrap();
    fs::write(icons_dir.join(shared_icon), minimal_png()).unwrap();

    fs::write(
        f.state_dir().join("projects.json"),
        json!({
            "version": 1,
            "pinnedProjectOrder": [f.primary, beta],
            "projects": [
                {
                    "name": "alpha",
                    "path": f.primary,
                    "folders": [shared],
                    "icon": {"kind": "image", "value": unused_icon},
                    "pinnedAt": 20,
                    "addedAt": 10,
                    "lastOpenedAt": 10
                },
                {
                    "name": "beta",
                    "path": beta,
                    "folders": [shared],
                    "icon": {"kind": "image", "value": shared_icon},
                    "pinnedAt": 30,
                    "addedAt": 11,
                    "lastOpenedAt": 11
                },
                {
                    "name": "shared-owner",
                    "path": shared,
                    "addedAt": 12,
                    "lastOpenedAt": 12
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    f.handles.push((beta.clone(), "h-beta".to_owned()));
    f.handles.push((shared.clone(), "h-shared".to_owned()));

    let mk_session = |id: &str, project_path: &str, origin: &str, extra: Value| {
        let mut row = json!({
            "id": id,
            "agentId": "antigravity",
            "projectPath": project_path,
            "acpSessionId": format!("acp-{id}"),
            "title": id,
            "origin": origin,
            "description": null,
            "parentId": null,
            "branch": null,
            "createdAt": 1,
            "updatedAt": 50,
            "lastViewedAt": 50
        });
        if let Some(obj) = extra.as_object() {
            for (k, v) in obj {
                row[k] = v.clone();
            }
        }
        row
    };
    fs::write(
        f.state_dir().join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [
                mk_session("s-alpha", &f.primary, "user", json!({})),
                mk_session("s-alpha-arch", &f.primary, "user", json!({"archivedAt": 99})),
                mk_session("s-routine", &f.primary, "routine", json!({"routine": {"routineId": "r1", "runId": "run1"}})),
                mk_session("s-shared-primary", &shared, "user", json!({})),
                mk_session("s-scratch", &scratch, "user", json!({"scratch": true})),
                mk_session("s-beta", &beta, "user", json!({}))
            ]
        })
        .to_string(),
    )
    .unwrap();
    f.manager
        .archived_sessions
        .insert("s-alpha-arch".to_owned(), (99, "h-arch-sess".to_owned()));

    fs::write(
        f.state_dir().join("agent-inbox.json"),
        json!({
            "version": 1,
            "items": [
                {"id": "i1", "sessionId": "s-alpha"},
                {"id": "i2", "sessionId": "s-beta"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        f.state_dir().join("folder-questions.json"),
        json!({
            "version": 1,
            "sessions": {
                "s-alpha": {"entryId": "q1"},
                "s-beta": {"entryId": "q2"}
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        f.profile.join("composer-drafts.json"),
        json!({
            "version": 1,
            "sessions": {
                "s-alpha": {"draft": "hello", "stash": [], "updatedAt": 40},
                "s-beta": {"draft": "keep", "stash": [], "updatedAt": 41}
            }
        })
        .to_string(),
    )
    .unwrap();

    seed_threads_db(&f.profile);
    {
        let conn = Connection::open(f.state_dir().join("threads.db")).unwrap();
        for sid in ["s-alpha", "s-alpha-arch", "s-routine", "s-beta"] {
            conn.execute(
                "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
                 VALUES (?1, 'antigravity', 'acp', '{}', 1, 50)",
                params![sid],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO entries (session_id, pos, turn, kind, json, json_zstd)
                 VALUES (?1, 0, 0, 'user', '{\"text\":\"hi\"}', NULL)",
                params![sid],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO autofix_watches (pr_url, project_path, phase) VALUES (?1, ?2, 'idle')",
            params!["https://github.com/o/r/pull/1", &f.primary],
        )
        .unwrap();
        // Shared folder is primarily owned by `shared-owner`, so its watch must NOT be deleted.
        conn.execute(
            "INSERT INTO autofix_watches (pr_url, project_path, phase) VALUES (?1, ?2, 'idle')",
            params!["https://github.com/o/r/pull/2", &shared],
        )
        .unwrap();
    }

    // Unauthorized handle fails closed without touching disk.
    assert_eq!(
        f.call(json!({"action": "remove", "handle": "bogus"})),
        Err("project_unavailable")
    );

    let (reply, events) = f.call_ok(json!({"action": "remove", "handle": "h-alpha"}));
    assert!(events.is_empty());
    assert_eq!(reply["action"], "remove");
    assert_eq!(reply["removedPath"], f.primary);
    assert_eq!(reply["projects"].as_array().unwrap().len(), 2);

    // Repeating remove on now-deleted project fails closed.
    assert_eq!(
        f.call(json!({"action": "remove", "handle": "h-alpha"})),
        Err("project_unavailable")
    );

    // projects.json & pinnedProjectOrder updated; unused icon deleted, beta's icon kept.
    let saved_projects = Index::projects(&f.profile).unwrap().value;
    assert_eq!(saved_projects["pinnedProjectOrder"], json!([beta]));
    assert!(!icons_dir.join(unused_icon).exists());
    assert!(icons_dir.join(shared_icon).exists());

    // sessions.json removed s-alpha and s-alpha-arch, kept routine, shared-owner, scratch, beta.
    let saved_sessions = Index::sessions(&f.profile).unwrap().value;
    let remaining_ids: Vec<&str> = saved_sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        remaining_ids,
        vec!["s-routine", "s-shared-primary", "s-scratch", "s-beta"]
    );
    assert!(f.manager.archived_session("h-arch-sess").is_none());

    // agent-inbox.json, folder-questions.json, composer-drafts.json cleaned.
    let inbox: Value =
        serde_json::from_slice(&fs::read(f.state_dir().join("agent-inbox.json")).unwrap()).unwrap();
    assert_eq!(inbox["items"].as_array().unwrap().len(), 1);
    assert_eq!(inbox["items"][0]["sessionId"], "s-beta");
    let fq: Value =
        serde_json::from_slice(&fs::read(f.state_dir().join("folder-questions.json")).unwrap())
            .unwrap();
    assert!(fq["sessions"].get("s-alpha").is_none());
    assert!(fq["sessions"].get("s-beta").is_some());
    let drafts: Value =
        serde_json::from_slice(&fs::read(f.profile.join("composer-drafts.json")).unwrap()).unwrap();
    assert!(drafts["sessions"].get("s-alpha").is_none());
    assert!(drafts["sessions"].get("s-beta").is_some());

    // threads.db cascaded entries and deleted only alpha's idle watch.
    let conn = Connection::open(f.state_dir().join("threads.db")).unwrap();
    let thread_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM threads WHERE session_id IN ('s-alpha', 's-alpha-arch')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(thread_count, 0);
    let entry_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE session_id IN ('s-alpha', 's-alpha-arch')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(entry_count, 0);
    let routine_kept: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM threads WHERE session_id = 's-routine'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(routine_kept, 1);
    let watches: Vec<String> = conn
        .prepare("SELECT pr_url FROM autofix_watches")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(watches, vec!["https://github.com/o/r/pull/2"]);
}

#[test]
fn remove_drops_only_the_target_sessions_reference_to_a_shared_prompt_prefix() {
    use sha2::{Digest, Sha256};

    let mut f = Fixture::new();
    let beta_dir = f.profile.join("beta");
    fs::create_dir(&beta_dir).unwrap();
    let beta = canon(&beta_dir);
    f.handles.push((beta.clone(), "h-beta".to_owned()));
    let mut projects = Index::projects(&f.profile).unwrap();
    projects.value["projects"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "name": "beta", "path": beta, "addedAt": 11, "lastOpenedAt": 11
        }));
    projects.save().unwrap();

    let payload = r#"{"memory":null,"botContext":null}"#;
    let hash = format!("{:x}", Sha256::digest(payload));
    let prefixes = f.state_dir().join("prompt-prefixes");
    fs::create_dir(&prefixes).unwrap();
    let cache = prefixes.join(format!("{hash}.json"));
    fs::write(&cache, payload).unwrap();
    let session = |id: &str, path: &str| {
        json!({
            "id": id, "agentId": "codex", "projectPath": path, "acpSessionId": id,
            "title": id, "origin": "user", "description": null, "parentId": null,
            "branch": null, "createdAt": 1, "updatedAt": 10, "lastViewedAt": 10,
            "promptPrefixRef": {"acpSessionId": id, "hash": hash}
        })
    };
    let alpha_session = session("s-alpha", &f.primary);
    let beta_session = session("s-beta", &beta);
    let sessions = f.state_dir().join("sessions.json");
    let request = json!({"action": "remove", "handle": "h-alpha"});
    for invalid in [
        json!({"acpSessionId": "s-beta", "hash": hash}),
        json!({"acpSessionId": "s-alpha", "hash": hash.to_uppercase()}),
    ] {
        let mut row = alpha_session.clone();
        row["promptPrefixRef"] = invalid;
        let before = json!({"version": 1, "sessions": [row, beta_session]}).to_string();
        fs::write(&sessions, &before).unwrap();
        assert_eq!(f.call(request.clone()), Err(RESTRICTED));
        assert_eq!(fs::read_to_string(&sessions).unwrap(), before);
    }
    fs::write(
        &sessions,
        json!({"version": 1, "sessions": [alpha_session, beta_session]}).to_string(),
    )
    .unwrap();
    let (reply, _) = f.call_ok(request);
    assert_eq!(reply["removedPath"], f.primary);
    assert_eq!(reply["projects"][0]["path"], beta);
    assert_eq!(
        Index::sessions(&f.profile).unwrap().value["sessions"],
        json!([beta_session])
    );
    assert_eq!(fs::read_to_string(cache).unwrap(), payload);
    assert!(Path::new(&f.primary).is_dir());
}

#[test]
fn remove_rejects_busy_or_restricted_state_before_mutation_and_allows_missing_folder() {
    let mut f = Fixture::new();
    let before_projects = fs::read(f.state_dir().join("projects.json")).unwrap();

    // 1. Non-idle autofix watch returns session_busy before any mutation.
    seed_threads_db(&f.profile);
    {
        let conn = Connection::open(f.state_dir().join("threads.db")).unwrap();
        conn.execute(
            "INSERT INTO autofix_watches (pr_url, project_path, phase) VALUES (?1, ?2, 'running')",
            params!["https://github.com/o/r/pull/9", &f.primary],
        )
        .unwrap();
    }
    assert_eq!(
        f.call(json!({"action": "remove", "handle": "h-alpha"})),
        Err("session_busy")
    );
    assert_eq!(
        fs::read(f.state_dir().join("projects.json")).unwrap(),
        before_projects
    );
    fs::remove_file(f.state_dir().join("threads.db")).unwrap();

    // 2. Sent attachment reference in threads.db returns operation_restricted before mutation.
    fs::write(
        f.state_dir().join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [{
                "id": "s1",
                "agentId": "antigravity",
                "projectPath": f.primary,
                "acpSessionId": "acp-1",
                "title": "t",
                "origin": "user",
                "description": null,
                "parentId": null,
                "branch": null,
                "createdAt": 1,
                "updatedAt": 10,
                "lastViewedAt": 10
            }]
        })
        .to_string(),
    )
    .unwrap();
    seed_threads_db(&f.profile);
    {
        let conn = Connection::open(f.state_dir().join("threads.db")).unwrap();
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES ('s1', 'antigravity', 'acp-1', '{}', 1, 10)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, kind, json, json_zstd)
             VALUES ('s1', 0, 0, 'user', '{\"path\":\"attachments/sent/pic.png\"}', NULL)",
            [],
        )
        .unwrap();
    }
    assert_eq!(
        f.call(json!({"action": "remove", "handle": "h-alpha"})),
        Err(RESTRICTED)
    );
    assert_eq!(
        fs::read(f.state_dir().join("projects.json")).unwrap(),
        before_projects
    );
    fs::remove_file(f.state_dir().join("threads.db")).unwrap();

    // 3. A malformed promptPrefixRef returns operation_restricted before mutation.
    fs::write(
        f.state_dir().join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [{
                "id": "s1",
                "agentId": "antigravity",
                "projectPath": f.primary,
                "acpSessionId": "acp-1",
                "title": "t",
                "origin": "user",
                "description": null,
                "parentId": null,
                "branch": null,
                "createdAt": 1,
                "updatedAt": 10,
                "lastViewedAt": 10,
                "promptPrefixRef": "abc"
            }]
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        f.call(json!({"action": "remove", "handle": "h-alpha"})),
        Err(RESTRICTED)
    );
    assert_eq!(
        fs::read(f.state_dir().join("projects.json")).unwrap(),
        before_projects
    );
    fs::remove_file(f.state_dir().join("sessions.json")).unwrap();

    // 4. Removing a project whose folder on disk was already deleted succeeds cleanly.
    fs::remove_dir(&f.primary).unwrap();
    let (removed, _) = f.call_ok(json!({"action": "remove", "handle": "h-alpha"}));
    assert_eq!(removed["removedPath"], f.primary);
    assert_eq!(removed["projects"], json!([]));
}

#[test]
fn check_folder_and_change_folder_rewrite_all_stores_and_emit_notification() {
    let mut f = Fixture::new();
    let dest_dir = f.profile.join("renamed-alpha");
    let extra_dir = f.profile.join("extra-side");
    fs::create_dir_all(&dest_dir).unwrap();
    fs::create_dir_all(&extra_dir).unwrap();
    let dest = canon(&dest_dir);
    let extra = canon(&extra_dir);

    // Seed projects.json with scripts and an extra folder.
    fs::write(
        f.state_dir().join("projects.json"),
        json!({
            "version": 1,
            "projects": [{
                "name": "alpha",
                "path": f.primary,
                "folders": [extra],
                "scripts": [{"name": "build", "command": "echo ok"}],
                "addedAt": 10,
                "lastOpenedAt": 10
            }]
        })
        .to_string(),
    )
    .unwrap();

    // Seed sessions.json, project-mcp.json, settings.json, memory folder, and all 3 DBs.
    fs::write(
        f.state_dir().join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [{
                "id": "s1",
                "agentId": "codex",
                "projectPath": f.primary,
                "acpSessionId": "acp-1",
                "title": "Main",
                "origin": "user",
                "description": null,
                "parentId": null,
                "branch": null,
                "createdAt": 1,
                "updatedAt": 10,
                "lastViewedAt": 10
            }]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        f.state_dir().join("project-mcp.json"),
        json!({
            "version": 3,
            "folders": {
                key(&f.primary): {"servers": {"s1": false, "s2": true}}
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        f.profile.join("settings.json"),
        json!({
            "version": 1,
            "marketplace": {
                "mcp": [{
                    "id": "m1",
                    "projects": {"paths": [f.primary]}
                }],
                "skills": [{
                    "id": "sk1",
                    "source": "local",
                    "origin": Path::new(&f.primary).join("skills").to_str().unwrap(),
                    "projects": {"paths": [f.primary]}
                }]
            }
        })
        .to_string(),
    )
    .unwrap();

    let mem_dir = f.profile.join("memory").join("projects").join("alpha-old");
    fs::create_dir_all(&mem_dir).unwrap();
    fs::write(
        mem_dir.join("project.json"),
        json!({"path": f.primary}).to_string(),
    )
    .unwrap();
    fs::write(
        mem_dir.join("MEMORY.md"),
        "# Project memory: alpha\n- [Note](note.md)\n",
    )
    .unwrap();
    fs::write(mem_dir.join("note.md"), "remembered").unwrap();

    seed_threads_db(&f.profile);
    {
        let conn = Connection::open(f.state_dir().join("threads.db")).unwrap();
        conn.execute(
            "INSERT INTO artifacts (id, project, title) VALUES ('a1', ?1, 'Doc')",
            params![&f.primary],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES ('s1', 'codex', 'acp-1', ?1, 1, 10)",
            params![json!({"projectPath": &f.primary}).to_string()],
        )
        .unwrap();
    }
    {
        let usage = Connection::open(f.state_dir().join("usage.db")).unwrap();
        usage
            .execute_batch(
                "CREATE TABLE usage (id TEXT PRIMARY KEY, project TEXT NOT NULL);
                 CREATE TABLE buckets (project TEXT NOT NULL, day TEXT NOT NULL, rows INTEGER NOT NULL, PRIMARY KEY (project, day));",
            )
            .unwrap();
        usage
            .execute("INSERT INTO usage VALUES ('u1', ?1)", params![&f.primary])
            .unwrap();
        usage
            .execute(
                "INSERT INTO buckets VALUES (?1, '2026-01-01', 3), (?2, '2026-01-01', 2)",
                params![&f.primary, &dest],
            )
            .unwrap();
    }

    // Refusals: missing target, same folder, restricted bots folder.
    let missing_target = f.profile.join("does-not-exist");
    let (refused_missing, _) = f.call_ok(json!({
        "action": "checkFolder",
        "handle": "h-alpha",
        "to": missing_target
    }));
    assert_eq!(refused_missing["refusal"]["reason"], "missing");
    let (refused_same, _) = f.call_ok(json!({
        "action": "checkFolder",
        "handle": "h-alpha",
        "to": f.primary
    }));
    assert_eq!(refused_same["refusal"]["reason"], "same");
    let bot_target = f.profile.join("bots").join("b1").join("workspace");
    fs::create_dir_all(&bot_target).unwrap();
    let (refused_bot, _) = f.call_ok(json!({
        "action": "changeFolder",
        "handle": "h-alpha",
        "to": bot_target
    }));
    assert_eq!(refused_bot["refused"], true);
    assert_eq!(refused_bot["refusal"]["reason"], "restricted");

    // Valid checkFolder returns accurate counts.
    let (checked, _) = f.call_ok(json!({
        "action": "checkFolder",
        "handle": "h-alpha",
        "to": dest
    }));
    assert_eq!(checked["refusal"], Value::Null);
    assert_eq!(checked["counts"]["sessions"], 1);
    assert_eq!(checked["counts"]["scripts"], 1);
    assert_eq!(checked["counts"]["memories"], 1);
    assert_eq!(checked["counts"]["artifacts"], 1);

    // Cancel when idle returns cancelled: true.
    let (cancelled, _) = f.call_ok(json!({"action": "cancelFolderChange"}));
    assert_eq!(
        cancelled,
        json!({"action": "cancelFolderChange", "cancelled": true})
    );

    // Execute changeFolder and verify durable rewrites + push event.
    let (changed, events) = f.call_ok(json!({
        "action": "changeFolder",
        "handle": "h-alpha",
        "to": dest
    }));
    assert_eq!(changed["action"], "changeFolder");
    assert_eq!(changed["change"]["last"]["path"], f.primary);
    assert_eq!(changed["change"]["last"]["to"], dest);
    assert_eq!(changed["change"]["last"]["ok"], true);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "folderChangeChanged");
    assert_eq!(events[0]["change"]["last"]["to"], dest);

    // Verify projects.json (including derived name update) and sessions.json (`folderMoved: true`).
    let proj_after = Index::projects(&f.profile).unwrap().value;
    assert_eq!(proj_after["projects"][0]["path"], dest);
    assert_eq!(proj_after["projects"][0]["name"], "renamed-alpha");
    let sess_after = Index::sessions(&f.profile).unwrap().value;
    assert_eq!(sess_after["sessions"][0]["projectPath"], dest);
    assert_eq!(sess_after["sessions"][0]["folderMoved"], true);

    // Verify settings.json marketplace paths + projectMoves recorded.
    let settings_after: Value =
        serde_json::from_slice(&fs::read(f.profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(
        settings_after["marketplace"]["mcp"][0]["projects"]["paths"],
        json!([dest])
    );
    assert_eq!(settings_after["projectMoves"].as_array().unwrap().len(), 1);

    // Verify project-mcp.json moved key retains only refused entries (false) on destination.
    let mcp_after: Value =
        serde_json::from_slice(&fs::read(f.state_dir().join("project-mcp.json")).unwrap()).unwrap();
    assert!(mcp_after["folders"].get(key(&f.primary)).is_none());
    assert_eq!(
        mcp_after["folders"][key(&dest)]["servers"],
        json!({"s1": false})
    );

    // Verify threads.db and usage.db (with bucket sum merge 3 + 2 = 5).
    let threads = Connection::open(f.state_dir().join("threads.db")).unwrap();
    let art_proj: String = threads
        .query_row("SELECT project FROM artifacts WHERE id = 'a1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(art_proj, dest);
    let usage = Connection::open(f.state_dir().join("usage.db")).unwrap();
    let merged_rows: i64 = usage
        .query_row(
            "SELECT rows FROM buckets WHERE project = ?1 AND day = '2026-01-01'",
            params![&dest],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(merged_rows, 5);

    // Verify memory folder renamed & MEMORY.md header updated.
    assert!(!mem_dir.exists());
    let mem_entries: Vec<PathBuf> = fs::read_dir(f.profile.join("memory").join("projects"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(mem_entries.len(), 1);
    let idx_text = fs::read_to_string(mem_entries[0].join("MEMORY.md")).unwrap();
    assert!(idx_text.starts_with("# Project memory: renamed-alpha\n"));

    // Verify public path-rewrite helper matches primary + nested and ignores siblings.
    assert_eq!(
        Management::rewrite_moved_path(&f.primary, &f.primary, &dest).as_deref(),
        Some(dest.as_str())
    );
    let nested = Path::new(&f.primary).join("sub");
    let nested_expected = Path::new(&dest).join("sub");
    assert_eq!(
        Management::rewrite_moved_path(nested.to_str().unwrap(), &f.primary, &dest).as_deref(),
        Some(nested_expected.to_str().unwrap())
    );
    let sibling = format!("{}-other", f.primary);
    assert_eq!(
        Management::rewrite_moved_path(&sibling, &f.primary, &dest),
        None
    );
}

#[test]
fn add_repository_icons_workspace_suggestions_and_archive_fail_closed() {
    let mut f = Fixture::new();
    let deep_repo = Path::new(&f.primary)
        .join("a")
        .join("b")
        .join("c")
        .join("repo");
    let ignored_repo = Path::new(&f.primary).join("ignored-sub");
    let extra_dir = f.profile.join("extra-root");
    let extra_repo = extra_dir.join("nested-extra-repo");
    let suggested_dir = f.profile.join("suggested-peer");
    let outside_repo = f.profile.join("outside-repo");
    for d in [
        deep_repo.join(".git"),
        ignored_repo.join(".git"),
        extra_repo.join(".git"),
        outside_repo.join(".git"),
        suggested_dir.clone(),
    ] {
        fs::create_dir_all(&d).unwrap();
    }
    let extra = canon(&extra_dir);
    let suggested = canon(&suggested_dir);

    // Add a .code-workspace file with JSONC comments and trailing commas.
    fs::write(
        Path::new(&f.primary).join("demo.code-workspace"),
        format!(
            "{{\n  // comment\n  \"folders\": [\n    {{\"path\": \"../suggested-peer\", \"name\": \"Peer\u{202E}App\"}},\n    {{\"path\": \".\"}},\n  ],\n}}\n"
        ),
    )
    .unwrap();

    // Seed cached PNG icon and ignored repo on alpha.
    let icons_dir = f.state_dir().join("project-icons");
    fs::create_dir_all(&icons_dir).unwrap();
    let icon_file = "abcdef0123456789abcdef0123456789.png";
    fs::write(icons_dir.join(icon_file), minimal_png()).unwrap();
    fs::write(
        f.state_dir().join("projects.json"),
        json!({
            "version": 1,
            "projects": [{
                "name": "alpha",
                "path": f.primary,
                "folders": [extra],
                "ignoreRepositories": ["ignored-sub"],
                "icon": {"kind": "image", "value": icon_file},
                "addedAt": 10,
                "lastOpenedAt": 10
            }]
        })
        .to_string(),
    )
    .unwrap();

    // 1. `list` scans repositories, discovers `.code-workspace` suggestions, and hydrates PNG icon.
    let (listed, _) = f.call_ok(json!({"action": "list"}));
    let meta = &listed["projects"][0];
    assert!(
        meta["icon"]["dataUrl"]
            .as_str()
            .is_some_and(|u| u.starts_with("data:image/png;base64,"))
    );
    assert_eq!(
        meta["suggestedFolders"],
        json!([{"path": suggested, "name": "Peer App"}])
    );

    // 2. `addRepository` persists deep repo under primary and restores ignored repo.
    let (added_deep, _) = f.call_ok(json!({
        "action": "addRepository",
        "handle": "h-alpha",
        "repositoryPath": canon(&deep_repo)
    }));
    assert_eq!(added_deep["action"], "addRepository");
    assert_eq!(added_deep["alreadyPresent"], false);
    assert_eq!(added_deep["repositoryPath"], canon(&deep_repo));

    let (restored_ignored, _) = f.call_ok(json!({
        "action": "addRepository",
        "handle": "h-alpha",
        "repositoryPath": canon(&ignored_repo)
    }));
    assert_eq!(restored_ignored["alreadyPresent"], false);
    let saved = Index::projects(&f.profile).unwrap().value;
    assert!(saved["projects"][0].get("ignoreRepositories").is_none());
    assert_eq!(
        saved["projects"][0]["rememberedRepositories"],
        json!(["a/b/c/repo", "ignored-sub"])
    );

    // 3. `addRepository` inside extra folder persists absolute path; outside repo is rejected.
    let (added_extra, _) = f.call_ok(json!({
        "action": "addRepository",
        "handle": "h-alpha",
        "repositoryPath": canon(&extra_repo)
    }));
    assert_eq!(added_extra["alreadyPresent"], false);
    assert_eq!(
        f.call(json!({
            "action": "addRepository",
            "handle": "h-alpha",
            "repositoryPath": canon(&outside_repo)
        })),
        Err(INVALID)
    );
    assert_eq!(
        f.call(json!({
            "action": "addRepository",
            "handle": "h-alpha",
            "browseHandle": "browse-1"
        })),
        Err("project_unavailable")
    );

    // 4. `update` supports built-in icons & emoji and removes unused cached image icon after save.
    let (updated_icon, _) = f.call_ok(json!({
        "action": "update",
        "handle": "h-alpha",
        "icon": {"kind": "icon", "value": "rocket", "color": "blue"}
    }));
    assert_eq!(
        updated_icon["projects"][0]["icon"],
        json!({"kind": "icon", "value": "rocket", "color": "blue"})
    );
    assert!(!icons_dir.join(icon_file).exists());

    let (updated_emoji, _) = f.call_ok(json!({
        "action": "update",
        "handle": "h-alpha",
        "icon": {"kind": "emoji", "value": "🚀"}
    }));
    assert_eq!(
        updated_emoji["projects"][0]["icon"],
        json!({"kind": "emoji", "value": "🚀"})
    );
    assert_eq!(
        f.call(json!({
            "action": "update",
            "handle": "h-alpha",
            "icon": {"kind": "image", "value": "", "dataUrl": "data:image/png;base64,AAAA"}
        })),
        Err(UNSUPPORTED)
    );

    // 5. `setPinnedBotOrder` persists deduplicated order.
    f.call_ok(json!({
        "action": "setPinnedBotOrder",
        "order": ["bot-a", "bot-b", "bot-a"]
    }));
    assert_eq!(
        Index::projects(&f.profile).unwrap().value["pinnedBotOrder"],
        json!(["bot-a", "bot-b"])
    );

    // 6. Archive: remove via archived handle fails closed; external delete -> unarchive fails closed.
    let (archived, _) = f.call_ok(json!({"action": "archive", "handle": "h-alpha"}));
    let arch_handle = archived["archivedProjects"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    f.handles.clear();
    assert_eq!(
        f.call(json!({"action": "remove", "handle": arch_handle})),
        Err("project_unavailable")
    );
    fs::write(
        f.state_dir().join("projects.json"),
        json!({"version": 1, "projects": []}).to_string(),
    )
    .unwrap();
    assert_eq!(
        f.call(json!({"action": "unarchive", "handle": arch_handle})),
        Err("project_unavailable")
    );
}

#[test]
fn change_folder_handles_missing_source_and_defers_colliding_memory_before_mutation() {
    let mut f = Fixture::new();
    let dest_dir = f.profile.join("moved-here");
    fs::create_dir_all(&dest_dir).unwrap();
    let dest = canon(&dest_dir);

    // Source folder was already moved externally on disk.
    fs::remove_dir(&f.primary).unwrap();

    // Seed both source and colliding destination memory directories: must defer before any write.
    let mem_root = f.profile.join("memory").join("projects");
    let src_mem = mem_root.join("src-mem");
    fs::create_dir_all(&src_mem).unwrap();
    fs::write(
        src_mem.join("project.json"),
        json!({"path": f.primary}).to_string(),
    )
    .unwrap();
    let before_projects = fs::read(f.state_dir().join("projects.json")).unwrap();
    // Create a second source memory folder targeting the exact same destination via a nested path
    // or pre-create the destination memory folder to trigger collision deferral.
    let dup_mem = mem_root.join("src-mem-2");
    fs::create_dir_all(&dup_mem).unwrap();
    fs::write(
        dup_mem.join("project.json"),
        json!({"path": f.primary}).to_string(),
    )
    .unwrap();
    assert_eq!(
        f.call(json!({"action": "changeFolder", "handle": "h-alpha", "to": dest})),
        Err("conflict")
    );
    assert_eq!(
        fs::read(f.state_dir().join("projects.json")).unwrap(),
        before_projects
    );

    // Removing the duplicate memory folder allows changeFolder to complete cleanly even with missing source.
    fs::remove_dir_all(&dup_mem).unwrap();
    let (changed, events) =
        f.call_ok(json!({"action": "changeFolder", "handle": "h-alpha", "to": dest}));
    assert_eq!(changed["change"]["last"]["ok"], true);
    assert_eq!(events[0]["event"], "folderChangeChanged");
    assert_eq!(
        Index::projects(&f.profile).unwrap().value["projects"][0]["path"],
        dest
    );
}
