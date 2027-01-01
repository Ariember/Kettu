use super::*;
use crate::desktop::{catalog as desktop_catalog, history};

struct TurnHarness {
    dir: tempfile::TempDir,
    project: PathBuf,
}

impl TurnHarness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let state = profile.join("state");
        let project = profile.join("workspace");
        fs::create_dir(&state).unwrap();
        fs::create_dir(&project).unwrap();
        fs::write(
            state.join("projects.json"),
            json!({
                "version": 1,
                "projects": [{
                    "name": "workspace",
                    "path": &project,
                    "addedAt": 10,
                    "lastOpenedAt": 10
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            state.join("sessions.json"),
            json!({ "version": 1, "sessions": [] }).to_string(),
        )
        .unwrap();
        Self { dir, project }
    }

    fn profile(&self) -> &Path {
        self.dir.path()
    }

    fn project_str(&self) -> String {
        self.project.to_str().unwrap().to_owned()
    }

    fn write_sessions(&self, rows: Value) {
        fs::write(
            self.profile().join("state").join("sessions.json"),
            json!({ "version": 1, "sessions": rows }).to_string(),
        )
        .unwrap();
    }

    fn read_sessions(&self) -> Value {
        let raw = fs::read_to_string(self.profile().join("state").join("sessions.json")).unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    fn write_settings(&self, value: Value) {
        fs::write(
            self.profile().join("settings.json"),
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap();
    }

    fn init_threads_db(&self, version: i64) -> rusqlite::Connection {
        let db_path = self.profile().join("state").join("threads.db");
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
             CREATE INDEX entries_by_kind ON entries (session_id, kind, pos);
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

    fn user_row(&self, id: &str, agent: &str, acp: &str) -> Value {
        json!({
            "id": id,
            "agentId": agent,
            "acpSessionId": acp,
            "projectPath": self.project_str(),
            "title": Value::Null,
            "origin": "user",
            "description": Value::Null,
            "parentId": Value::Null,
            "branch": Value::Null,
            "createdAt": 100,
            "updatedAt": 100,
            "lastViewedAt": 100,
            "config": {
                "model": "gpt-5.4",
                "mode": "workspace-write",
                "thought_level": "high"
            }
        })
    }

    fn db_entries(&self, session_id: &str) -> Vec<(i64, i64, String, String, Value)> {
        let conn =
            rusqlite::Connection::open(self.profile().join("state").join("threads.db")).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT pos, turn, entry_id, kind, json FROM entries \
                 WHERE session_id = ?1 ORDER BY pos ASC",
            )
            .unwrap();
        let mut rows = stmt.query([session_id]).unwrap();
        let mut out = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            let raw: String = row.get(4).unwrap();
            out.push((
                row.get(0).unwrap(),
                row.get(1).unwrap(),
                row.get(2).unwrap(),
                row.get(3).unwrap(),
                serde_json::from_str(&raw).unwrap(),
            ));
        }
        out
    }
}

#[test]
fn job_transcript_requires_the_exact_owner_and_never_becomes_a_user_session() {
    let h = TurnHarness::new();
    let management = Management::default();
    let source = json!({"taskId":"t1","roundId":"r1","stepId":"s1","titleLocked":true});
    let origin = JobOrigin::Task(&source);
    let data = json!({"action":"createLocal","projectPath":h.project,"agentId":"codex","options":{"mode":"read-only"},"title":"Inspect"});
    let session = management
        .create_job(
            h.profile(),
            &data,
            &[(h.project_str(), "project".into())],
            &[],
            origin,
            100,
        )
        .unwrap();
    assert!(Writer::open(h.profile(), &session).is_err());
    let wrong = json!({"taskId":"t2","roundId":"r1","stepId":"s1"});
    assert!(Writer::open_job(h.profile(), &session, JobOrigin::Task(&wrong)).is_err());
    let mut writer = Writer::open_job(h.profile(), &session, origin).unwrap();
    assert_eq!(writer.mode.as_deref(), Some("read-only"));
    let start = writer.next_position();
    let entries = writer.start("Inspect", 101).unwrap();
    let mut projection = history::live::Projection::new(&session, 0, 1, 0, false);
    projection.apply(entries, true).unwrap();
    let summary = management
        .open_running_job(h.profile(), &session, &[])
        .unwrap();
    assert_eq!(summary["session"]["taskId"], "t1");
    let page = projection.reattach(h.profile(), 3, 1, start, None).unwrap();
    assert_eq!(page.frames[0]["running"], true);
    writer.finish(Ok(Outcome::Completed), 102).unwrap();
    assert_eq!(h.read_sessions()["sessions"][0]["origin"], "task");
}

#[test]
fn turn_edits_scope_options_queue_and_rewind() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("one", 101).unwrap();
    w.apply(&Event::Session("upstream".into()), 102).unwrap();
    w.apply(&Event::TurnRef("t1".into()), 103).unwrap();
    assert_eq!(w.set_control("mode", "read-only", 104), Ok(true));
    assert_eq!(w.mode.as_deref(), Some("workspace-write"));
    w.finish(Ok(Outcome::Completed), 105).unwrap();
    drop(w);
    let item = json!({"id":"q1","at":106,"content":[{"type":"text","text":"two"}]});
    edits::replace_queue(h.profile(), "s1", &[], &[item]).unwrap();
    assert_eq!(
        edits::replace_queue(h.profile(), "s1", &[], &[]),
        Err("conflict")
    );
    let mut w = Writer::open_queued(h.profile(), "s1", "q1").unwrap();
    assert_eq!(w.mode.as_deref(), Some("read-only"));
    let sent = w.start("two", 107).unwrap();
    w.apply(&Event::TurnRef("t2".into()), 108).unwrap();
    w.finish(Ok(Outcome::Completed), 109).unwrap();
    drop(w);
    assert!(edits::read_queue(h.profile(), "s1").unwrap().1.is_empty());
    let entries = h.db_entries("s1");
    let anchor = history::message_anchor("s1", sent[0]["id"].as_str().unwrap());
    let request = json!({"action":"rewind","confirmed":true,"draftText":"unsent","anchor":anchor});
    let reply = edits::rewind(h.profile(), "s1", &request, false, 110).unwrap();
    assert_eq!(reply["text"], "two");
    assert_eq!(reply["rewoundTurns"], 1);
    let w = Writer::open_prompt(h.profile(), "s1").unwrap();
    assert_eq!(w.previous_turn.as_deref(), Some("t1"));
    drop(w);
    history::open_with_cursor(h.profile(), 1, 1, "s1").unwrap();
    let restore = json!({"action":"putBack","confirmed":true,"expectedTurns":1});
    let reply = edits::rewind(h.profile(), "s1", &restore, false, 111).unwrap();
    assert_eq!(reply["draftText"], "unsent");
    assert_eq!(h.db_entries("s1"), entries);
}

#[test]
fn turn_edits_reject_stale_preview_and_prevent_replay() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("write", 100).unwrap();
    w.apply(&Event::Session("upstream".into()), 101).unwrap();
    assert_eq!(h.read_sessions()["sessions"][0]["acpSessionId"], "upstream");
    let file = h.project.join("example.txt");
    fs::write(&file, "new").unwrap();
    let edit = Event::Tool {
        id: "edit".into(),
        title: "Edit files".into(),
        body: "example.txt".into(),
        status: "completed".into(),
    };
    w.apply(&edit, 102).unwrap();
    let changes = Event::FileChanges {
        id: "edit".into(),
        items: vec![json!({"type":"diff","path":"example.txt","oldText":null,"newText":"new"})],
    };
    w.apply(&changes, 103).unwrap();
    let sent = w.apply(&Event::Text("done".into()), 104).unwrap();
    w.finish(Ok(Outcome::Completed), 105).unwrap();
    drop(w);
    let anchor = history::message_anchor("s1", sent[0]["id"].as_str().unwrap());
    let request = json!({"action":"preview","anchor":anchor});
    let mut p = edits::undo::Previews::default();
    let preview = p.service(h.profile(), 1, "s1", &request, 106).unwrap();
    assert_eq!(preview["canApply"], true);
    let mut apply =
        json!({"action":"apply","anchor":anchor,"confirmed":true,"handle":preview["handle"]});
    fs::write(&file, "manual edit").unwrap();
    let stale = p.service(h.profile(), 1, "s1", &apply, 107).unwrap();
    assert_eq!(stale["kind"], "stale");
    assert_eq!(
        p.service(h.profile(), 1, "s1", &apply, 108),
        Err("conflict")
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "manual edit");
    fs::write(&file, "new").unwrap();
    apply["handle"] = p.service(h.profile(), 1, "s1", &request, 109).unwrap()["handle"].clone();
    let applied = p.service(h.profile(), 1, "s1", &apply, 110).unwrap();
    assert_eq!(applied["deletedCount"], 1);
    assert!(!file.exists());
    assert!(h.db_entries("s1").iter().any(|row| row.4["undone"] == true));
}

#[test]
fn native_plan_is_persisted_and_cannot_have_two_current_steps() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut writer = Writer::open(h.profile(), "s1").unwrap();
    writer.start("Plan", 101).unwrap();
    let step = json!({"content":"Verify","status":"in_progress"});
    assert!(writer.set_plan(&[step.clone(), step.clone()], 102).is_err());
    let plan = writer.set_plan(&[step], 103).unwrap();
    assert!(plan["body"].as_str().unwrap().contains("Verify"));
    writer.finish(Ok(Outcome::Completed), 104).unwrap();
    assert_eq!(
        h.db_entries("s1")
            .iter()
            .filter(|row| row.4["kind"] == "plan")
            .count(),
        1
    );
}

#[test]
fn full_turn_persists_coalesced_entries_permissions_usage_and_replays_via_history() {
    let h = TurnHarness::new();
    let _conn = h.init_threads_db(20);
    drop(_conn);
    h.write_sessions(json!([h.user_row("sess-1", "codex", "")]));

    let mut w = Writer::open(h.profile(), "sess-1").unwrap();
    assert_eq!(w.agent, "codex");
    assert_eq!(w.cwd, h.project);
    assert_eq!(w.resume, None);
    assert_eq!(w.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(w.mode.as_deref(), Some("workspace-write"));
    assert_eq!(w.effort.as_deref(), Some("high"));

    let started = w.start("Fix the flaky test\nwith details", 1_000).unwrap();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["kind"], "user");
    assert_eq!(started[0]["id"], "e:1");
    assert_eq!(
        started[0]["content"][0]["text"],
        "Fix the flaky test\nwith details"
    );

    // Prompt is immediately durable before any agent event arrives.
    assert_eq!(h.db_entries("sess-1").len(), 1);

    // Session id updates resume immediately in both threads.db and sessions.json.
    assert!(
        w.apply(&Event::Session("upstream-1".into()), 1_010)
            .unwrap()
            .is_empty()
    );
    assert_eq!(w.resume.as_deref(), Some("upstream-1"));

    // Reasoning chunks coalesce in memory until threshold/boundary.
    let r1 = w
        .apply(&Event::Reasoning("Checking ".into()), 1_020)
        .unwrap();
    assert_eq!(r1.len(), 1);
    assert_eq!(r1[0]["kind"], "thought");
    assert_eq!(r1[0]["streaming"], true);
    let thought_id = r1[0]["id"].as_str().unwrap().to_owned();
    let r2 = w.apply(&Event::Reasoning("files.".into()), 1_050).unwrap();
    assert_eq!(r2.len(), 1);
    assert_eq!(r2[0]["id"], thought_id);
    assert_eq!(r2[0]["markdown"], "Checking files.");
    // Within 250ms coalesce window: thought was not flushed to SQLite yet.
    assert_eq!(h.db_entries("sess-1").len(), 1);

    // Tool call closes open thought and keeps stable id/pos across status updates.
    let t1 = w
        .apply(
            &Event::Tool {
                id: "call-1".into(),
                title: "Run cargo test".into(),
                body: "running...".into(),
                status: "in_progress".into(),
            },
            1_100,
        )
        .unwrap();
    assert_eq!(t1.len(), 2);
    assert_eq!(t1[0]["kind"], "thought");
    assert_eq!(t1[0]["streaming"], false);
    assert_eq!(t1[0]["durationMs"], 80);
    assert_eq!(t1[1]["kind"], "tool");
    assert_eq!(t1[1]["toolKind"], "execute");
    let tool_id = t1[1]["id"].as_str().unwrap().to_owned();

    let t2 = w
        .apply(
            &Event::Tool {
                id: "call-1".into(),
                title: "Run cargo test".into(),
                body: "ok: 1 passed".into(),
                status: "completed".into(),
            },
            1_150,
        )
        .unwrap();
    assert_eq!(t2.len(), 1);
    assert_eq!(t2[0]["id"], tool_id);
    assert_eq!(t2[0]["status"], "completed");

    // Permission request + user choice.
    let p1 = w
        .apply(
            &Event::Permission {
                request: "perm-1".into(),
                title: "Write Cargo.toml".into(),
                detail: "Add dependency".into(),
                options: vec![
                    json!({ "id": "allow", "name": "Allow once", "kind": "allow_once" }),
                    json!({ "id": "deny", "name": "Reject", "kind": "reject_once" }),
                ],
            },
            1_200,
        )
        .unwrap();
    assert_eq!(p1.len(), 1);
    assert_eq!(p1[0]["kind"], "tool");
    assert_eq!(p1[0]["permission"]["requestId"], "perm-1");
    let perm_id = p1[0]["id"].as_str().unwrap().to_owned();

    assert_eq!(w.choose("perm-1", "bogus", 1_210), Err(INVALID));
    assert_eq!(w.choose("missing", "allow", 1_210), Err("not_found"));

    let chosen = w.choose("perm-1", "allow", 1_220).unwrap();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen[0]["id"], perm_id);
    assert_eq!(chosen[0]["permission"], Value::Null);
    assert_eq!(chosen[0]["permissionResult"]["optionId"], "allow");
    assert_eq!(chosen[0]["permissionResult"]["kind"], "allow_once");
    assert_eq!(chosen[0]["permissionResult"]["name"], "Allow once");
    assert_eq!(w.choose("perm-1", "allow", 1_225), Err("conflict"));

    // Streamed assistant text coalesces and flushes incrementally past 250ms.
    let a1 = w.apply(&Event::Text("Fixed ".into()), 1_250).unwrap();
    let agent_id = a1[0]["id"].as_str().unwrap().to_owned();
    let a2 = w.apply(&Event::Text("the test.".into()), 1_600).unwrap();
    assert_eq!(a2[0]["id"], agent_id);
    assert_eq!(a2[0]["markdown"], "Fixed the test.");
    // Crossing the 250ms coalesce window flushes the streaming text incrementally.
    assert!(
        h.db_entries("sess-1")
            .iter()
            .any(|(_, _, id, _, v)| id == &agent_id && v["markdown"] == "Fixed the test.")
    );

    // Usage updates context window, totals, and turn usage.
    w.apply(
        &Event::Usage(json!({
            "used": 12000,
            "size": 200000,
            "tokens": {
                "total": 15000,
                "input": 10000,
                "output": 3000,
                "thought": 500,
                "cacheRead": 1500,
                "cacheWrite": 0
            },
            "last": {
                "total": 4000,
                "input": 2500,
                "output": 1000,
                "thought": 200,
                "cacheRead": 300,
                "cacheWrite": 0
            }
        })),
        1_650,
    )
    .unwrap();

    let finished = w.finish(Ok(Outcome::Completed), 1_700).unwrap();
    assert!(
        finished
            .iter()
            .any(|e| e["id"] == agent_id && e["streaming"] == false)
    );
    assert!(
        finished
            .iter()
            .any(|e| e["kind"] == "turn_end" && e["stopReason"] == "end_turn")
    );

    // Verify sessions.json updated resume, title, timestamps, and lastTurn.
    let idx = h.read_sessions();
    let row = &idx["sessions"][0];
    assert_eq!(row["acpSessionId"], "upstream-1");
    assert_eq!(row["title"], "Fix the flaky test");
    assert_eq!(row["updatedAt"], 1_700);
    assert_eq!(row["lastTurn"]["reason"], "end_turn");
    assert_eq!(row["lastTurn"]["workedMs"], 700);

    // Verify catalog::catalog and history::open_with_cursor replay cleanly.
    let cat = desktop_catalog::catalog(h.profile()).unwrap();
    assert_eq!(cat["op"], "catalog");
    assert_eq!(cat["sessions"][0]["title"], "Fix the flaky test");

    let replay = history::open_with_cursor(h.profile(), 0, 1, "sess-1").unwrap();
    assert_eq!(replay.older, None);
    assert_eq!(replay.frames[0]["op"], "thread");
    let messages = replay.frames[0]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["kind"], "user");
    assert_eq!(messages[1]["kind"], "tool");
    assert_eq!(messages[1]["title"], "Thinking");
    assert_eq!(messages[2]["kind"], "tool");
    assert_eq!(messages[2]["title"], "Run cargo test");
    assert_eq!(messages[3]["kind"], "permission");
    assert_eq!(messages[3]["approved"], true);
    assert_eq!(messages[3]["result"], "allow_once");
    assert_eq!(messages[3]["answer"], "Allow once");
    assert_eq!(messages[4]["kind"], "assistant");
    assert_eq!(messages[4]["text"], "Fixed the test.");
    assert_eq!(messages[4]["turnEnd"]["stopReason"], "end_turn");
    assert_eq!(messages[4]["turnEnd"]["durationMs"], 700.0);

    let info = &replay.frames[0]["info"];
    assert_eq!(info["title"], "Fix the flaky test");
    assert_eq!(info["model"], "gpt-5.4");
    assert_eq!(info["mode"], "workspace-write");
    assert_eq!(info["effort"], "high");
    assert_eq!(info["contextUsed"], 12000);
    assert_eq!(info["contextSize"], 200000);
    assert_eq!(info["usage"]["tokens"]["total"], 15000);

    // Second turn reopens with resume id, preserves ids/positions without collision.
    let mut w2 = Writer::open(h.profile(), "sess-1").unwrap();
    assert_eq!(w2.resume.as_deref(), Some("upstream-1"));
    let end = w2.next_position();
    let mut live = history::live::Projection::new("sess-1", 0, 2, messages.len(), false);
    let s2 = w2.start("Follow-up question", 2_000).unwrap();
    assert_eq!(s2[0]["kind"], "user");
    assert_ne!(s2[0]["id"], "e:1");
    live.apply(s2, true).unwrap();
    let partial = w2.apply(&Event::Text("Second ".into()), 2_050).unwrap();
    live.apply(partial, true).unwrap();
    let rebound = live.reattach(h.profile(), 4, 3, end, None).unwrap();
    let current = &rebound.frames[0];
    assert_eq!(current["id"], 4);
    assert_eq!(current["epoch"], 3);
    assert_eq!(current["running"], true);
    assert_eq!(
        current["messages"].as_array().unwrap().len(),
        messages.len() + 2
    );
    assert_eq!(current["messages"][messages.len() + 1]["text"], "Second ");
    let suffix = w2.apply(&Event::Text("reply.".into()), 2_055).unwrap();
    let frame = live.apply(suffix, true).unwrap().unwrap();
    assert_eq!(frame["append"]["index"], messages.len() + 1);
    assert_eq!(frame["append"]["text"], "reply.");
    assert_eq!(frame["id"], 4);
    assert_eq!(frame["epoch"], 3);
    w2.finish(Ok(Outcome::Completed), 2_100).unwrap();

    let entries = h.db_entries("sess-1");
    let second_user = entries
        .iter()
        .find(|(_, _, _, k, v)| k == "user" && v["content"][0]["text"] == "Follow-up question");
    let (u2_pos, u2_turn, _, _, _) = second_user.unwrap();
    assert_eq!(u2_pos, u2_turn);
    let replay2 = history::open_with_cursor(h.profile(), 0, 2, "sess-1").unwrap();
    let msgs2 = replay2.frames[0]["messages"].as_array().unwrap();
    assert!(msgs2.iter().any(|m| m["text"] == "Second reply."));
}

#[test]
fn cancellation_and_failed_sends_preserve_prompts_and_settle_permissions() {
    let h = TurnHarness::new();
    let _conn = h.init_threads_db(20);
    drop(_conn);
    h.write_sessions(json!([
        h.user_row("cancel-s", "codex", "up-cancel"),
        h.user_row("fail-s", "codex", "")
    ]));

    // Seed header for cancel-s so open accepts existing resume id.
    {
        let conn =
            rusqlite::Connection::open(h.profile().join("state").join("threads.db")).unwrap();
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('cancel-s', 'codex', 'up-cancel', ?1, 0, 100)",
            [db::EMPTY_STORED_SESSION_JSON],
        )
        .unwrap();
    }

    // Cancellation keeps prompt and marks pending permission cancelled.
    let mut w = Writer::open(h.profile(), "cancel-s").unwrap();
    w.start("Cancel me halfway", 1_000).unwrap();
    w.apply(&Event::Text("Partial ".into()), 1_020).unwrap();
    w.apply(
        &Event::Permission {
            request: "p-cancel".into(),
            title: "Run rm".into(),
            detail: "rm -rf tmp".into(),
            options: vec![json!({ "id": "ok", "name": "Allow", "kind": "allow_once" })],
        },
        1_040,
    )
    .unwrap();
    let ended = w.finish(Ok(Outcome::Cancelled), 1_100).unwrap();
    assert!(ended.iter().any(|e| e["permissionResult"] == "cancelled"));
    assert!(
        ended
            .iter()
            .any(|e| e["kind"] == "turn_end" && e["stopReason"] == "cancelled")
    );

    let replay = history::open_with_cursor(h.profile(), 0, 1, "cancel-s").unwrap();
    let msgs = replay.frames[0]["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["kind"], "user");
    assert_eq!(msgs[0]["text"], "Cancel me halfway");
    assert_eq!(msgs[1]["kind"], "assistant");
    assert_eq!(msgs[1]["text"], "Partial ");
    assert_eq!(msgs[2]["kind"], "permission");
    assert_eq!(msgs[2]["approved"], false);
    assert_eq!(msgs[2]["result"], "cancelled");

    // Failed send before upstream session id preserves prompt + turn_failed notice and allows retry.
    let mut wf = Writer::open(h.profile(), "fail-s").unwrap();
    wf.start("Do not lose this prompt", 2_000).unwrap();
    let failed = wf.finish(Err("agent_unavailable"), 2_050).unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["kind"], "notice");
    assert_eq!(failed[0]["cause"], "turn_failed");
    assert_eq!(failed[0]["severity"], "error");

    let entries = h.db_entries("fail-s");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].3, "user");
    assert_eq!(
        entries[0].4["content"][0]["text"],
        "Do not lose this prompt"
    );
    assert_eq!(entries[1].3, "notice");
    assert_eq!(entries[1].4["cause"], "turn_failed");

    let idx = h.read_sessions();
    assert_eq!(idx["sessions"][1]["lastTurn"]["reason"], "failed");
    assert_eq!(idx["sessions"][1]["acpSessionId"], "");

    // Subsequent open succeeds so the user can retry after a failed send.
    let mut retry = Writer::open(h.profile(), "fail-s").unwrap();
    assert_eq!(retry.resume, None);
    retry.start("Retry prompt", 2_100).unwrap();
    retry
        .apply(&Event::Session("up-retry".into()), 2_110)
        .unwrap();
    retry
        .apply(&Event::Text("Recovered!".into()), 2_120)
        .unwrap();
    retry.finish(Ok(Outcome::Completed), 2_200).unwrap();

    let replay_retry = history::open_with_cursor(h.profile(), 0, 1, "fail-s").unwrap();
    let retry_msgs = replay_retry.frames[0]["messages"].as_array().unwrap();
    assert_eq!(retry_msgs[0]["text"], "Do not lose this prompt");
    assert!(retry_msgs.iter().any(|m| m["text"] == "Recovered!"));
}

#[test]
fn interrupted_turn_marks_waiting_replays_and_settles_on_next_turn() {
    let h = TurnHarness::new();
    let _conn = h.init_threads_db(20);
    drop(_conn);
    h.write_sessions(json!([h.user_row("int-s", "codex", "")]));

    let mut w = Writer::open(h.profile(), "int-s").unwrap();
    w.start("Long running task", 1_000).unwrap();
    w.apply(&Event::Session("up-int".into()), 1_010).unwrap();
    w.apply(&Event::Text("Working...".into()), 1_020).unwrap();
    w.apply(
        &Event::Permission {
            request: "p-int".into(),
            title: "Approve edit".into(),
            detail: "src/lib.rs".into(),
            options: vec![json!({ "id": "yes", "name": "Allow", "kind": "allow_once" })],
        },
        1_030,
    )
    .unwrap();
    let ended = w.finish(Err("crash"), 1_080).unwrap();
    assert!(ended.iter().any(|e| e["permissionResult"] == "withdrawn"));
    assert!(!ended.iter().any(|e| e["kind"] == "turn_end"));

    let idx = h.read_sessions();
    assert_eq!(idx["sessions"][0]["interrupted"]["reason"], "crash");
    assert_eq!(idx["sessions"][0]["interrupted"]["waitingForUser"], true);

    let replay = history::open_with_cursor(h.profile(), 0, 1, "int-s").unwrap();
    assert_eq!(replay.frames[0]["info"]["interruption"]["reason"], "crash");
    assert_eq!(
        replay.frames[0]["info"]["interruption"]["waitingForUser"],
        true
    );
    let msgs = replay.frames[0]["messages"].as_array().unwrap();
    assert_eq!(msgs[2]["kind"], "permission");
    assert_eq!(msgs[2]["result"], "withdrawn");

    // Simulate an unclean crash leaving streaming=true directly in threads.db before next turn.
    {
        let conn =
            rusqlite::Connection::open(h.profile().join("state").join("threads.db")).unwrap();
        let streaming_agent = json!({
            "kind": "agent",
            "id": "e:99",
            "markdown": "Unfinished crash output",
            "attachments": [],
            "streaming": true
        });
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
             VALUES ('int-s', 3, 0, 'e:99', 'agent', ?1, NULL)",
            [streaming_agent.to_string()],
        )
        .unwrap();
        conn.execute(
            "UPDATE threads SET next_pos = 4 WHERE session_id = 'int-s'",
            [],
        )
        .unwrap();
    }

    // Starting the next turn settles the lingering streaming entry and clears `interrupted`.
    let mut w2 = Writer::open(h.profile(), "int-s").unwrap();
    let started = w2.start("Continue after crash", 2_000).unwrap();
    assert_eq!(started.len(), 2);
    assert_eq!(started[0]["id"], "e:99");
    assert_eq!(started[0]["streaming"], false);
    assert_eq!(started[1]["kind"], "user");
    assert_eq!(started[1]["id"], "e:100");

    let idx2 = h.read_sessions();
    assert!(idx2["sessions"][0].get("interrupted").is_none());
}

#[test]
fn preflight_rejects_disabled_restricted_malformed_and_mismatched_headers() {
    let h = TurnHarness::new();
    let conn = h.init_threads_db(20);

    // Missing session -> not_found.
    assert_eq!(
        Writer::open(h.profile(), "missing").err(),
        Some("not_found")
    );

    // Disabled agent in settings.json -> agent_unavailable.
    h.write_sessions(json!([h.user_row("s-disabled", "codex", "")]));
    h.write_settings(json!({ "version": 1, "disabledAgents": ["codex"] }));
    assert_eq!(
        Writer::open(h.profile(), "s-disabled").err(),
        Some("agent_unavailable")
    );
    h.write_settings(json!({ "version": 1 }));

    // Non-user origin -> operation_restricted.
    let mut bot_row = h.user_row("s-bot", "codex", "");
    bot_row["origin"] = json!("bot_main");
    h.write_sessions(json!([bot_row]));
    assert_eq!(Writer::open(h.profile(), "s-bot").err(), Some(RESTRICTED));

    // Malformed interrupted object -> needs_host.
    let mut bad_int = h.user_row("s-bad-int", "codex", "");
    bad_int["interrupted"] = json!({ "at": 100, "reason": "unknown_reason" });
    h.write_sessions(json!([bad_int]));
    assert_eq!(Writer::open(h.profile(), "s-bad-int").err(), Some(HOST));

    // Busy queued session -> session_busy.
    let mut queued = h.user_row("s-queued", "codex", "");
    queued["queue"] = json!([{ "id": "q1", "text": "waiting" }]);
    h.write_sessions(json!([queued]));
    assert_eq!(
        Writer::open(h.profile(), "s-queued").err(),
        Some("session_busy")
    );

    // Header mismatch in threads.db -> needs_host.
    h.write_sessions(json!([h.user_row("s-mismatch", "codex", "up-a")]));
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('s-mismatch', 'codex', 'up-b', ?1, 0, 100)",
        [db::EMPTY_STORED_SESSION_JSON],
    )
    .unwrap();
    assert_eq!(Writer::open(h.profile(), "s-mismatch").err(), Some(HOST));

    // Malformed entry row (entry_id mismatch) -> needs_host.
    h.write_sessions(json!([h.user_row("s-bad-entry", "codex", "up-ok")]));
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('s-bad-entry', 'codex', 'up-ok', ?1, 1, 100)",
        [db::EMPTY_STORED_SESSION_JSON],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-bad-entry', 0, 0, 'e:1', 'user', ?1, NULL)",
        [json!({ "kind": "user", "id": "e:WRONG", "content": [] }).to_string()],
    )
    .unwrap();
    assert_eq!(Writer::open(h.profile(), "s-bad-entry").err(), Some(HOST));

    // Malformed permission options and malformed usage payloads are handled safely.
    h.write_sessions(json!([h.user_row("s-live", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s-live").unwrap();
    assert_eq!(w.start("   ", 1_000), Err(INVALID));
    w.start("Hello", 1_000).unwrap();
    assert_eq!(
        w.apply(
            &Event::Permission {
                request: "p1".into(),
                title: "Bad".into(),
                detail: "".into(),
                options: vec![json!({ "id": "x", "kind": "not_a_kind" })],
            },
            1_010,
        ),
        Err(INVALID)
    );
    assert!(
        w.apply(&Event::Usage(json!("not-an-object")), 1_020)
            .unwrap()
            .is_empty()
    );
    w.finish(Ok(Outcome::Completed), 1_050).unwrap();
    drop(conn);
}

#[test]
fn turn_edits_queued_media_survives_removal_and_restore_until_delivery() {
    use edits::queue::{enqueue, prepare, queued_text, release};
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("media", "codex", "")]));
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let input = json!({"text":"","attachments":[
        {"kind":"picture","name":"shot.png","data":image},
        {"kind":"copy","name":"notes.txt","data":"YWJj"}
    ]});
    let items = enqueue(h.profile(), "media", "key", &input, 101).unwrap();
    assert!(!h.read_sessions().to_string().contains(image));
    assert_eq!(queued_text(&items[0]), Some(""));
    edits::replace_queue(h.profile(), "media", &items, &[]).unwrap();
    edits::replace_queue(h.profile(), "media", &[], &items).unwrap();
    let item = edits::read_queue(h.profile(), "media").unwrap().1.remove(0);
    assert_eq!(item, items[0]);
    let mut writer = Writer::open_queued(h.profile(), "media", "key").unwrap();
    let prepared = prepare(h.profile(), &writer.cwd, &item, 102).unwrap();
    let committed = writer
        .start_with_content(&prepared.text, 103, prepared.content)
        .unwrap();
    assert_eq!(
        committed[0]["content"][0]["ref"]["attachment"]["name"],
        "shot.png"
    );
    assert_eq!(
        committed[0]["content"][1]["ref"]["attachment"]["name"],
        "notes.txt"
    );
    assert!(
        edits::read_queue(h.profile(), "media")
            .unwrap()
            .1
            .is_empty()
    );
    release(h.profile(), &item, 104).unwrap();
    assert_eq!(
        fs::read(&prepared.images[0]).unwrap(),
        BASE64.decode(image).unwrap()
    );
    assert_eq!(fs::read_to_string(&prepared.files[0]).unwrap(), "abc");
    writer.finish(Ok(Outcome::Completed), 105).unwrap();
    drop(writer);
    assert!(!prepared.images[0].exists() && !prepared.files[0].exists());
    let page = history::open_with_cursor(h.profile(), 1, 2, "media").unwrap();
    assert!(
        page.frames[0]["messages"][0]
            .to_string()
            .contains("shot.png")
    );
}

#[test]
fn turn_edits_changed_media_keeps_the_queue_intact() {
    use edits::queue::{enqueue, prepare};
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("media", "codex", "")]));
    let file = h.project.join("source.txt");
    fs::write(&file, "abc").unwrap();
    let modified = fs::metadata(&file)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let input = json!({"text":"edit","attachments":[
        {"kind":"local","localPath":file,"size":3,"modified":modified}
    ]});
    let items = enqueue(h.profile(), "media", "key", &input, 101).unwrap();
    assert!(
        items[0]["content"][1]["ref"]["attachment"]
            .get("path")
            .is_none()
    );
    fs::write(&file, "changed").unwrap();
    assert!(prepare(h.profile(), &h.project, &items[0], 102).is_err());
    assert_eq!(edits::read_queue(h.profile(), "media").unwrap().1, items);
}

#[test]
fn user_media_is_committed_once_with_the_original_message() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("media", "codex", "")]));
    let mut writer = Writer::open(h.profile(), "media").unwrap();
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let input = json!({
        "text":"Review",
        "attachments":[
            {"kind":"picture","name":"shot.png","data":image},
            {"kind":"picture","name":"same.png","data":image},
            {"kind":"file","path":"src/lib.rs","size":10,"modified":10}
        ]
    });
    let content = user_content(&input).unwrap();
    assert_eq!(content.items.len(), 4);
    assert_eq!(content.blobs.len(), 2);
    let staged = writer.start_with_content("Review", 100, content).unwrap();
    let user = staged.last().unwrap();
    let hash = &user["content"][1]["ref"]["attachment"]["blob"];
    assert_eq!(hash.as_str().unwrap().len(), 64);
    assert_eq!(hash, &user["content"][2]["ref"]["attachment"]["blob"]);
    assert!(!user.to_string().contains(image));
    writer.finish(Ok(Outcome::Cancelled), 110).unwrap();
    drop(writer);
    let conn = db::open_threads_write(h.profile()).unwrap().unwrap();
    let (count, data): (u32, Vec<u8>) = conn
        .query_row(
            "SELECT count(*), data FROM blobs WHERE session_id='media'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(data, BASE64.decode(image).unwrap());
    drop(conn);
    let page = history::open_with_cursor(h.profile(), 1, 2, "media").unwrap();
    let message = &page.frames[0]["messages"][0];
    assert!(message["text"].as_str().unwrap().contains("lib.rs"));
    assert!(message.to_string().contains("shot.png"));
    assert!(
        user_content(&json!({"text":"Test","attachments":[
            {"kind":"picture","name":"bad.png","data":"YQ=="}
        ]}))
        .is_err()
    );
}

#[test]
fn creates_missing_threads_db_on_start_without_side_effects_in_open() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("fresh-s", "codex", "")]));

    let mut w = Writer::open(h.profile(), "fresh-s").unwrap();
    assert!(!h.profile().join("state").join("threads.db").exists());

    w.start("First message on fresh profile", 3_000).unwrap();
    assert!(h.profile().join("state").join("threads.db").exists());
    w.apply(&Event::Session("up-fresh".into()), 3_010).unwrap();
    w.apply(&Event::Text("Hello!".into()), 3_020).unwrap();
    w.finish(Ok(Outcome::Completed), 3_050).unwrap();

    let replay = history::open_with_cursor(h.profile(), 0, 1, "fresh-s").unwrap();
    let msgs = replay.frames[0]["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["text"], "First message on fresh profile");
    assert_eq!(msgs[1]["text"], "Hello!");
}
