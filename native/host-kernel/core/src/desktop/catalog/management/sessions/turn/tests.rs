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
fn cli_turns_only_persist_for_the_local_cli_starter() {
    let h = TurnHarness::new();
    let mut row = h.user_row("s1", "codex", "");
    h.write_sessions(json!([row]));
    assert_eq!(Writer::open_cli(h.profile(), "s1").err(), Some(RESTRICTED));
    row["startedBy"] = json!("external:cli");
    h.write_sessions(json!([row]));
    assert_eq!(Writer::open(h.profile(), "s1").err(), Some(RESTRICTED));
    assert_eq!(
        Writer::open_prompt(h.profile(), "s1").err(),
        Some(RESTRICTED)
    );
    let mut w = Writer::open_cli(h.profile(), "s1").unwrap();
    w.start("CLI prompt", 101).unwrap();
    w.apply(&Event::Session("upstream".into()), 102).unwrap();
    w.finish(Ok(Outcome::Completed), 103).unwrap();
    drop(w);
    let mut row = h.read_sessions()["sessions"][0].clone();
    assert_eq!(row["startedBy"], "external:cli");
    assert_eq!(row["acpSessionId"], "upstream");
    row["remoteStartedBy"] = json!("another-host");
    h.write_sessions(json!([row]));
    assert_eq!(Writer::open_cli(h.profile(), "s1").err(), Some(RESTRICTED));
    row["remoteStartedBy"] = Value::Null;
    row["startedBy"] = json!("external:other");
    h.write_sessions(json!([row]));
    assert_eq!(Writer::open_cli(h.profile(), "s1").err(), Some(RESTRICTED));
}

#[test]
fn settled_settings_undo_revalidates_every_field_and_consumes_the_card() {
    for stale in [false, true] {
        let h = TurnHarness::new();
        h.write_sessions(json!([h.user_row("s1", "codex", "upstream")]));
        h.write_settings(
            json!({"version":1, "appearance":{"theme":"dark","codeLigatures":!stale},
            "general":{"sendKey":"mod-enter"}}),
        );
        let entry = json!({
            "kind":"settings_change","id":"e:0","asked":true,"outcome":{"kind":"changed"},
            "items":[
                {"id":"appearance.color-mode","name":"Mode","place":"App",
                    "from":{"text":"Light","value":"light"},"to":{"text":"Dark","value":"dark"}},
                {"id":"appearance.code-ligatures","name":"Ligatures","place":"App",
                    "from":{"text":"Off","value":false},"to":{"text":"On","value":true}}
            ]
        });
        let conn = h.init_threads_db(20);
        conn.execute(
            "INSERT INTO threads VALUES ('s1','codex','upstream','{}',1,100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries VALUES ('s1',0,0,'e:0','settings_change',?1,NULL)",
            [entry.to_string()],
        )
        .unwrap();
        drop(conn);
        let project = |v: &Value| {
            history::review::project_review_entry(v.as_object().unwrap())
                .unwrap()
                .unwrap()["info"]["review"]
                .clone()
        };
        let mut data = json!({"action":"decide","decision":"undo",
            "anchor":history::message_anchor("s1","e:0"), "digest":"invalid"});
        assert_eq!(
            edits::undo_settings(h.profile(), "s1", &data, 42).err(),
            Some("conflict")
        );
        data["digest"] = project(&entry)["digest"].clone();
        let result = edits::undo_settings(h.profile(), "s1", &data, 42)
            .unwrap()
            .unwrap();
        assert_eq!(result.stale, stale);
        assert_eq!(
            result.entry["outcome"][if stale { "stale" } else { "undone" }],
            true
        );
        let raw = crate::desktop::settings::load_settings(h.profile(), false, None)
            .unwrap()
            .0;
        assert_eq!(
            raw["appearance"]["theme"],
            if stale { "dark" } else { "light" }
        );
        assert_eq!(raw["appearance"]["codeLigatures"], false);
        assert_eq!(raw["general"]["sendKey"], "mod-enter");
        assert_eq!(project(&h.db_entries("s1")[0].4)["actions"], json!([]));
        assert_eq!(
            edits::undo_settings(h.profile(), "s1", &data, 43).err(),
            Some("conflict")
        );
        let mut legacy = entry;
        legacy["items"][0]["id"] = json!("general.strict-permissions");
        assert_eq!(project(&legacy)["actions"], json!([]));
    }
}

#[test]
fn quiet_turn_failures_keep_safe_reasons_and_remain_retryable() {
    for (code, title) in [
        ("turn_timeout", "Turn timed out"),
        ("connection_closed", "Agent disconnected"),
    ] {
        let h = TurnHarness::new();
        h.write_sessions(json!([h.user_row("s1", "codex", "")]));
        let mut w = Writer::open(h.profile(), "s1").unwrap();
        w.start("wait", 100).unwrap();
        w.apply(&Event::Session("upstream".into()), 101).unwrap();
        w.finish(Err(code), 102).unwrap();
        drop(w);
        let notice = &h.db_entries("s1")[1].4;
        assert_eq!(notice["cause"], "turn_failed");
        assert_eq!(notice["title"], title);
        assert_eq!(notice["description"], code);
        assert_eq!(h.read_sessions()["sessions"][0]["lastTurn"]["error"], code);
        assert!(Writer::open_retry(h.profile(), "s1").is_ok());
    }
    assert_eq!(sanitize_error_code("untrusted reason"), "turn_failed");
}

#[test]
fn retry_reuses_an_unsent_message_and_continues_after_partial_output() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    assert_eq!(
        Writer::open_retry(h.profile(), "s1").err(),
        Some("retry_failed")
    );
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    let user = w.start("original", 100).unwrap()[0].clone();
    w.apply(&Event::Session("upstream".into()), 101).unwrap();
    w.finish(Err("auth_required"), 102).unwrap();
    drop(w);
    let replay = history::open_with_cursor(h.profile(), 1, 1, "s1").unwrap();
    assert_eq!(replay.frames[0]["info"]["status"], "auth_required");
    let (mut w, input) = Writer::open_retry(h.profile(), "s1").unwrap();
    assert_eq!(input.text, "original");
    let added = w
        .start_with_content(&input.text, 103, input.content)
        .unwrap();
    assert!(!added.iter().any(|entry| entry["kind"] == "user"));
    w.apply(&Event::Text("part".into()), 104).unwrap();
    w.finish(Err("timeout"), 105).unwrap();
    drop(w);
    let entries = h.db_entries("s1");
    assert_eq!(entries[0].4["id"], user["id"]);
    assert_eq!(entries[1].4["dismissed"], true);
    assert_eq!(entries.iter().filter(|e| e.3 == "user").count(), 1);
    let (mut w, input) = Writer::open_retry(h.profile(), "s1").unwrap();
    assert!(input.text.contains("without repeating completed work"));
    let added = w
        .start_with_content(&input.text, 106, input.content)
        .unwrap();
    assert_eq!(added[0]["from"]["event"]["kind"], "retried");
    w.finish(Ok(Outcome::Completed), 107).unwrap();
    drop(w);
    assert_eq!(
        Writer::open_retry(h.profile(), "s1").err(),
        Some("retry_failed")
    );
    let replay = history::open_with_cursor(h.profile(), 1, 2, "s1").unwrap();
    assert_eq!(replay.frames[0]["info"]["status"], "closed");
}

#[test]
fn retry_rehydrates_only_an_unchanged_session_image() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("media", "codex", "")]));
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let input = json!({"text":"describe","attachments":[
        {"kind":"picture","name":"shot.png","data":image}
    ]});
    let mut w = Writer::open(h.profile(), "media").unwrap();
    w.start_with_content("describe", 101, user_content(&input).unwrap())
        .unwrap();
    w.finish(Err("agent_unavailable"), 102).unwrap();
    drop(w);
    let (retry, prepared) = Writer::open_retry(h.profile(), "media").unwrap();
    assert_eq!(prepared.text, "describe");
    assert_eq!(
        fs::read(&prepared.images[0]).unwrap(),
        BASE64.decode(image).unwrap()
    );
    let path = prepared.images[0].clone();
    drop((retry, prepared));
    assert!(!path.exists());
    let conn = Connection::open(h.profile().join("state/threads.db")).unwrap();
    assert_eq!(
        conn.execute("UPDATE blobs SET data=x'00' WHERE session_id='media'", [])
            .unwrap(),
        1
    );
    drop(conn);
    assert_eq!(
        Writer::open_retry(h.profile(), "media").err(),
        Some("invalid_blob")
    );
    assert_ne!(h.db_entries("media")[1].4["dismissed"], true);
}

#[test]
fn quota_retry_requires_a_due_same_agent_turn_and_prefers_the_queue() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("original", 100).unwrap();
    w.apply(&Event::Session("upstream".into()), 101).unwrap();
    w.finish(Err("turn_failed"), 102).unwrap();
    drop(w);
    let mut rows = h.read_sessions()["sessions"].clone();
    rows[0]["lastTurn"] = json!({"reason":"limit","endedAt":102,"continuesAt":200});
    h.write_sessions(rows.clone());
    assert_eq!(
        Writer::open_after_limit(h.profile(), "s1", 30199).err(),
        Some("retry_failed")
    );
    let (w, input, queued) = Writer::open_after_limit(h.profile(), "s1", 30200).unwrap();
    assert!(w.is_limit_continuation());
    assert!(input.text.starts_with("The plan limit"));
    assert!(queued.is_none());
    drop(w);
    rows[0]["lastTurn"]["continuesBy"] = json!("pi");
    h.write_sessions(rows.clone());
    assert_eq!(
        Writer::open_after_limit(h.profile(), "s1", 30201).err(),
        Some("handoff_required")
    );
    rows[0]["lastTurn"] =
        json!({"reason":"failed","failureReason":"usage_limit","endedAt":102,"continuesAt":200});
    rows[0]["queue"] =
        json!([{"id":"q1","at":103,"content":[{"type":"text","text":"new request"}]}]);
    h.write_sessions(rows);
    let (mut w, input, queued) = Writer::open_after_limit(h.profile(), "s1", 30202).unwrap();
    assert_eq!(queued.unwrap()["id"], "q1");
    assert_eq!(input.text, "new request");
    w.start_with_content(&input.text, 30203, input.content)
        .unwrap();
    assert!(h.read_sessions()["sessions"][0]["lastTurn"].is_null());
    assert!(edits::read_queue(h.profile(), "s1").unwrap().1.is_empty());
    w.finish(Ok(Outcome::Completed), 30204).unwrap();
    assert_eq!(
        Writer::open_after_limit(h.profile(), "s1", 30205).err(),
        Some("retry_failed")
    );
}

#[test]
fn main_turn_preserves_side_chat_and_its_clear_while_streaming() {
    use crate::desktop::sidechat::{StoredSideChat, load_session_side_meta, persist_side_chat};
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("first", 100).unwrap();
    let side = StoredSideChat {
        answer_agent: Some("pi".into()),
        entries: Vec::new(),
    };
    persist_side_chat(h.profile(), "s1", "codex", &side, &[], 101).unwrap();
    w.apply(&Event::Session("upstream".into()), 102).unwrap();
    w.finish(Ok(Outcome::Completed), 103).unwrap();
    drop(w);
    assert_eq!(
        load_session_side_meta(h.profile(), "s1").unwrap().stored,
        side
    );
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("second", 104).unwrap();
    persist_side_chat(
        h.profile(),
        "s1",
        "codex",
        &StoredSideChat::default(),
        &[],
        105,
    )
    .unwrap();
    w.finish(Ok(Outcome::Completed), 106).unwrap();
    drop(w);
    assert!(
        load_session_side_meta(h.profile(), "s1")
            .unwrap()
            .stored
            .answer_agent
            .is_none()
    );
}

#[test]
fn failed_rewind_fork_reserves_old_ids_and_put_back_keeps_the_later_failure() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    let first = w.start("original", 100).unwrap()[0].clone();
    w.apply(&Event::Session("upstream".into()), 101).unwrap();
    w.finish(Ok(Outcome::Completed), 102).unwrap();
    drop(w);
    let anchor = history::message_anchor("s1", first["id"].as_str().unwrap());
    let cut = json!({"action":"rewind","anchor":anchor,"confirmed":true,"draftText":"draft"});
    let put = json!({"action":"putBack","expectedTurns":1,"confirmed":true});
    edits::rewind(h.profile(), "s1", &cut, false, 103).unwrap();
    let mut w = Writer::open_prompt(h.profile(), "s1").unwrap();
    let replacement = w.start("replacement", 104).unwrap()[0].clone();
    assert_ne!(first["id"], replacement["id"]);
    w.finish(Err("agent_unavailable"), 105).unwrap();
    drop(w);
    let restored = edits::rewind(h.profile(), "s1", &put, false, 106).unwrap();
    assert_eq!(restored["draftText"], "draft");
    let entries = h.db_entries("s1");
    assert_eq!(entries[0].4["id"], first["id"]);
    assert_eq!(entries[2].4["id"], replacement["id"]);
    assert_eq!(entries[3].4["cause"], "turn_failed");
    edits::rewind(h.profile(), "s1", &cut, false, 107).unwrap();
    let mut w = Writer::open_prompt(h.profile(), "s1").unwrap();
    w.start("new branch", 108).unwrap();
    w.apply(&Event::Session("fresh".into()), 109).unwrap();
    w.finish(Ok(Outcome::Completed), 110).unwrap();
    drop(w);
    assert!(h.read_sessions()["sessions"][0]["rewound"].is_null());
    assert_eq!(
        Writer::open(h.profile(), "s1").unwrap().resume.as_deref(),
        Some("fresh")
    );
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
    // Local, confirmed undo stays available after an agent was disabled.
    h.write_settings(json!({"version":1,"disabledAgents":["codex"]}));
    assert_eq!(
        Writer::open(h.profile(), "s1").err(),
        Some("agent_unavailable")
    );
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
fn tool_updates_keep_one_streaming_reply_in_live_and_saved_history() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    let mut live = history::live::Projection::new("s1", 0, 1, 0, false);
    live.apply(w.start("Measure", 100).unwrap(), true).unwrap();
    let tool = |id: &str, status: &str| Event::Tool {
        id: id.into(),
        title: "Run benchmark".into(),
        body: status.into(),
        status: status.into(),
    };
    let started = w.apply(&tool("bench", "in_progress"), 101).unwrap();
    live.apply(started, true).unwrap();
    let prefix = w.apply(&Event::Text("耗时降".into()), 102).unwrap();
    live.apply(prefix, true).unwrap();

    let update = w.apply(&tool("bench", "completed"), 103).unwrap();
    assert_eq!(update.len(), 1);
    assert_eq!(update[0]["status"], "completed");
    live.apply(update, true).unwrap();
    let suffix = w.apply(&Event::Text("到 0.53 毫秒。".into()), 104).unwrap();
    let frame = live.apply(suffix, true).unwrap().unwrap();
    assert_eq!(frame["append"]["index"], 2);
    assert_eq!(frame["append"]["baseBytes"], "耗时降".len());
    assert_eq!(frame["append"]["text"], "到 0.53 毫秒。");

    let next = w.apply(&tool("verify", "in_progress"), 105).unwrap();
    assert_eq!(next[0]["streaming"], false);
    assert_eq!(next[1]["kind"], "tool");
    w.finish(Ok(Outcome::Completed), 106).unwrap();
    let replay = history::open_with_cursor(h.profile(), 0, 1, "s1").unwrap();
    let messages = replay.frames[0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[2]["kind"], "assistant");
    assert_eq!(messages[2]["text"], "耗时降到 0.53 毫秒。");
}

#[test]
fn refreshing_a_pending_permission_keeps_the_current_thought_open() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("Check", 100).unwrap();
    let request = Event::Permission {
        request: "p1".into(),
        title: "Run checks".into(),
        detail: String::new(),
        options: vec![json!({"id":"deny", "name":"Reject", "kind":"reject_once"})],
    };
    w.apply(&Event::Text("Starting".into()), 101).unwrap();
    let first = w.apply(&request, 102).unwrap();
    assert_eq!(first[0]["streaming"], false);
    let thought = w.apply(&Event::Reasoning("Checking ".into()), 103).unwrap();
    let refresh = w.apply(&request, 104).unwrap();
    assert_eq!(refresh.len(), 1);
    assert_eq!(refresh[0]["id"], first[1]["id"]);
    let continued = w.apply(&Event::Reasoning("files.".into()), 105).unwrap();
    assert_eq!(continued[0]["id"], thought[0]["id"]);
    assert_eq!(continued[0]["markdown"], "Checking files.");
}

#[test]
fn long_stream_flushes_only_new_bytes_at_a_fixed_clock() {
    for [event, next] in [
        [Event::Text, Event::Reasoning],
        [Event::Reasoning, Event::Text],
    ] {
        let h = TurnHarness::new();
        h.write_sessions(json!([h.user_row("s1", "codex", "")]));
        let mut w = Writer::open(h.profile(), "s1").unwrap();
        let now = 1_000;
        w.start("Write", now).unwrap();
        let version = w.thread_updated_at;
        let prefix = "a".repeat(FLUSH_BYTES_THRESHOLD);
        w.apply(&event(prefix.clone()), now).unwrap();
        assert_eq!(w.thread_updated_at, version + 1);
        for _ in 0..100 {
            w.apply(&event("b".into()), now).unwrap();
        }
        assert_eq!(w.thread_updated_at, version + 1);
        assert_eq!(h.db_entries("s1")[1].4["markdown"], prefix);
        w.apply(&event("c".repeat(FLUSH_BYTES_THRESHOLD - 100)), now)
            .unwrap();
        assert_eq!(w.thread_updated_at, version + 2);
        w.apply(&next("d".into()), now).unwrap();
        assert_eq!(w.thread_updated_at, version + 2);
        w.apply(&next("e".into()), now + FLUSH_INTERVAL_MS).unwrap();
        assert_eq!(w.thread_updated_at, (now + FLUSH_INTERVAL_MS) as i64);
        let entries = h.db_entries("s1");
        assert_eq!(
            entries[1].4["markdown"].as_str().unwrap().len(),
            2 * FLUSH_BYTES_THRESHOLD
        );
        assert_eq!(entries[1].4["streaming"], false);
        assert_eq!(entries[2].4["markdown"], "de");
    }
}

#[test]
fn usage_record_counts_committed_deltas_once_per_turn_and_normalized_model() {
    use crate::desktop::usage;

    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let now = crate::desktop::jobs::storage::now_ms() as u64;
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("First", now).unwrap();
    w.apply(&Event::Session("upstream".into()), now).unwrap();
    for model in ["openai/gpt-5.4", "gpt-5.4", "gpt-5.4-mini"] {
        w.apply(
            &Event::Usage(json!({
                "model":model, "tokens":{"input":9000,"output":3000},
                "last":{"input":10,"cacheRead":5,"output":4,"thought":2}
            })),
            now,
        )
        .unwrap();
    }
    assert!(w.take_usage_record().is_none());
    let entries = w.finish(Ok(Outcome::Completed), now).unwrap();
    let record = w.take_usage_record().unwrap();
    assert_eq!(record.agent(), "codex");
    assert!(w.take_usage_record().is_none());
    let file = h.profile().join("state/usage.db");
    assert!(!file.exists());
    record.write(h.profile()).unwrap();
    record.write(h.profile()).unwrap();
    let key = format!(
        "ob:s1:{}:gpt-5.4",
        entries.last().unwrap()["id"].as_str().unwrap()
    );
    let conn = Connection::open(&file).unwrap();
    let recorded: (String, String, i64) = conn
        .query_row(
            "SELECT session_id, project, input FROM usage WHERE key = ?1 AND source = 'kettu'",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(recorded, ("upstream".to_owned(), h.project_str(), 20));
    drop(conn);

    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("Second", now).unwrap();
    w.apply(
        &Event::Usage(json!({"model":"gpt-5.4","input":7,"output":1})),
        now,
    )
    .unwrap();
    w.finish(Ok(Outcome::Cancelled), now).unwrap();
    w.take_usage_record().unwrap().write(h.profile()).unwrap();
    let snap = usage::service(
        h.profile(),
        &json!({}),
        &json!({"action":"load","scope":"kettu","range":"7"}),
    )
    .unwrap();
    let summary = &snap["summary"];
    assert_eq!(summary["sources"]["codex"], "kettu");
    let day = &summary["days"][0];
    assert_eq!(day["turns"], 2);
    assert_eq!(day["input"], 37);
    assert_eq!(day["output"], 13);
    assert_eq!(day["reasoning"], 0);
    assert_eq!(day["cacheRead"], 15);
    let models = summary["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert!(
        models
            .iter()
            .any(|m| m["model"] == "gpt-5.4" && m["turns"] == 2)
    );
    assert!(
        models
            .iter()
            .any(|m| m["model"] == "gpt-5.4-mini" && m["turns"] == 1)
    );
}

#[test]
fn usage_record_keeps_unnamed_models_and_only_adds_separate_qwen_reasoning() {
    let h = TurnHarness::new();
    let mut row = h.user_row("s1", "qwen", "");
    row["config"] = json!({});
    h.write_sessions(json!([row]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("Run", 100).unwrap();
    w.apply(
        &Event::Usage(json!({"input":10,"output":4,"thought":2,"total":16})),
        101,
    )
    .unwrap();
    w.apply(
        &Event::Usage(json!({"model":"other","input":10,"output":6,"thought":2,"total":16})),
        102,
    )
    .unwrap();
    w.finish(Ok(Outcome::Completed), 103).unwrap();
    w.take_usage_record().unwrap().write(h.profile()).unwrap();
    let conn = Connection::open(h.profile().join("state/usage.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT model, reasoning FROM usage ORDER BY model")
        .unwrap();
    let values = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(values, [("".into(), Some(2)), ("other".into(), None)]);
}

#[test]
fn usage_record_preserves_transcript_when_the_statistics_store_fails() {
    let h = TurnHarness::new();
    h.write_sessions(json!([h.user_row("s1", "codex", "")]));
    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("Context only", 100).unwrap();
    w.apply(&Event::Usage(json!({"used":123,"size":500})), 101)
        .unwrap();
    w.finish(Ok(Outcome::Completed), 102).unwrap();
    assert!(w.take_usage_record().is_none());

    let mut w = Writer::open(h.profile(), "s1").unwrap();
    w.start("With usage", 103).unwrap();
    w.apply(&Event::Usage(json!({"input":10,"output":5})), 104)
        .unwrap();
    w.finish(Ok(Outcome::Completed), 105).unwrap();
    let file = h.profile().join("state/usage.db");
    fs::write(&file, b"invalid database").unwrap();
    assert_eq!(
        w.take_usage_record().unwrap().write(h.profile()),
        Err("request_failed")
    );
    assert_eq!(fs::read(&file).unwrap(), b"invalid database");
    assert_eq!(h.db_entries("s1").last().unwrap().4["kind"], "turn_end");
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

    // A malformed interruption is not a resumable session.
    let mut bad_int = h.user_row("s-bad-int", "codex", "");
    bad_int["interrupted"] = json!({ "at": 100, "reason": "unknown_reason" });
    h.write_sessions(json!([bad_int]));
    assert_eq!(
        Writer::open(h.profile(), "s-bad-int").err(),
        Some("invalid_interruption")
    );

    // Busy queued session -> session_busy.
    let mut queued = h.user_row("s-queued", "codex", "");
    queued["queue"] = json!([{ "id": "q1", "text": "waiting" }]);
    h.write_sessions(json!([queued]));
    assert_eq!(
        Writer::open(h.profile(), "s-queued").err(),
        Some("session_busy")
    );

    // The stored agent session must still match the index.
    h.write_sessions(json!([h.user_row("s-mismatch", "codex", "up-a")]));
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('s-mismatch', 'codex', 'up-b', ?1, 0, 100)",
        [db::EMPTY_STORED_SESSION_JSON],
    )
    .unwrap();
    assert_eq!(
        Writer::open(h.profile(), "s-mismatch").err(),
        Some("conflict")
    );

    // An entry cannot claim another entry's id.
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
    assert_eq!(
        Writer::open(h.profile(), "s-bad-entry").err(),
        Some("invalid_entry")
    );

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

#[test]
fn user_content_accepts_multibyte_names_and_home_scoped_local_paths() {
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let home = if cfg!(windows) {
        std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\tester".to_owned())
    } else {
        std::env::var("HOME").unwrap_or_else(|_| "/home/tester".to_owned())
    };
    let local_file = PathBuf::from(&home).join("图片").join("截图 1.png");
    let secret_file = PathBuf::from(&home).join("ghp_123456789012345678901234567890123456.txt");

    let content = user_content(&json!({
        "text": "看图",
        "attachments": [
            {"kind": "picture", "name": "图片 1.png", "data": image},
            {"kind": "localImage", "localPath": local_file, "size": 67, "modified": 1000},
        ]
    }))
    .unwrap();
    assert_eq!(content.items.len(), 3);
    assert_eq!(
        content.items[1]["ref"]["attachment"]["name"],
        json!("图片 1.png")
    );
    assert_eq!(
        content.items[2]["ref"]["attachment"]["name"],
        json!("截图 1.png")
    );

    assert_eq!(
        user_content(&json!({
            "text": "",
            "attachments": [
                {"kind": "local", "localPath": secret_file, "size": 3, "modified": 1000}
            ]
        }))
        .err(),
        Some("operation_restricted")
    );
}
