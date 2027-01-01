use super::*;
use sha2::{Digest, Sha256};

struct SessionHarness {
    dir: tempfile::TempDir,
    manager: Management,
    projects: Vec<(String, String)>,
    sessions: Vec<(String, String)>,
    local_state: Value,
}

impl SessionHarness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let state = profile.join("state");
        let folder = profile.join("project");
        fs::create_dir(&state).unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(
            state.join("projects.json"),
            json!({
                "version": 1,
                "projects": [{
                    "name": "project",
                    "path": folder,
                    "addedAt": 1,
                    "lastOpenedAt": 1
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            state.join("sessions.json"),
            json!({"version": 1, "sessions": []}).to_string(),
        )
        .unwrap();
        Self {
            dir,
            manager: Management::default(),
            projects: vec![(folder.to_str().unwrap().into(), "proj-h".into())],
            sessions: Vec::new(),
            local_state: json!({}),
        }
    }

    fn project_path(&self) -> String {
        self.projects[0].0.clone()
    }

    fn write_sessions(&self, rows: Value) {
        fs::write(
            self.dir.path().join("state").join("sessions.json"),
            json!({"version": 1, "sessions": rows}).to_string(),
        )
        .unwrap();
    }

    fn call(&mut self, request: Value, now: u64) -> ResultOf<Value> {
        self.manager.sessions_with_state(
            self.dir.path(),
            &request,
            &self.projects,
            &self.sessions,
            Some(&mut self.local_state),
            now,
        )
    }

    fn call_stateless(&mut self, request: Value, now: u64) -> ResultOf<Value> {
        self.manager.sessions(
            self.dir.path(),
            &request,
            &self.projects,
            &self.sessions,
            now,
        )
    }
}

fn init_threads_db(profile: &Path, version: i64) -> rusqlite::Connection {
    let db_path = profile.join("state").join("threads.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA user_version = {version};
         PRAGMA foreign_keys = ON;
         CREATE TABLE threads (
           session_id TEXT PRIMARY KEY,
           agent_id TEXT NOT NULL,
           acp_session_id TEXT NOT NULL,
           session_json TEXT NOT NULL,
           next_pos INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         ) STRICT;
         CREATE TABLE entries (
           session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
           pos INTEGER NOT NULL,
           turn INTEGER NOT NULL,
           entry_id TEXT NOT NULL,
           kind TEXT NOT NULL,
           json TEXT NOT NULL,
           json_zstd BLOB,
           PRIMARY KEY (session_id, pos)
         ) STRICT, WITHOUT ROWID;
         CREATE UNIQUE INDEX entries_by_id ON entries (session_id, entry_id);
         CREATE TABLE blobs (
           session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
           hash TEXT NOT NULL,
           mime TEXT NOT NULL,
           data BLOB NOT NULL,
           PRIMARY KEY (session_id, hash)
         ) STRICT, WITHOUT ROWID;
         CREATE TABLE blob_refs (
           session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
           hash TEXT NOT NULL,
           mime TEXT NOT NULL,
           size INTEGER NOT NULL,
           PRIMARY KEY (session_id, hash)
         ) STRICT, WITHOUT ROWID;
         CREATE TABLE origins (
           session_id TEXT NOT NULL,
           seq INTEGER NOT NULL,
           text TEXT NOT NULL,
           json TEXT NOT NULL,
           PRIMARY KEY (session_id, seq)
         ) STRICT, WITHOUT ROWID;
         CREATE TABLE set_aside (
           session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
           pos INTEGER NOT NULL,
           entry_id TEXT NOT NULL,
           json TEXT NOT NULL,
           PRIMARY KEY (session_id, pos)
         ) STRICT, WITHOUT ROWID;"
    ))
    .unwrap();
    conn
}

fn compute_anchor(session_id: &str, entry_id: &str) -> String {
    let payload = serde_json::to_string(&(session_id, entry_id)).unwrap();
    let digest = Sha256::digest(payload.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn user_row(id: &str, agent: &str, project_path: &str, acp: &str) -> Value {
    json!({
        "id": id,
        "agentId": agent,
        "acpSessionId": acp,
        "projectPath": project_path,
        "title": "Sample",
        "origin": "user",
        "description": null,
        "parentId": null,
        "branch": null,
        "createdAt": 100,
        "updatedAt": 200,
        "lastViewedAt": 200
    })
}

#[test]
fn prepare_create_local_and_open_local_thread_without_node() {
    let mut h = SessionHarness::new();
    let project_path = h.project_path();
    let _conn = init_threads_db(h.dir.path(), 20);
    drop(_conn);

    fs::write(
        h.dir.path().join("state").join("agent-options.json"),
        json!({
            "version": 1,
            "agents": {
                "antigravity": {
                    "config": [
                        {"id": "model", "name": "Model", "category": "model", "type": "select", "value": "default", "options": [{"value": "default"}, {"value": "pro"}]},
                        {"id": "fast", "name": "Fast", "type": "boolean", "value": false}
                    ],
                    "remembered": {"model": "pro"}
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    // Stateless prepare must not mint an untracked prepared handle.
    assert_eq!(
        h.call_stateless(
            json!({"action": "prepare", "agentId": "antigravity", "projectPath": project_path}),
            1_000,
        ),
        Err(FAILED)
    );

    let prepared = h
        .call(
            json!({"action": "prepare", "agentId": "antigravity", "projectPath": project_path}),
            1_000,
        )
        .unwrap();
    assert_eq!(prepared["action"], "prepare");
    assert_eq!(prepared["reused"], false);
    assert_eq!(prepared["prepared"]["options"][0]["value"], "pro");
    assert_eq!(prepared["prepared"]["options"][0]["choiceCount"], 2);
    let prep_handle = prepared["prepared"]["preparedHandle"]
        .as_str()
        .unwrap()
        .to_owned();

    // Calling prepare again for the same target reuses the held prepared state.
    let reused = h
        .call(
            json!({"action": "prepare", "agentId": "antigravity", "projectPath": project_path}),
            1_001,
        )
        .unwrap();
    assert_eq!(reused["reused"], true);
    assert_eq!(reused["prepared"]["preparedHandle"], prep_handle);

    // Updating a prepared option persists into local_state and is adopted on createLocal.
    let opt = h
        .call(
            json!({
                "action": "setPreparedOption",
                "preparedHandle": prep_handle,
                "optionId": "fast",
                "value": true
            }),
            1_002,
        )
        .unwrap();
    assert_eq!(opt["action"], "setPreparedOption");
    assert_eq!(opt["value"], true);

    let created = h
        .call(
            json!({
                "action": "createLocal",
                "agentId": "antigravity",
                "projectPath": project_path,
                "title": "  Local   Draft  "
            }),
            1_010,
        )
        .unwrap();
    assert_eq!(created["action"], "createLocal");
    assert_eq!(created["adoptedPrepared"], true);
    assert_eq!(created["session"]["title"], "Local Draft");
    assert_eq!(created["session"]["status"], "closed");
    assert!(h.local_state.get("prepared").is_none());

    let sid = created["session"]["id"].as_str().unwrap().to_owned();
    let shandle = created["session"]["handle"].as_str().unwrap().to_owned();
    h.sessions.push((sid.clone(), shandle.clone()));

    // Verify persisted sessions.json + threads.db consistency.
    let saved = Index::sessions(h.dir.path()).unwrap().value;
    let row = &saved["sessions"][0];
    assert_eq!(row["id"], sid);
    assert_eq!(row["acpSessionId"], "");
    assert_eq!(row["titleSource"], "given");
    assert_eq!(row["config"]["fast"], true);

    // Verify opening the newly created local session produces an empty op: "thread" frame.
    let frames = crate::desktop::history::open(h.dir.path(), 3, 7, &sid).unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["op"], "thread");
    assert_eq!(frames[0]["id"], 3);
    assert_eq!(frames[0]["epoch"], 7);
    assert_eq!(frames[0]["messages"], json!([]));
    assert_eq!(frames[0]["info"]["title"], "Local Draft");
    assert_eq!(frames[0]["info"]["status"], "closed");

    // Verify cold catalog sees the newly created local session.
    let cat = catalog(h.dir.path()).unwrap();
    assert_eq!(cat["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(cat["sessions"][0]["id"], sid);

    // Prepare + discard lifecycle.
    let p2 = h
        .call(
            json!({"action": "prepare", "agentId": "antigravity", "projectPath": null}),
            1_020,
        )
        .unwrap();
    let p2_handle = p2["prepared"]["preparedHandle"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        h.call(
            json!({"action": "discard", "preparedHandle": "wrong"}),
            1_021
        )
        .unwrap()["discarded"],
        false
    );
    assert_eq!(
        h.call(
            json!({"action": "discard", "preparedHandle": p2_handle}),
            1_022,
        )
        .unwrap()["discarded"],
        true
    );
}

#[test]
fn create_local_scratch_and_child_and_link_child_invariants() {
    let mut h = SessionHarness::new();
    let project_path = h.project_path();

    // Scratch local creation allocates default scratch subdir and marks scratch: true.
    let scratch = h
        .call(
            json!({"action": "createLocal", "agentId": "antigravity", "projectPath": null}),
            1_700_000_000_000,
        )
        .unwrap();
    assert_eq!(scratch["session"]["scratch"], true);
    assert_eq!(scratch["session"]["projectPath"], "");
    let scratch_id = scratch["session"]["id"].as_str().unwrap().to_owned();
    let scratch_handle = scratch["session"]["handle"].as_str().unwrap().to_owned();
    h.sessions
        .push((scratch_id.clone(), scratch_handle.clone()));

    // Create two top-level project sessions.
    let parent = h
        .call(
            json!({"action": "createLocal", "agentId": "antigravity", "projectPath": project_path, "title": "Parent"}),
            1_700_000_000_100,
        )
        .unwrap();
    let parent_id = parent["session"]["id"].as_str().unwrap().to_owned();
    let parent_handle = parent["session"]["handle"].as_str().unwrap().to_owned();
    h.sessions.push((parent_id.clone(), parent_handle.clone()));

    let sibling = h
        .call(
            json!({"action": "createLocal", "agentId": "antigravity", "projectPath": project_path, "title": "Sibling"}),
            1_700_000_000_200,
        )
        .unwrap();
    let sibling_id = sibling["session"]["id"].as_str().unwrap().to_owned();
    let sibling_handle = sibling["session"]["handle"].as_str().unwrap().to_owned();
    h.sessions
        .push((sibling_id.clone(), sibling_handle.clone()));

    // Create a direct child via createLocal(parentHandle, projectPath: null).
    let child = h
        .call(
            json!({
                "action": "createLocal",
                "agentId": "antigravity",
                "projectPath": null,
                "parentHandle": parent_handle,
                "title": "Child"
            }),
            1_700_000_000_300,
        )
        .unwrap();
    assert_eq!(child["session"]["parentId"], parent_id);
    assert_eq!(child["session"]["child"], true);
    assert_eq!(child["session"]["projectPath"], project_path);

    // Pin sibling, then link sibling under parent: pin must be cleared.
    h.call(
        json!({"action": "pin", "handle": sibling_handle, "pinned": true}),
        1_700_000_000_400,
    )
    .unwrap();
    let linked = h
        .call(
            json!({"action": "linkChild", "handle": sibling_handle, "parentHandle": parent_handle}),
            1_700_000_000_500,
        )
        .unwrap();
    assert_eq!(linked["action"], "linkChild");
    assert_eq!(linked["parentId"], parent_id);
    assert_eq!(linked["previousParentId"], Value::Null);
    assert_eq!(linked["session"]["parentId"], parent_id);
    assert_eq!(linked["session"]["pinnedAt"], Value::Null);

    // Cross-boundary link (scratch under project parent) is restricted.
    assert_eq!(
        h.call(
            json!({"action": "linkChild", "handle": scratch_handle, "parentHandle": parent_handle}),
            1_700_000_000_600,
        ),
        Err(RESTRICTED)
    );
    // Self-link is invalid.
    assert_eq!(
        h.call(
            json!({"action": "linkChild", "handle": parent_handle, "parentHandle": parent_handle}),
            1_700_000_000_601,
        ),
        Err(INVALID)
    );
    // Parent that already owns active user sub-sessions cannot become a child.
    let other_top = h
        .call(
            json!({"action": "createLocal", "agentId": "antigravity", "projectPath": project_path}),
            1_700_000_000_602,
        )
        .unwrap();
    let other_top_handle = other_top["session"]["handle"].as_str().unwrap().to_owned();
    h.sessions.push((
        other_top["session"]["id"].as_str().unwrap().to_owned(),
        other_top_handle.clone(),
    ));
    assert_eq!(
        h.call(
            json!({"action": "linkChild", "handle": parent_handle, "parentHandle": other_top_handle}),
            1_700_000_000_603,
        ),
        Err(RESTRICTED)
    );

    // Unlink sibling back to top-level.
    let unlinked = h
        .call(
            json!({"action": "linkChild", "handle": sibling_handle, "parentHandle": null}),
            1_700_000_000_700,
        )
        .unwrap();
    assert_eq!(unlinked["parentId"], Value::Null);
    assert_eq!(unlinked["previousParentId"], parent_id);
    assert_eq!(unlinked["session"]["child"], false);
}

#[test]
fn fork_slices_at_anchor_copies_blobs_remaps_ids_and_defers_upstream() {
    let mut h = SessionHarness::new();
    let project_path = h.project_path();
    let blob_hash = "a".repeat(64);

    let mut local_src = user_row("src-local", "antigravity", &project_path, "");
    local_src["title"] = json!("Design");
    let upstream_src = user_row("src-upstream", "antigravity", &project_path, "acp-99");
    h.write_sessions(json!([local_src, upstream_src]));
    h.sessions = vec![
        ("src-local".into(), "h-local".into()),
        ("src-upstream".into(), "h-up".into()),
    ];

    let conn = init_threads_db(h.dir.path(), 20);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('src-local', 'antigravity', '', '{\"config\":[{\"id\":\"mode\",\"value\":\"plan\"}]}', 4, 200)",
        params![],
    )
    .unwrap();
    let u1 = json!({"kind":"user","id":"e:1","agentRef":"ref-1","content":[{"type":"text","text":"hi"},{"type":"ref","ref":{"kind":"image","blob":blob_hash}}]}).to_string();
    let a1 =
        json!({"kind":"agent","id":"m:10","markdown":"first reply","streaming":true}).to_string();
    let u2 =
        json!({"kind":"user","id":"e:2","content":[{"type":"text","text":"second"}]}).to_string();
    let a2 =
        json!({"kind":"agent","id":"m:11","markdown":"second reply","streaming":false}).to_string();
    for (pos, turn, eid, kind, raw) in [
        (0, 0, "e:1", "user", u1.as_str()),
        (1, 0, "m:10", "agent", a1.as_str()),
        (2, 2, "e:2", "user", u2.as_str()),
        (3, 2, "m:11", "agent", a2.as_str()),
    ] {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
             VALUES ('src-local', ?1, ?2, ?3, ?4, ?5, NULL)",
            params![pos, turn, eid, kind, raw],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO blobs (session_id, hash, mime, data) VALUES ('src-local', ?1, 'image/png', X'89504E47')",
        params![blob_hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_refs (session_id, hash, mime, size) VALUES ('src-local', ?1, 'image/png', 4)",
        params![blob_hash],
    )
    .unwrap();
    drop(conn);

    // Upstream session with missing thread row returns conflict without mutating disk.
    let before_bytes = Index::sessions(h.dir.path()).unwrap().original;
    assert_eq!(
        h.call(json!({"action": "fork", "handle": "h-up"}), 300),
        Err("conflict")
    );
    assert_eq!(
        Index::sessions(h.dir.path()).unwrap().original,
        before_bytes
    );

    // Fork at first agent reply (`m:10`) via its SHA-256 anchor.
    let anchor = compute_anchor("src-local", "m:10");
    let forked = h
        .call(
            json!({"action": "fork", "handle": "h-local", "anchor": anchor}),
            500,
        )
        .unwrap();
    assert_eq!(forked["action"], "fork");
    assert_eq!(forked["session"]["title"], "Design (fork)");
    let fork_id = forked["session"]["id"].as_str().unwrap().to_owned();
    assert_ne!(fork_id, "src-local");

    // Verify forked thread entries: sliced to turn 1 + carried notice, external `m:10` remapped,
    // `streaming` settled, `agentRef` stripped, and blob + blob_refs copied.
    let conn = rusqlite::Connection::open(h.dir.path().join("state").join("threads.db")).unwrap();
    let stored = db::read_stored_thread(&conn, &fork_id).unwrap().unwrap();
    assert_eq!(stored.entries.len(), 3);
    assert_eq!(stored.entries[0].kind, "user");
    assert!(stored.entries[0].value.get("agentRef").is_none());
    assert_eq!(stored.entries[1].kind, "agent");
    assert!(stored.entries[1].entry_id.starts_with("e:"));
    assert_eq!(stored.entries[1].value["streaming"], false);
    assert_eq!(stored.entries[2].kind, "notice");
    assert_eq!(stored.entries[2].value["after"], stored.entries[1].entry_id);

    let copied_blobs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM blobs WHERE session_id = ?1 AND hash = ?2",
            params![fork_id, blob_hash],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(copied_blobs, 1);

    // Second fork gets numbered title.
    let forked2 = h
        .call(json!({"action": "fork", "handle": "h-local"}), 501)
        .unwrap();
    assert_eq!(forked2["session"]["title"], "Design (fork 1)");
}

#[test]
fn inspect_delete_reports_queued_work_without_claiming_git_or_runtime_checks() {
    let mut h = SessionHarness::new();
    let mut row = user_row("root", "codex", &h.project_path(), "");
    row["queue"] = json!([{"id":"q1","text":"pending"}]);
    row["worktree"] = json!({
        "path":h.dir.path().join("topic"), "branch":"feature",
        "base":"main", "baseOid":"a".repeat(40)
    });
    h.write_sessions(json!([row]));
    h.sessions = vec![("root".into(), "h-root".into())];
    let inspected = h
        .call(json!({"action":"inspectDelete","handles":["h-root"]}), 301)
        .unwrap();
    assert_eq!(inspected["runningWork"]["unverified"], true);
    assert_eq!(
        inspected["runningWork"]["items"],
        json!([{"kind":"queued","count":1,"name":"Sample"}])
    );
    assert_eq!(inspected["worktrees"][0]["folderName"], "topic");
    assert_eq!(inspected["worktrees"][0]["inspectFailed"], true);
    assert_eq!(inspected["canDeleteAtOnce"], false);
    assert_eq!(
        h.call(json!({"action":"delete","handle":"h-root"}), 302),
        Err("session_busy")
    );
}

#[test]
fn delete_session_preserves_index_history_and_draft_on_write_or_commit_failure() {
    let mut h = SessionHarness::new();
    h.write_sessions(json!([user_row("root", "codex", &h.project_path(), "")]));
    h.sessions = vec![("root".into(), "h-root".into())];
    let profile = h.dir.path().to_owned();
    let index = Index::sessions(&profile).unwrap().value;
    fs::write(
        profile.join("composer-drafts.json"),
        json!({"version":1,"sessions":{"root":{"draft":"unsent","stash":[],"updatedAt":200}}})
            .to_string(),
    )
    .unwrap();
    let conn = init_threads_db(&profile, THREAD_DB_SCHEMA_VERSION);
    conn.execute_batch(
        "INSERT INTO threads VALUES ('root', 'codex', '', '{}', 1, 200);
         INSERT INTO entries VALUES ('root', 0, 0, 'e:1', 'user', '{}', NULL);",
    )
    .unwrap();
    let request = json!({"action":"delete","handle":"h-root"});
    for block in [
        "BEGIN IMMEDIATE",
        "CREATE TABLE held (sid TEXT REFERENCES threads(session_id) DEFERRABLE INITIALLY DEFERRED);
         INSERT INTO held VALUES ('root');",
    ] {
        conn.execute_batch(block).unwrap();
        assert_eq!(h.call(request.clone(), 301), Err(FAILED));
        assert_eq!(Index::sessions(&profile).unwrap().value, index);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(crate::desktop::drafts::has_session_draft(&profile, "root").unwrap());
        if !conn.is_autocommit() {
            conn.execute_batch("ROLLBACK").unwrap();
        }
    }
    conn.execute_batch("DROP TABLE held").unwrap();
    let reply = h.call(request, 302).unwrap();
    assert_eq!(reply["deleted"], json!(["root"]));
    assert_ne!(reply["alreadyGone"], true);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(!crate::desktop::drafts::has_session_draft(&profile, "root").unwrap());
}

#[test]
fn inspect_delete_and_delete_cascade_clean_threads_blobs_drafts_and_refs() {
    let mut h = SessionHarness::new();
    let project_path = h.project_path();
    let shared_hash = "b".repeat(64);
    let unique_hash = "c".repeat(64);

    let mut root = user_row("root", "antigravity", &project_path, "");
    root["title"] = json!("Root");
    let mut child = user_row("child", "antigravity", &project_path, "");
    child["parentId"] = json!("root");
    let mut sub = user_row("sub", "antigravity", &project_path, "");
    sub["origin"] = json!("subagent");
    sub["parentId"] = json!("child");
    let mut keeper = user_row("keeper", "antigravity", &project_path, "");
    keeper["leftSubSessions"] = json!(["child", "other"]);
    let upstream_codex = user_row("codex-up", "codex", &project_path, "codex-thread-1");

    h.write_sessions(json!([root, child, sub, keeper, upstream_codex]));
    h.sessions = vec![
        ("root".into(), "h-root".into()),
        ("child".into(), "h-child".into()),
        ("sub".into(), "h-sub".into()),
        ("keeper".into(), "h-keeper".into()),
        ("codex-up".into(), "h-codex".into()),
    ];

    let conn = init_threads_db(h.dir.path(), 20);
    for sid in ["root", "child", "sub", "keeper"] {
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES (?1, 'antigravity', '', '{}', 0, 200)",
            params![sid],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO origins (session_id, seq, text, json) VALUES ('root', 0, 'hi', '{}')",
        params![],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_refs (session_id, hash, mime, size) VALUES ('root', ?1, 'image/png', 4)",
        params![unique_hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_refs (session_id, hash, mime, size) VALUES ('root', ?1, 'image/png', 4)",
        params![shared_hash],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO blob_refs (session_id, hash, mime, size) VALUES ('keeper', ?1, 'image/png', 4)",
        params![shared_hash],
    )
    .unwrap();
    drop(conn);

    // Create external blob files for both hashes.
    let unique_blob_path = h
        .dir
        .path()
        .join("state")
        .join("blobs")
        .join(&unique_hash[..2])
        .join(&unique_hash);
    let shared_blob_path = h
        .dir
        .path()
        .join("state")
        .join("blobs")
        .join(&shared_hash[..2])
        .join(&shared_hash);
    fs::create_dir_all(unique_blob_path.parent().unwrap()).unwrap();
    fs::create_dir_all(shared_blob_path.parent().unwrap()).unwrap();
    fs::write(&unique_blob_path, b"uniq").unwrap();
    fs::write(&shared_blob_path, b"shrd").unwrap();

    // Plain-text composer draft for root should be purged on delete.
    fs::write(
        h.dir.path().join("composer-drafts.json"),
        json!({
            "version": 1,
            "sessions": {
                "root": {"draft": "unsent text", "stash": [], "updatedAt": 200},
                "keeper": {"draft": "keep me", "stash": [], "updatedAt": 200}
            }
        })
        .to_string(),
    )
    .unwrap();

    // inspectDelete deduplicates root/child and reports 2 descendants (child + sub).
    let inspected = h
        .call(
            json!({"action": "inspectDelete", "handles": ["h-root", "h-child"]}),
            300,
        )
        .unwrap();
    assert_eq!(inspected["action"], "inspectDelete");
    assert_eq!(inspected["rootHandles"], json!(["h-root"]));
    assert_eq!(inspected["descendantCount"], 2);
    assert_eq!(inspected["canDeleteAtOnce"], false);
    assert_eq!(inspected["canArchive"], true);

    // Codex session deletes cleanly in Rust.
    let codex_del = h
        .call(json!({"action": "delete", "handle": "h-codex"}), 301)
        .unwrap();
    assert_eq!(codex_del["action"], "delete");
    assert_eq!(codex_del["key"], "codex-up");
    assert_eq!(codex_del["deleted"], json!(["codex-up"]));

    // Subagent cannot be deleted directly.
    assert_eq!(
        h.call(json!({"action": "delete", "handle": "h-sub"}), 302),
        Err(RESTRICTED)
    );

    // Delete root: cascades to child + sub, cleans threads.db + origins + unique external blob
    // + composer draft + dangling leftSubSessions, while preserving shared blob and keeper.
    let deleted = h
        .call(json!({"action": "delete", "handle": "h-root"}), 305)
        .unwrap();
    assert_eq!(deleted["action"], "delete");
    assert_eq!(deleted["key"], "root");
    assert_eq!(deleted["worktreeRemoved"], false);
    let ids = deleted["deleted"].as_array().unwrap();
    assert_eq!(ids.len(), 3);
    assert!(ids.contains(&json!("root")));
    assert!(ids.contains(&json!("child")));
    assert!(ids.contains(&json!("sub")));

    let saved = Index::sessions(h.dir.path()).unwrap().value;
    let remaining_ids: Vec<&str> = saved["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(remaining_ids, vec!["keeper"]);
    assert_eq!(saved["sessions"][0]["leftSubSessions"], json!(["other"]));

    let conn = rusqlite::Connection::open(h.dir.path().join("state").join("threads.db")).unwrap();
    let thread_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM threads", params![], |r| r.get(0))
        .unwrap();
    assert_eq!(thread_count, 1);
    let origins_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM origins", params![], |r| r.get(0))
        .unwrap();
    assert_eq!(origins_count, 0);

    assert!(!unique_blob_path.exists());
    assert!(shared_blob_path.exists());
    assert!(!crate::desktop::drafts::has_session_draft(h.dir.path(), "root").unwrap());
    assert!(crate::desktop::drafts::has_session_draft(h.dir.path(), "keeper").unwrap());

    // Deleting an already-gone handle returns alreadyGone: true.
    let gone = h
        .call(json!({"action": "delete", "handle": "h-root"}), 306)
        .unwrap();
    assert_eq!(gone["alreadyGone"], true);
}

#[test]
fn local_controls_cover_references_drafts_inactive_empty_notices_and_subsessions() {
    let mut h = SessionHarness::new();
    let project_path = h.project_path();
    let day = 24 * 60 * 60 * 1000u64;
    let now = 30 * day;

    let mut parent = user_row("parent", "antigravity", &project_path, "acp-parent");
    parent["updatedAt"] = json!(day);
    parent["lastViewedAt"] = json!(day);
    parent["pullRequests"] = json!([
        "https://github.com/acme/repo/pull/7",
        "https://github.com/acme/repo/pull/8"
    ]);
    let mut done_child = user_row("child-done", "antigravity", &project_path, "");
    done_child["parentId"] = json!("parent");
    done_child["title"] = json!("Finished");
    done_child["updatedAt"] = json!(day);
    done_child["lastViewedAt"] = json!(day);
    let mut kept_child = user_row("child-keep", "antigravity", &project_path, "");
    kept_child["parentId"] = json!("parent");
    kept_child["title"] = json!("Keep Me");
    kept_child["updatedAt"] = json!(day);
    kept_child["lastViewedAt"] = json!(day);
    let mut empty_sess = user_row("empty-1", "antigravity", &project_path, "acp-empty");
    empty_sess["title"] = Value::Null;
    empty_sess["updatedAt"] = json!(now - 1_000);
    empty_sess["lastViewedAt"] = json!(now - 1_000);

    h.write_sessions(json!([parent, done_child, kept_child, empty_sess]));
    h.sessions = vec![
        ("parent".into(), "h-parent".into()),
        ("child-done".into(), "h-done".into()),
        ("child-keep".into(), "h-keep".into()),
        ("empty-1".into(), "h-empty".into()),
    ];

    let conn = init_threads_db(h.dir.path(), 20);
    for (sid, acp) in [
        ("parent", "acp-parent"),
        ("child-done", ""),
        ("child-keep", ""),
        ("empty-1", "acp-empty"),
    ] {
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES (?1, 'antigravity', ?2, '{}', 0, 10)",
            params![sid, acp],
        )
        .unwrap();
    }
    let recovered =
        json!({"id":"n-1","kind":"notice","cause":"turn_failed","title":"Boom","dismissed":false})
            .to_string();
    let user_msg =
        json!({"id":"u-1","kind":"user","content":[{"type":"text","text":"retry"}]}).to_string();
    let trailing = json!({"id":"n-2","kind":"notice","cause":"turn_failed","title":"Latest","dismissed":false}).to_string();
    for (pos, turn, eid, kind, raw) in [
        (0, 0, "n-1", "notice", recovered.as_str()),
        (1, 1, "u-1", "user", user_msg.as_str()),
        (2, 1, "n-2", "notice", trailing.as_str()),
    ] {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
             VALUES ('parent', ?1, ?2, ?3, ?4, ?5, NULL)",
            params![pos, turn, eid, kind, raw],
        )
        .unwrap();
    }
    drop(conn);

    // dismissReference canonicalizes link URLs and removes matching PR.
    let dismissed = h
        .call(
            json!({
                "action": "dismissReference",
                "handle": "h-parent",
                "url": "https://www.github.com/acme/repo/pull/7/files?w=1"
            }),
            now,
        )
        .unwrap();
    assert_eq!(dismissed["url"], "https://github.com/acme/repo/pull/7");
    let after_ref = Index::sessions(h.dir.path()).unwrap().value;
    assert_eq!(
        after_ref["sessions"][0]["pullRequests"],
        json!(["https://github.com/acme/repo/pull/8"])
    );
    assert_eq!(
        after_ref["sessions"][0]["dismissedReferences"],
        json!(["https://github.com/acme/repo/pull/7"])
    );

    // dismissNotice accepts recovered notice and rejects trailing active failure notice.
    let dn = h
        .call(
            json!({"action": "dismissNotice", "handle": "h-parent", "entryId": "n-1"}),
            now,
        )
        .unwrap();
    assert_eq!(dn["entryId"], "n-1");
    assert_eq!(
        h.call(
            json!({"action": "dismissNotice", "handle": "h-parent", "entryId": "n-2"}),
            now,
        ),
        Err("conflict")
    );

    // countInactive counts parent (idle 29 days >= 14 days), excludes recent empty-1.
    let inactive = h
        .call(json!({"action": "countInactive", "days": 14}), now)
        .unwrap();
    assert_eq!(inactive["count"], 1);

    // reportDrafts marks parent draftedOn: ["local"], which holds it from countInactive.
    let reported = h
        .call(
            json!({"action": "reportDrafts", "handles": ["h-parent"]}),
            now,
        )
        .unwrap();
    assert_eq!(reported["count"], 1);
    assert_eq!(
        h.call(json!({"action": "countInactive", "days": 14}), now)
            .unwrap()["count"],
        0
    );
    h.call(json!({"action": "reportDrafts", "handles": []}), now)
        .unwrap();

    // archiveCompletedSubsessions archives child-done and skips excluded child-keep.
    let archived_subs = h
        .call(
            json!({
                "action": "archiveCompletedSubsessions",
                "handle": "h-parent",
                "excludeHandles": ["h-keep"]
            }),
            now,
        )
        .unwrap();
    assert_eq!(archived_subs["archived"].as_array().unwrap().len(), 1);
    assert_eq!(archived_subs["archived"][0]["id"], "child-done");
    assert_eq!(archived_subs["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(archived_subs["skipped"][0]["id"], "child-keep");
    assert_eq!(archived_subs["skipped"][0]["reason"], "excluded");

    // removeEmpty removes empty-1 from both sessions.json and threads.db, stamps one-time marker.
    let rem = h
        .call(json!({"action": "removeEmpty", "keepHandles": []}), now)
        .unwrap();
    assert_eq!(rem["kept"], 0);
    let after_empty = Index::sessions(h.dir.path()).unwrap().value;
    assert_eq!(after_empty["emptySessionsRemovedAt"], now);
    assert!(
        !after_empty["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == "empty-1")
    );
    let conn = rusqlite::Connection::open(h.dir.path().join("state").join("threads.db")).unwrap();
    let empty_row: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM threads WHERE session_id = 'empty-1'",
            params![],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(empty_row, 0);

    // Cold read/no-op controls work locally without waking Node.
    assert_eq!(
        h.call(json!({"action": "takeReturned", "scope": "all"}), now)
            .unwrap()["messages"],
        json!([])
    );
    assert_eq!(
        h.call(json!({"action": "inspectClose", "handle": "h-parent"}), now)
            .unwrap()["turn"],
        false
    );
    assert_eq!(
        h.call(json!({"action": "closeSession", "handle": "h-parent"}), now)
            .unwrap()["action"],
        "closeSession"
    );
    assert_eq!(
        h.call(
            json!({"action": "inspectRestart", "handle": "h-parent"}),
            now
        )
        .unwrap()["unverified"],
        false
    );
    assert_eq!(
        h.call(
            json!({"action": "dismissRestartHint", "handle": "h-parent"}),
            now,
        )
        .unwrap()["action"],
        "dismissRestartHint"
    );
    assert_eq!(
        h.call(
            json!({"action": "cancelContinue", "handle": "h-parent"}),
            now
        )
        .unwrap()["action"],
        "cancelContinue"
    );
}
