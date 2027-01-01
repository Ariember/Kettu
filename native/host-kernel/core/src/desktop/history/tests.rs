//! Focused unit tests for read-only desktop history replay.

use super::*;
use crate::desktop::entries::ENTRY_GZIP_PREFIX;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(1);

struct TempProfile {
    root: PathBuf,
}

impl TempProfile {
    fn new(tag: &str) -> Self {
        let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let root = std::env::temp_dir().join(format!("oinas-history-test-{tag}-{pid}-{seq}"));
        let state = root.join("state");
        fs::create_dir_all(&state).expect("create temp profile state dir");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    fn write_sessions(&self, sessions: Value) {
        let payload = json!({
            "version": 1,
            "sessions": sessions,
        });
        fs::write(
            self.state_dir().join("sessions.json"),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
    }

    fn write_state_json(&self, filename: &str, payload: Value) {
        fs::write(
            self.state_dir().join(filename),
            serde_json::to_vec(&payload).unwrap(),
        )
        .unwrap();
    }

    fn open_threads_rw(&self, v20: bool) -> Connection {
        let db_path = self.state_dir().join("threads.db");
        let conn = Connection::open(&db_path).unwrap();
        let entries_ddl = if v20 {
            "CREATE TABLE entries (
                session_id TEXT NOT NULL,
                pos INTEGER NOT NULL,
                turn INTEGER NOT NULL,
                entry_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                json TEXT NOT NULL,
                json_zstd BLOB,
                PRIMARY KEY (session_id, pos)
            ) STRICT, WITHOUT ROWID;"
        } else {
            "CREATE TABLE entries (
                session_id TEXT NOT NULL,
                pos INTEGER NOT NULL,
                turn INTEGER NOT NULL,
                entry_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                json TEXT NOT NULL,
                PRIMARY KEY (session_id, pos)
            ) STRICT, WITHOUT ROWID;"
        };
        conn.execute_batch(&format!(
            "CREATE TABLE threads (
                session_id TEXT PRIMARY KEY,
                agent_id TEXT NOT NULL,
                acp_session_id TEXT NOT NULL,
                session_json TEXT NOT NULL,
                next_pos INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            ) STRICT;
            {entries_ddl}
            CREATE UNIQUE INDEX entries_by_id ON entries (session_id, entry_id);
            CREATE INDEX entries_by_kind ON entries (session_id, kind, pos);
            CREATE TABLE blobs (
                session_id TEXT NOT NULL,
                hash TEXT NOT NULL,
                mime TEXT NOT NULL,
                data BLOB NOT NULL,
                PRIMARY KEY (session_id, hash)
            ) STRICT, WITHOUT ROWID;
            CREATE TABLE set_aside (
                session_id TEXT NOT NULL,
                pos INTEGER NOT NULL,
                entry_id TEXT NOT NULL,
                json TEXT NOT NULL,
                PRIMARY KEY (session_id, pos)
            ) STRICT, WITHOUT ROWID;"
        ))
        .unwrap();
        if v20 {
            conn.execute_batch(
                "CREATE TABLE blob_refs (
                    session_id TEXT NOT NULL,
                    hash TEXT NOT NULL,
                    mime TEXT NOT NULL,
                    size INTEGER NOT NULL,
                    PRIMARY KEY (session_id, hash)
                ) STRICT, WITHOUT ROWID;",
            )
            .unwrap();
        }
        conn
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn base_session_record(id: &str, agent_id: &str) -> Value {
    json!({
        "id": id,
        "agentId": agent_id,
        "acpSessionId": "acp-1",
        "projectPath": "C:/repo",
        "title": "Agent title",
        "customTitle": "User title",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_123_000i64,
        "lastViewedAt": 1_700_000_120_000i64,
        "parentId": null,
        "origin": "user",
        "description": null,
        "branch": "main",
        "lastTurn": {
            "reason": "completed",
            "endedAt": 1_700_000_122_000i64
        }
    })
}

fn base_stored_session() -> Value {
    json!({
        "title": "Stale thread title",
        "config": [
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "value": "claude-sonnet-4-6",
                "choices": [
                    { "value": "claude-sonnet-4-6", "name": "Sonnet 4.6" }
                ]
            },
            {
                "id": "mode",
                "name": "Mode",
                "category": "mode",
                "type": "select",
                "value": "acceptEdits",
                "choices": [
                    { "value": "acceptEdits", "name": "Accept edits" }
                ]
            }
        ],
        "commands": [
            { "name": "swarm", "description": "Coordinate workers" }
        ],
        "usage": {
            "used": 25000,
            "size": 200000,
            "tokens": {
                "total": 30000,
                "input": 10000,
                "output": 5000,
                "thought": null,
                "cacheRead": 15000,
                "cacheWrite": 0
            },
            "cost": {
                "amount": 0.42,
                "currency": "USD",
                "source": "estimated",
                "partial": false
            },
            "cache": {
                "lastRequestAt": 1_700_000_100_000i64,
                "ttl": 300_000i64
            }
        },
        "subagent": null,
        "context": null,
        "sideChat": null,
        "speed": null,
        "lastRequest": null,
        "turnCache": null
    })
}

fn empty_stored_session() -> Value {
    json!({
        "title": null,
        "config": [],
        "commands": [],
        "usage": null,
        "subagent": null,
        "context": null,
        "sideChat": null,
        "speed": null,
        "lastRequest": null,
        "turnCache": null
    })
}

fn ktgz_encode(json: &str) -> String {
    let mut enc = GzEncoder::new(Vec::new(), Compression::new(3));
    enc.write_all(json.as_bytes()).unwrap();
    let gz = enc.finish().unwrap();
    format!("{ENTRY_GZIP_PREFIX}{}", STANDARD.encode(gz))
}

#[test]
fn unicode_tool_titles_preserve_mcp_classification() {
    for title in [
        "\u{67e5}\u{770b} README.md",
        "Run a\u{1f600}",
        "mcp_",
        "MCP_x y",
    ] {
        assert_eq!(mcp_display("execute", title, None), None);
    }
    for title in ["Run MCP_example", "mcp_\u{67e5}\u{770b}"] {
        assert_eq!(mcp_display("execute", title, None), Some(json!({})));
    }
}

#[test]
fn unicode_model_names_do_not_imply_a_known_cache_provider() {
    for agent in ["claude-code", "gemini"] {
        assert_eq!(
            provider_for_cache_no_account(agent, Some("local/\u{4e2d}\u{6587}\u{6a21}\u{578b}")),
            None
        );
    }
}

#[test]
fn replays_idle_session_with_tools_diffs_usage_and_side_frame() {
    let tmp = TempProfile::new("basic");
    let child_record = json!({
        "id": "child-1",
        "agentId": "claude-code",
        "acpSessionId": "acp-child",
        "projectPath": "C:/repo",
        "title": "Child",
        "createdAt": 1_700_000_001_000i64,
        "updatedAt": 1_700_000_002_000i64,
        "lastViewedAt": null,
        "parentId": "sess-1",
        "origin": "subagent",
        "description": null,
        "branch": null
    });
    tmp.write_sessions(json!([
        base_session_record("sess-1", "claude-code"),
        child_record
    ]));

    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            "sess-1",
            "claude-code",
            "acp-1",
            serde_json::to_string(&base_stored_session()).unwrap(),
            8i64,
            1_700_000_123_000i64
        ],
    )
    .unwrap();

    let entries = [
        (
            0i64,
            0i64,
            "e:0",
            "user",
            json!({
                "kind": "user",
                "id": "e:0",
                "at": 1_700_000_000_500i64,
                "content": [{ "type": "text", "text": "<kettu-bot-context>hidden</kettu-bot-context>\nHello world" }]
            })
            .to_string(),
        ),
        (
            1,
            0,
            "e:1",
            "thought",
            ktgz_encode(
                &json!({
                    "kind": "thought",
                    "id": "e:1",
                    "markdown": "Thinking with CJK \u{4e2d}\u{6587} \u{1f600}",
                    "streaming": true
                })
                .to_string(),
            ),
        ),
        (
            2,
            0,
            "e:2",
            "tool",
            json!({
                "kind": "tool",
                "id": "e:2",
                "toolKind": "edit",
                "title": "\u{7f16}\u{8f91} src/lib.rs",
                "status": "completed",
                "locations": [{ "path": "src\\lib.rs", "line": 1 }],
                "content": [{
                    "type": "diff",
                    "path": "src\\lib.rs",
                    "oldText": "a\nb\n",
                    "newText": "a\nc\n"
                }],
                "permission": null,
                "permissionResult": null
            })
            .to_string(),
        ),
        (
            3,
            0,
            "e:3",
            "subagent",
            json!({
                "kind": "subagent",
                "id": "e:3",
                "sessionId": "child-1"
            })
            .to_string(),
        ),
        (
            4,
            0,
            "e:4",
            "subagent",
            json!({
                "kind": "subagent",
                "id": "e:4",
                "sessionId": "not-a-child"
            })
            .to_string(),
        ),
        (
            5,
            0,
            "e:5",
            "tool",
            json!({
                "kind": "tool",
                "id": "e:5",
                "toolKind": "execute",
                "title": "Run tests",
                "status": "in_progress",
                "locations": [],
                "content": [],
                "permission": { "requestId": "req-1", "options": [] },
                "permissionResult": null
            })
            .to_string(),
        ),
        (
            6,
            0,
            "e:6",
            "agent",
            json!({
                "kind": "agent",
                "id": "e:6",
                "markdown": "All done!",
                "attachments": [],
                "streaming": true,
                "at": 1_700_000_010_000i64
            })
            .to_string(),
        ),
        (
            7,
            0,
            "e:7",
            "turn_end",
            json!({
                "kind": "turn_end",
                "id": "e:7",
                "stopReason": "end_turn",
                "durationMs": 4200,
                "usage": {
                    "models": [{
                        "model": "claude-sonnet-4-6",
                        "input": 100,
                        "output": 50,
                        "cacheRead": 200,
                        "cacheWrite": 10,
                        "costUsd": 0.01
                    }],
                    "costUsd": 0.01
                }
            })
            .to_string(),
        ),
    ];
    for (pos, turn, eid, kind, raw) in entries {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            params!["sess-1", pos, turn, eid, kind, raw],
        )
        .unwrap();
    }
    drop(conn);

    let frames = open(tmp.path(), 3, 7, "sess-1").expect("open succeeds");
    assert_eq!(frames.len(), 2);

    let thread = &frames[0];
    assert_eq!(thread["v"], 1);
    assert_eq!(thread["op"], "thread");
    assert_eq!(thread["id"], 3);
    assert_eq!(thread["epoch"], 7);
    assert_eq!(thread["from"], 0);
    assert_eq!(thread["running"], false);
    assert_eq!(thread["more"], false);
    assert_eq!(thread["paused"], false);

    assert_eq!(thread["info"]["status"], "closed");
    assert_eq!(thread["info"]["title"], "User title");
    assert_eq!(thread["info"]["model"], "Sonnet 4.6");
    assert_eq!(thread["info"]["mode"], "Accept edits");
    assert_eq!(thread["info"]["modeLook"], "edits");
    assert_eq!(thread["info"]["fullAccess"], false);
    assert_eq!(thread["info"]["contextPercent"], 13);
    assert_eq!(thread["info"]["swarmSupported"], true);
    assert_eq!(thread["info"]["cacheExpiry"]["estimate"], false);

    let msgs = thread["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 6);
    assert_eq!(msgs[0]["kind"], "user");
    assert_eq!(msgs[0]["text"], "Hello world");
    assert_eq!(msgs[0]["anchor"], message_anchor("sess-1", "e:0"));

    assert_eq!(msgs[1]["kind"], "tool");
    assert_eq!(msgs[1]["title"], "Thinking");
    assert_eq!(
        msgs[1]["body"],
        "Thinking with CJK \u{4e2d}\u{6587} \u{1f600}"
    );
    assert!(msgs[1].get("info").is_none());

    assert_eq!(msgs[2]["kind"], "tool");
    assert_eq!(msgs[2]["title"], "\u{7f16}\u{8f91} src/lib.rs");
    assert!(msgs[2]["info"].get("mcpDisplay").is_none());
    assert_eq!(msgs[2]["info"]["path"], "src/lib.rs");
    assert_eq!(msgs[2]["info"]["changes"][0]["additions"], 1);
    assert_eq!(msgs[2]["info"]["changes"][0]["deletions"], 1);

    assert_eq!(msgs[3]["kind"], "subagent");
    assert_eq!(msgs[3]["sessionId"], "child-1");

    assert_eq!(msgs[4]["kind"], "permission");
    assert_eq!(msgs[4]["approved"], false);
    assert_eq!(msgs[4]["result"], "withdrawn");

    assert_eq!(msgs[5]["kind"], "assistant");
    assert_eq!(msgs[5]["text"], "All done!");
    assert_eq!(msgs[5]["turnEnd"]["stopReason"], "end_turn");
    assert_eq!(msgs[5]["turnEnd"]["usage"]["costUsd"], 0.01);

    let side = &frames[1];
    assert_eq!(side["v"], 1);
    assert_eq!(side["op"], "side");
    assert_eq!(side["id"], 3);
    assert_eq!(side["epoch"], 7);
    assert_eq!(side["chat"]["route"], "none");
}

#[test]
fn paginates_multi_turn_history_and_propagates_earlier_plan() {
    let tmp = TempProfile::new("paging");
    tmp.write_sessions(json!([base_session_record("sess-p", "claude-code")]));
    let conn = tmp.open_threads_rw(false);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            "sess-p",
            "claude-code",
            "acp-1",
            serde_json::to_string(&base_stored_session()).unwrap(),
            80i64,
            1_700_000_123_000i64
        ],
    )
    .unwrap();

    for pos in 0..80i64 {
        let turn = (pos / 10) * 10;
        let eid = format!("e:{pos}");
        let (kind, entry) = if pos == 1 {
            (
                "plan",
                json!({
                    "kind": "plan",
                    "id": eid,
                    "updatedAt": 1_700_000_050_000i64,
                    "items": [
                        { "content": "First step", "status": "completed" },
                        { "content": "Second step", "status": "pending" }
                    ]
                }),
            )
        } else if pos % 10 == 0 {
            (
                "user",
                json!({
                    "kind": "user",
                    "id": eid,
                    "content": [{ "type": "text", "text": format!("prompt {pos}") }]
                }),
            )
        } else {
            (
                "agent",
                json!({
                    "kind": "agent",
                    "id": eid,
                    "markdown": format!("reply {pos}"),
                    "attachments": [],
                    "streaming": false
                }),
            )
        };
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["sess-p", pos, turn, eid, kind, entry.to_string()],
        )
        .unwrap();
    }
    drop(conn);

    let first = open_with_cursor(tmp.path(), 1, 2, "sess-p").expect("initial open");
    assert_eq!(first.older, Some(20));
    assert_eq!(first.frames.len(), 2);
    assert_eq!(first.frames[0]["more"], true);
    assert_eq!(first.frames[0]["messages"].as_array().unwrap().len(), 60);
    assert_eq!(first.frames[0]["info"]["taskPlan"]["current"], false);
    assert_eq!(
        first.frames[0]["info"]["taskPlan"]["body"],
        "[x] First step\n[ ] Second step"
    );

    let second = page_with_cursor(tmp.path(), 1, 2, "sess-p", 20).expect("older page");
    assert_eq!(second.older, None);
    assert_eq!(second.frames.len(), 1);
    assert_eq!(second.frames[0]["from"], 0);
    assert_eq!(second.frames[0]["more"], false);
    let all_msgs = second.frames[0]["messages"].as_array().unwrap();
    assert_eq!(all_msgs.len(), 79);
    assert_eq!(all_msgs[0]["text"], "prompt 0");
    assert_eq!(all_msgs[78]["text"], "reply 79");
}

#[test]
fn resolves_blob_image_refs_against_external_and_sqlite_stores() {
    let tmp = TempProfile::new("blobs");
    tmp.write_sessions(json!([base_session_record("sess-b", "claude-code")]));
    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            "sess-b",
            "claude-code",
            "acp-1",
            serde_json::to_string(&base_stored_session()).unwrap(),
            1i64,
            1_700_000_123_000i64
        ],
    )
    .unwrap();

    let ext_bytes = b"fake-png-bytes";
    let ext_hash = hex_lower(&Sha256::digest(ext_bytes)[..]);
    let shard = tmp.state_dir().join("blobs").join(&ext_hash[..2]);
    fs::create_dir_all(&shard).unwrap();
    fs::write(shard.join(&ext_hash), ext_bytes).unwrap();
    conn.execute(
        "INSERT INTO blob_refs (session_id, hash, mime, size) VALUES (?1, ?2, 'image/png', ?3)",
        params!["sess-b", ext_hash, ext_bytes.len() as i64],
    )
    .unwrap();

    let missing_hash = "0".repeat(64);
    let entry = json!({
        "kind": "user",
        "id": "e:0",
        "content": [
            { "type": "text", "text": "See images" },
            { "type": "ref", "ref": { "kind": "image", "mimeType": "image/png", "blob": ext_hash } },
            { "type": "ref", "ref": { "kind": "image", "mimeType": "image/png", "blob": missing_hash } }
        ]
    });
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES (?1, 0, 0, 'e:0', 'user', ?2, NULL)",
        params!["sess-b", entry.to_string()],
    )
    .unwrap();
    drop(conn);

    let frames = open(tmp.path(), 0, 1, "sess-b").expect("open with blobs");
    let imgs = frames[0]["messages"][0]["images"].as_array().unwrap();
    assert_eq!(imgs.len(), 1);
    assert_eq!(imgs[0]["source"]["kind"], "blob");
    assert_eq!(imgs[0]["source"]["hash"], ext_hash);
}

#[test]
fn opens_truly_empty_unstarted_local_session_without_booting_agent() {
    let tmp = TempProfile::new("unstarted-local");
    tmp.write_sessions(json!([{
        "id": "local-empty",
        "agentId": "codex",
        "acpSessionId": "",
        "projectPath": "C:/repo",
        "title": "Scratchpad",
        "titleSource": "given",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_000_000i64,
        "lastViewedAt": 1_700_000_000_000i64,
        "parentId": null,
        "origin": "user",
        "description": null,
        "branch": null
    }]));

    // Works even when threads.db does not exist yet.
    let replay = open_with_cursor(tmp.path(), 2, 5, "local-empty").expect("open unstarted local");
    assert_eq!(replay.older, None);
    assert_eq!(replay.frames.len(), 1);
    let thread = &replay.frames[0];
    assert_eq!(thread["op"], "thread");
    assert_eq!(thread["id"], 2);
    assert_eq!(thread["epoch"], 5);
    assert_eq!(thread["messages"], json!([]));
    assert_eq!(thread["info"]["status"], "closed");
    assert_eq!(thread["info"]["title"], "Scratchpad");
    assert_eq!(thread["more"], false);
    assert_eq!(thread["queue"], json!([]));
    assert_eq!(thread["paused"], false);

    // Paging an unstarted local session rejects invalid cursor pagination.
    assert_eq!(
        page(tmp.path(), 2, 5, "local-empty", 1),
        Err(ERR_INVALID_REQUEST)
    );

    // Works when threads.db exists with a matching empty header row.
    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('local-empty', 'codex', '', ?1, 0, 1700000000000)",
        params![serde_json::to_string(&empty_stored_session()).unwrap()],
    )
    .unwrap();
    drop(conn);
    assert!(open(tmp.path(), 2, 6, "local-empty").is_ok());

    // Never invent empty if real entries exist in threads.db while next_pos is 0.
    let conn = Connection::open(tmp.state_dir().join("threads.db")).unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('local-empty', 0, 0, 'e:0', 'agent', '{\"kind\":\"agent\",\"id\":\"e:0\",\"markdown\":\"real\"}', NULL)",
        params![],
    )
    .unwrap();
    drop(conn);
    assert_eq!(open(tmp.path(), 2, 7, "local-empty"), Err(ERR_INVALID_DATA));
}

#[test]
fn replays_real_empty_stored_codex_session_and_recovers_codex_fallback_title() {
    let tmp = TempProfile::new("empty-stored");
    tmp.write_sessions(json!([
        {
            "id": "codex-empty",
            "agentId": "codex",
            "acpSessionId": "acp-codex-1",
            "projectPath": "C:/repo",
            "title": null,
            "createdAt": 1_700_000_000_000i64,
            "updatedAt": 1_700_000_000_000i64,
            "lastViewedAt": null,
            "parentId": null,
            "origin": "user",
            "description": null,
            "branch": null
        },
        {
            "id": "codex-needs-title",
            "agentId": "codex",
            "acpSessionId": "acp-codex-2",
            "projectPath": "C:/repo",
            "title": null,
            "createdAt": 1_700_000_000_000i64,
            "updatedAt": 1_700_000_000_000i64,
            "lastViewedAt": null,
            "parentId": null,
            "origin": "user",
            "description": null,
            "branch": null
        }
    ]));

    let conn = tmp.open_threads_rw(true);
    let session_json = serde_json::to_string(&empty_stored_session()).unwrap();
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('codex-empty', 'codex', 'acp-codex-1', ?1, 0, 1700000000000)",
        params![session_json],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('codex-needs-title', 'codex', 'acp-codex-2', ?1, 1, 1700000000000)",
        params![session_json],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('codex-needs-title', 0, 0, 'e:0', 'user', ?1, NULL)",
        params![
            json!({
                "kind": "user",
                "id": "e:0",
                "content": [{ "type": "text", "text": "Fix login timeout" }]
            })
            .to_string()
        ],
    )
    .unwrap();
    drop(conn);

    // Real empty stored Codex session (title == null, 0 entries) opens locally without emitting a side frame.
    let empty_frames = open(tmp.path(), 0, 1, "codex-empty").expect("empty codex replays");
    assert_eq!(empty_frames.len(), 1);
    assert_eq!(empty_frames[0]["messages"], json!([]));
    assert_eq!(empty_frames[0]["info"]["title"], Value::Null);

    // Codex session with cleared title and a real user prompt recovers fallback title natively.
    let recovered = open(tmp.path(), 0, 2, "codex-needs-title").expect("codex fallback title");
    assert_eq!(recovered[0]["info"]["title"], "Fix login timeout");
}

#[test]
fn replays_interrupted_session_with_paused_queue_and_pending_inter_session() {
    let tmp = TempProfile::new("interrupted");
    let mut rec = base_session_record("sess-int", "claude-code");
    rec["interrupted"] = json!({
        "at": 1_700_000_120_000i64,
        "reason": "update",
        "waitingForUser": false,
        "waitingBackground": true,
        "fromVersion": "1.2.3"
    });
    rec["queue"] = json!([
        {
            "id": "q-1",
            "at": 1_700_000_121_000i64,
            "content": [{ "type": "text", "text": "Follow up after restart" }]
        },
        {
            "id": "q-approval",
            "at": 1_700_000_121_500i64,
            "approval": true,
            "content": [{ "type": "text", "text": "ignored" }]
        }
    ]);
    rec["pendingInterSession"] = json!([
        {
            "id": "pis-1",
            "at": 1_700_000_121_800i64,
            "from": { "sessionId": "sender-1", "hostName": "BuildBox" },
            "content": [{ "type": "text", "text": "Check test results" }]
        }
    ]);
    let sender = json!({
        "id": "sender-1",
        "agentId": "claude-code",
        "acpSessionId": "acp-sender",
        "projectPath": "C:/repo",
        "title": "<kettu-guide>hidden</kettu-guide>\nCI Runner",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_100_000i64,
        "parentId": null,
        "origin": "user"
    });
    tmp.write_sessions(json!([rec, sender]));

    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('sess-int', 'claude-code', 'acp-1', ?1, 2, 1700000123000)",
        params![serde_json::to_string(&base_stored_session()).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('sess-int', 0, 0, 'e:0', 'tool', ?1, NULL)",
        params![
            json!({
                "kind": "tool",
                "id": "e:0",
                "toolKind": "execute",
                "title": "cargo test",
                "status": "in_progress",
                "locations": [],
                "content": [],
                "permission": null,
                "permissionResult": null
            })
            .to_string()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('sess-int', 1, 0, 'e:1', 'agent', ?1, NULL)",
        params![
            json!({
                "kind": "agent",
                "id": "e:1",
                "markdown": "Partial reply before restart<!--kettu-next: Next step-->",
                "streaming": true
            })
            .to_string()
        ],
    )
    .unwrap();
    drop(conn);

    let frames = open(tmp.path(), 4, 1, "sess-int").expect("open interrupted session");
    let thread = &frames[0];
    assert_eq!(thread["info"]["interruption"]["reason"], "update");
    assert_eq!(thread["info"]["interruption"]["waitingBackground"], true);
    assert_eq!(thread["info"]["interruption"]["fromVersion"], "1.2.3");
    assert_eq!(thread["paused"], true);
    assert_eq!(
        thread["queue"],
        json!([{
            "entry": "q-1",
            "text": "Follow up after restart",
            "editable": true
        }])
    );
    assert_eq!(
        thread["pendingInterSession"],
        json!([{
            "id": "pis-1",
            "order": 1,
            "summary": "Check test results",
            "enqueuedAt": 1_700_000_121_800i64,
            "sourceLabel": "CI Runner",
            "sourceHostName": "BuildBox"
        }])
    );
    let msgs = thread["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["info"]["status"], "cancelled");
    assert_eq!(msgs[1]["text"], "Partial reply before restart");

    // Non-empty running-sessions.json signals stale state requiring reconciliation.
    tmp.write_state_json(
        "running-sessions.json",
        json!({ "version": 1, "sessions": [{ "id": "sess-int" }] }),
    );
    assert_eq!(open(tmp.path(), 4, 2, "sess-int"), Err(ERR_STALE_STATE));
}

#[test]
fn links_parent_plan_steps_for_explicit_and_legacy_children() {
    let tmp = TempProfile::new("plan-links");
    let parent = base_session_record("parent-1", "claude-code");
    let child_a = json!({
        "id": "child-a",
        "agentId": "claude-code",
        "acpSessionId": "acp-ca",
        "projectPath": "C:/repo",
        "title": "Audit database schema",
        "createdAt": 1_700_000_005_000i64,
        "updatedAt": 1_700_000_006_000i64,
        "parentId": "parent-1",
        "origin": "subagent",
        "description": null
    });
    let child_wrong_proj = json!({
        "id": "child-other",
        "agentId": "claude-code",
        "acpSessionId": "acp-co",
        "projectPath": "C:/other-repo",
        "title": "Audit database schema",
        "createdAt": 1_700_000_005_000i64,
        "updatedAt": 1_700_000_006_000i64,
        "parentId": "parent-1",
        "origin": "subagent",
        "description": null
    });
    tmp.write_sessions(json!([parent, child_a, child_wrong_proj]));

    // 1. Explicit PlanItem.sessionIds (filters out unauthorized child-other).
    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('parent-1', 'claude-code', 'acp-1', ?1, 2, 1700000123000)",
        params![serde_json::to_string(&base_stored_session()).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('parent-1', 0, 0, 'e:0', 'plan', ?1, NULL)",
        params![
            json!({
                "kind": "plan",
                "id": "e:0",
                "updatedAt": 1_700_000_050_000i64,
                "items": [
                    { "content": "1. Audit database schema", "status": "completed", "sessionIds": ["child-a", "child-other", "missing"] },
                    { "content": "2. Write migration", "status": "pending" }
                ]
            })
            .to_string()
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('parent-1', 1, 0, 'e:1', 'subagent', '{\"kind\":\"subagent\",\"id\":\"e:1\",\"sessionId\":\"child-a\"}', NULL)",
        params![],
    )
    .unwrap();
    drop(conn);

    let frames = open(tmp.path(), 0, 1, "parent-1").expect("explicit plan children");
    assert_eq!(
        frames[0]["info"]["taskPlan"]["steps"],
        json!([{ "children": ["child-a"] }, {}])
    );

    // 2. Legacy plan without sessionIds resolves by turn child title similarity.
    let conn = Connection::open(tmp.state_dir().join("threads.db")).unwrap();
    conn.execute(
        "UPDATE entries SET json = ?1 WHERE session_id = 'parent-1' AND entry_id = 'e:0'",
        params![
            json!({
                "kind": "plan",
                "id": "e:0",
                "updatedAt": 1_700_000_050_000i64,
                "items": [
                    { "content": "Step 1: Audit database schema", "status": "completed" },
                    { "content": "Step 2: Write migration", "status": "pending" }
                ]
            })
            .to_string()
        ],
    )
    .unwrap();
    drop(conn);

    let legacy = open(tmp.path(), 0, 2, "parent-1").expect("legacy plan children");
    assert_eq!(
        legacy[0]["info"]["taskPlan"]["steps"],
        json!([{ "children": ["child-a"] }, {}])
    );
}

#[test]
fn replays_swarm_metadata_and_persisted_side_chat_entries() {
    let tmp = TempProfile::new("metadata");
    tmp.write_sessions(json!([base_session_record("sess-m", "claude-code")]));
    let mut stored = base_stored_session();
    stored["swarm"] = json!({
        "title": "Migration Swarm",
        "status": "done",
        "source": "disk",
        "createdAt": "2026-01-01T10:00:00Z",
        "members": [
            {
                "name": "coordinator",
                "role": "coordinator",
                "state": "waiting",
                "model": "claude-opus-4-6",
                "workspaceMode": "inherit",
                "channels": ["general"],
                "lastReadSeq": 2,
                "lastPostSeq": 1,
                "conversationId": "secret-conv-id"
            },
            {
                "name": "worker-1",
                "role": "worker",
                "state": "waiting",
                "model": null,
                "workspaceMode": "share",
                "channels": ["general"],
                "lastReadSeq": 2,
                "lastPostSeq": 2,
                "summary": "Finished history replay"
            }
        ],
        "posts": [
            {
                "seq": 2,
                "agent": "worker-1",
                "text": "Done with tests",
                "time": "10:05",
                "kind": "done",
                "channel": "general",
                "mentions": ["coordinator"],
                "refs": [1]
            },
            {
                "seq": 1,
                "agent": "coordinator",
                "text": "Start history work",
                "time": "10:01",
                "kind": "brief",
                "channel": "general",
                "mentions": ["worker-1"],
                "refs": []
            }
        ],
        "channels": ["general"],
        "overview": {
            "goal": "Complete native replay",
            "doneCount": 1,
            "totalCount": 1,
            "streams": [
                {
                    "id": "s1",
                    "title": "History",
                    "members": ["worker-1"],
                    "doneCount": 1,
                    "totalCount": 1,
                    "status": "done"
                }
            ]
        }
    });
    stored["sideChat"] = json!({
        "answerAgent": "codex",
        "entries": [
            {
                "id": "sc-1",
                "question": "What changed?",
                "quote": null,
                "agentId": "codex",
                "route": "codex",
                "status": "answering",
                "answer": "Swarm and side chat.",
                "steps": [],
                "saw": { "source": "fork", "compacted": 0, "copy": null, "fellBackFrom": null },
                "error": null,
                "askedAt": 1_700_000_010_000i64,
                "answeredAt": 1_700_000_012_500i64
            }
        ]
    });

    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('sess-m', 'claude-code', 'acp-1', ?1, 1, 1700000123000)",
        params![serde_json::to_string(&stored).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('sess-m', 0, 0, 'e:0', 'agent', '{\"kind\":\"agent\",\"id\":\"e:0\",\"markdown\":\"Hello\"}', NULL)",
        params![],
    )
    .unwrap();
    drop(conn);

    let frames = open(tmp.path(), 1, 1, "sess-m").expect("open with swarm and sideChat");
    assert_eq!(frames.len(), 2);

    let swarm = &frames[0]["info"]["swarm"];
    assert_eq!(swarm["title"], "Migration Swarm");
    assert_eq!(swarm["members"][0]["color"], "blue");
    assert_eq!(swarm["members"][1]["color"], "purple");
    assert!(swarm["members"][0].get("conversationId").is_none());
    // Posts must be sorted ascending by seq.
    assert_eq!(swarm["posts"][0]["seq"], 1);
    assert_eq!(swarm["posts"][1]["seq"], 2);
    assert_eq!(swarm["posts"][1]["at"], "10:05");

    let side = &frames[1]["chat"];
    assert_eq!(side["route"], "none");
    assert_eq!(side["answerAgent"], "codex");
    assert_eq!(side["omitted"], 0);
    // Interrupted `answering` side entry settles to `stopped`.
    assert_eq!(side["entries"][0]["status"], "stopped");
    assert_eq!(side["entries"][0]["agentId"], "codex");
    assert_eq!(side["entries"][0]["elapsedMs"], 2500);
    assert_eq!(side["entries"][0]["sawFork"], true);
}

#[test]
fn replays_rich_persisted_review_entries_legacy_links_and_url_elicitations() {
    let tmp = TempProfile::new("rich-entries");
    tmp.write_sessions(json!([base_session_record("sess-rich", "claude-code")]));
    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('sess-rich', 'claude-code', 'acp-1', ?1, 7, 1700000123000)",
        params![serde_json::to_string(&base_stored_session()).unwrap()],
    )
    .unwrap();

    let entries = [
        (
            0i64,
            "e:0",
            "tool",
            json!({
                "kind": "tool",
                "id": "e:0",
                "toolKind": "other",
                "title": "Write report",
                "status": "completed",
                "locations": [],
                "content": [],
                "permission": null,
                "permissionResult": null,
                "artifact": { "id": "art-1", "title": "Q4 Report", "action": "create", "version": 1 }
            }),
        ),
        (
            1,
            "e:1",
            "memory",
            json!({
                "kind": "memory",
                "id": "e:1",
                "layer": "project",
                "action": "remember",
                "status": "written",
                "memoryId": "mem-1",
                "title": "Use pnpm",
                "undo": { "prev": null },
                "draft": { "title": "Use pnpm", "description": "Package manager", "body": "Always run pnpm." }
            }),
        ),
        (
            2,
            "e:2",
            "git",
            json!({
                "kind": "git",
                "id": "e:2",
                "event": "commit",
                "commits": [{ "oid": "0123456789abcdef0123456789abcdef01234567", "subject": "feat: replay" }],
                "more": 2
            }),
        ),
        (
            3,
            "e:3",
            "project_mcp",
            json!({
                "kind": "project_mcp",
                "id": "e:3",
                "decision": null,
                "servers": [{ "name": "local", "target": "npx server" }],
                "items": []
            }),
        ),
        (
            4,
            "e:4",
            "tool",
            json!({
                "kind": "tool",
                "id": "e:4",
                "toolKind": "other",
                "title": "OAuth login",
                "status": "completed",
                "locations": [],
                "content": [],
                "elicitation": { "kind": "url", "server": "github", "url": "https://github.com/login/oauth?code=123" },
                "permission": null,
                "permissionResult": { "kind": "allow_once", "name": "Allow" }
            }),
        ),
        (
            5,
            "e:5",
            "user",
            json!({
                "kind": "user",
                "id": "e:5",
                "content": [{ "type": "text", "text": "raw report" }],
                "from": {
                    "handoff": {
                        "id": "h-1",
                        "botId": "bot-1",
                        "name": "Reviewer",
                        "title": "Code review",
                        "status": "completed",
                        "tookMs": 1500,
                        "result": "Looks good.",
                        "files": [{ "name": "C:/tmp/patch.png", "path": "C:/tmp/patch.png", "bytes": 512 }]
                    }
                }
            }),
        ),
        (
            6,
            "e:6",
            "agent",
            json!({
                "kind": "agent",
                "id": "e:6",
                "markdown": "```html\n<!--kettu-next: keep inside fence-->\n```\nDone.\n<!--kettu-next: strip outside-->"
            }),
        ),
    ];

    for (pos, eid, kind, entry) in entries {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
             VALUES ('sess-rich', ?1, 0, ?2, ?3, ?4, NULL)",
            params![pos, eid, kind, entry.to_string()],
        )
        .unwrap();
    }
    drop(conn);

    let frames = open(tmp.path(), 0, 1, "sess-rich").expect("open rich persisted entries");
    let msgs = frames[0]["messages"].as_array().unwrap();
    // 7 stored entries + 1 split legacy artifact entry = 8 projected wire messages.
    assert_eq!(msgs.len(), 8);

    // Split legacy #156 tool + artifact card.
    assert_eq!(msgs[0]["kind"], "tool");
    assert_eq!(msgs[0]["title"], "Write report");
    assert_eq!(msgs[1]["kind"], "tool");
    assert_eq!(msgs[1]["title"], "Q4 Report");
    assert_eq!(msgs[1]["info"]["review"]["kind"], "artifact");
    assert_eq!(msgs[1]["info"]["review"]["actions"][0]["id"], "open");
    assert_eq!(msgs[1]["anchor"], message_anchor("sess-rich", "a:e:0"));

    // Memory card.
    assert_eq!(msgs[2]["info"]["review"]["kind"], "memory");
    assert_eq!(msgs[2]["info"]["review"]["status"], "applied");
    assert_eq!(msgs[2]["info"]["review"]["memory"]["step"], true);
    assert_eq!(msgs[2]["info"]["review"]["actions"][0]["id"], "undo");

    // Git commit card.
    assert_eq!(msgs[3]["info"]["review"]["kind"], "git");
    assert_eq!(msgs[3]["info"]["review"]["gitCommitCount"], 3);
    assert_eq!(msgs[3]["info"]["review"]["summary"], "+2 more");

    // Unanswered project_mcp settled to expired (timeout).
    assert_eq!(msgs[4]["info"]["review"]["kind"], "project_mcp");
    assert_eq!(msgs[4]["info"]["review"]["status"], "expired");
    assert_eq!(
        msgs[4]["info"]["review"]["projectMcp"]["decision"],
        "timeout"
    );

    // Settled URL elicitation permission card strips query/path and sets canOpen=false.
    assert_eq!(msgs[5]["kind"], "permission");
    assert_eq!(msgs[5]["title"], "github");
    assert_eq!(msgs[5]["detail"], "");
    assert_eq!(msgs[5]["authorization"]["origin"], "https://github.com");
    assert_eq!(msgs[5]["authorization"]["canOpen"], false);
    assert!(msgs[5].get("answer").is_none());

    // Bot handoff result card.
    assert_eq!(msgs[6]["info"]["review"]["kind"], "bot_handoff_result");
    assert_eq!(
        msgs[6]["info"]["review"]["botHandoffResult"]["files"][0]["name"],
        "patch.png"
    );
    assert_eq!(
        msgs[6]["info"]["review"]["botHandoffResult"]["files"][0]["isImage"],
        true
    );

    // Fence-aware suggestion marker stripping preserves comment inside fence, strips trailing marker.
    assert_eq!(
        msgs[7]["text"],
        "```html\n<!--kettu-next: keep inside fence-->\n```\nDone."
    );
}

#[test]
fn preserves_restriction_and_fail_closed_checks() {
    let tmp = TempProfile::new("failclosed");
    tmp.write_sessions(json!([
        base_session_record("sess-z", "claude-code"),
        {
            "id": "parent-archived",
            "agentId": "claude-code",
            "acpSessionId": "acp-pa",
            "projectPath": "C:/repo",
            "title": "Archived parent",
            "archivedAt": 1_700_000_050_000i64,
            "createdAt": 1_700_000_000_000i64,
            "updatedAt": 1_700_000_050_000i64,
            "parentId": null,
            "origin": "user"
        },
        {
            "id": "child-of-archived",
            "agentId": "claude-code",
            "acpSessionId": "",
            "projectPath": "C:/repo",
            "title": "Child",
            "createdAt": 1_700_000_010_000i64,
            "updatedAt": 1_700_000_010_000i64,
            "parentId": "parent-archived",
            "origin": "user"
        }
    ]));
    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            "sess-z",
            "claude-code",
            "acp-1",
            serde_json::to_string(&base_stored_session()).unwrap(),
            1i64,
            1_700_000_123_000i64
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES (?1, 0, 0, 'e:0', 'agent', '', X'28B52FFD')",
        params!["sess-z"],
    )
    .unwrap();
    drop(conn);

    // Child of archived parent must fail closed even when unstarted.
    assert_eq!(
        open(tmp.path(), 0, 1, "child-of-archived"),
        Err(ERR_OPERATION_RESTRICTED)
    );

    // A truncated zstd row must fail closed as invalid data.
    assert_eq!(open(tmp.path(), 0, 1, "sess-z"), Err(ERR_INVALID_DATA));
    let entry = json!({"kind":"agent", "id":"e:0", "markdown":"Compressed replay"});
    let bytes = zstd::stream::encode_all(entry.to_string().as_bytes(), 1).unwrap();
    let conn = Connection::open(tmp.path().join("state/threads.db")).unwrap();
    conn.execute(
        "UPDATE entries SET json_zstd=?1 WHERE session_id='sess-z'",
        [bytes],
    )
    .unwrap();
    drop(conn);
    let replay = open(tmp.path(), 0, 1, "sess-z").unwrap();
    assert!(
        serde_json::to_string(&replay)
            .unwrap()
            .contains("Compressed replay")
    );

    // Active folder question for this session must fail closed as stale state.
    tmp.write_state_json(
        "folder-questions.json",
        json!({ "version": 1, "sessions": { "sess-z": "e:q" } }),
    );
    assert_eq!(open(tmp.path(), 0, 1, "sess-z"), Err(ERR_STALE_STATE));
    let _ = fs::remove_file(tmp.state_dir().join("folder-questions.json"));

    // Pending update-resume.json must fail closed as stale state.
    fs::write(tmp.path().join("update-resume.json"), b"{}").unwrap();
    assert_eq!(open(tmp.path(), 0, 1, "sess-z"), Err(ERR_STALE_STATE));
    let _ = fs::remove_file(tmp.path().join("update-resume.json"));

    // Archived owning project must fail closed as restricted.
    tmp.write_state_json(
        "projects.json",
        json!({
            "version": 1,
            "projects": [{ "path": "C:/repo", "archivedAt": 1_700_000_050_000i64 }]
        }),
    );
    assert_eq!(
        open(tmp.path(), 0, 1, "sess-z"),
        Err(ERR_OPERATION_RESTRICTED)
    );
    let _ = fs::remove_file(tmp.state_dir().join("projects.json"));

    // Invalid epoch 0 or > u32::MAX must fail closed as invalid request.
    assert_eq!(open(tmp.path(), 0, 0, "sess-z"), Err(ERR_INVALID_REQUEST));
    assert_eq!(
        open(tmp.path(), 0, u64::from(u32::MAX) + 1, "sess-z"),
        Err(ERR_INVALID_REQUEST)
    );
    // Invalid before cursor must fail closed as invalid request.
    assert_eq!(
        page(tmp.path(), 0, 1, "sess-z", 0),
        Err(ERR_INVALID_REQUEST)
    );
    // Corrupt KTGZ row in threads.db must fail closed as invalid data.
    let conn = Connection::open(tmp.path().join("state/threads.db")).unwrap();
    conn.execute(
        "UPDATE entries SET json='KTGZ:!!!bad!!!', json_zstd=NULL WHERE session_id='sess-z'",
        params![],
    )
    .unwrap();
    drop(conn);
    assert_eq!(open(tmp.path(), 0, 1, "sess-z"), Err(ERR_INVALID_DATA));

    // Unsupported/interactive review entry kind (`decision`) must fail closed rather than dropping a card.
    let tmp2 = TempProfile::new("review-entry");
    tmp2.write_sessions(json!([base_session_record("sess-r", "claude-code")]));
    let conn2 = tmp2.open_threads_rw(false);
    conn2
        .execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, 1700000123000)",
            params![
                "sess-r",
                "claude-code",
                "acp-1",
                serde_json::to_string(&base_stored_session()).unwrap()
            ],
        )
        .unwrap();
    conn2
        .execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json)
             VALUES ('sess-r', 0, 0, 'e:0', 'decision', '{\"kind\":\"decision\",\"id\":\"e:0\"}')",
            params![],
        )
        .unwrap();
    drop(conn2);
    assert_eq!(open(tmp2.path(), 0, 1, "sess-r"), Err(ERR_UNSUPPORTED));
}

#[test]
fn opens_idle_unstarted_and_rewound_histories_with_side_chat_queue_and_options() {
    let tmp = TempProfile::new("idle-rich-local");
    let unstarted = json!({
        "id": "local-rich",
        "agentId": "claude-code",
        "acpSessionId": "",
        "projectPath": "C:/repo",
        "title": "Draft work",
        "titleSource": "given",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_050_000i64,
        "lastViewedAt": null,
        "parentId": null,
        "origin": "user",
        "queue": [{
            "id": "q-local-1",
            "at": 1_700_000_040_000i64,
            "content": [{ "type": "text", "text": "Queued local prompt" }]
        }],
        "pendingInterSession": [{
            "id": "pis-local-1",
            "at": 1_700_000_045_000i64,
            "from": { "title": "Peer" },
            "content": [{ "type": "text", "text": "Check status" }]
        }]
    });
    let mut legacy_rewound = base_session_record("rewound-legacy", "claude-code");
    legacy_rewound["rewound"] = json!({
        "entryId": "e:1",
        "turns": 1,
        "draft": [{ "type": "text", "text": "Retry" }],
        "used": 1200,
        "point": { "ref": null, "text": "First prompt", "occurrence": 1 }
    });
    let native_rewound_local = json!({
        "id": "rewound-local",
        "agentId": "codex",
        "acpSessionId": "",
        "projectPath": "C:/repo",
        "title": "Rewound local",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_060_000i64,
        "parentId": null,
        "origin": "user",
        "rewound": { "native": true, "turns": 1 }
    });
    let mut bad_rewound = base_session_record("rewound-bad", "claude-code");
    bad_rewound["rewound"] = json!({ "turns": 0 });

    tmp.write_sessions(json!([
        unstarted,
        legacy_rewound,
        native_rewound_local,
        bad_rewound
    ]));

    let mut stored_local = base_stored_session();
    stored_local["sideChat"] = json!({
        "answerAgent": "codex",
        "entries": [{
            "id": "sc-url-1",
            "question": "Check https://example.com/docs and Bearer abcdefgh12345678",
            "quote": null,
            "agentId": "codex",
            "route": "codex",
            "status": "answered",
            "answer": "See https://example.com/docs",
            "steps": [],
            "error": null,
            "askedAt": 1_700_000_010_000i64,
            "answeredAt": 1_700_000_011_000i64
        }]
    });

    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('local-rich', 'claude-code', '', ?1, 0, 1700000050000)",
        params![serde_json::to_string(&stored_local).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('rewound-legacy', 'claude-code', 'acp-1', ?1, 1, 1700000123000)",
        params![serde_json::to_string(&base_stored_session()).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('rewound-legacy', 0, 0, 'e:0', 'user', '{\"kind\":\"user\",\"id\":\"e:0\",\"content\":[{\"type\":\"text\",\"text\":\"Kept\"}]}', NULL)",
        params![],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('rewound-local', 'codex', '', ?1, 2, 1700000060000)",
        params![serde_json::to_string(&empty_stored_session()).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO set_aside (session_id, pos, entry_id, json)
         VALUES ('rewound-local', 1, 'e:1', '{\"kind\":\"agent\",\"id\":\"e:1\",\"markdown\":\"set aside\"}')",
        params![],
    )
    .unwrap();
    drop(conn);

    // Unstarted local session with config options, queue, pending inter-session, and side chat opens cleanly.
    let local_frames = open(tmp.path(), 0, 1, "local-rich").expect("open rich unstarted local");
    assert_eq!(local_frames.len(), 2);
    assert_eq!(local_frames[0]["info"]["model"], "Sonnet 4.6");
    assert_eq!(local_frames[0]["paused"], true);
    assert_eq!(local_frames[0]["queue"][0]["text"], "Queued local prompt");
    assert_eq!(
        local_frames[0]["pendingInterSession"][0]["sourceLabel"],
        "Peer"
    );
    assert_eq!(local_frames[1]["op"], "side");
    assert_eq!(local_frames[1]["chat"]["answerAgent"], "codex");
    assert_eq!(
        local_frames[1]["chat"]["entries"][0]["question"],
        "Check https://example.com/docs and Bearer <redacted>"
    );

    // Legacy Node-rewound idle session opens cleanly.
    let rewound_frames = open(tmp.path(), 1, 1, "rewound-legacy").expect("open legacy rewound");
    assert_eq!(rewound_frames[0]["messages"][0]["text"], "Kept");

    // Native-rewound local session with all rows moved to set_aside opens cleanly.
    let local_rewound_frames =
        open(tmp.path(), 2, 1, "rewound-local").expect("open rewound local with set_aside");
    assert_eq!(local_rewound_frames[0]["messages"], json!([]));

    // Malformed rewound record fails closed as invalid data.
    assert_eq!(open(tmp.path(), 3, 1, "rewound-bad"), Err(ERR_INVALID_DATA));
}

#[test]
fn resolves_routine_task_subagent_titles_and_review_extensions_natively() {
    let tmp = TempProfile::new("native-titles-reviews");
    tmp.write_state_json(
        "routines.json",
        json!({
            "version": 1,
            "routines": [{ "id": "rt-1", "name": "Nightly Audit" }]
        }),
    );

    let routine_rec = json!({
        "id": "sess-routine",
        "agentId": "claude-code",
        "acpSessionId": "acp-rt",
        "projectPath": "C:/repo",
        "title": "<kettu-bot-routine bot=\"b1\">Run audit</kettu-bot-routine>",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_010_000i64,
        "parentId": null,
        "origin": "routine",
        "routine": { "routineId": "rt-1" }
    });
    let task_rec = json!({
        "id": "sess-task",
        "agentId": "claude-code",
        "acpSessionId": "acp-tk",
        "projectPath": "C:/repo",
        "title": "You are doing one step of a task that Oinas runs through...",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_010_000i64,
        "parentId": null,
        "origin": "task",
        "task": {
            "taskId": "tk-1",
            "taskTitle": "Release",
            "stepPrefix": "02 Build",
            "titleLocked": false
        }
    });
    let subagent_rec = json!({
        "id": "sess-sub",
        "agentId": "claude-code",
        "acpSessionId": "acp-sub",
        "projectPath": "C:/repo",
        "title": "Helper",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_010_000i64,
        "parentId": null,
        "origin": "subagent"
    });
    let mut review_rec = base_session_record("sess-rev-ext", "claude-code");
    review_rec["pendingInterSession"] = json!([
        {
            "id": "pis-legacy-report",
            "at": 1_700_000_001_000i64,
            "kettu": true,
            "content": [{ "type": "text", "text": "[Bot work report \u{2014} Done]\n- [a] \"x\" on p (completed)" }]
        },
        {
            "id": "pis-kettu-task",
            "at": 1_700_000_002_000i64,
            "kettu": true,
            "content": [{ "type": "text", "text": "Normal kettu prompt" }]
        }
    ]);

    tmp.write_sessions(json!([routine_rec, task_rec, subagent_rec, review_rec]));

    let mut sub_stored = empty_stored_session();
    sub_stored["subagent"] = json!({ "model": "claude-sonnet-4-6" });

    let conn = tmp.open_threads_rw(true);
    for (sid, acp, sjson, next_pos) in [
        (
            "sess-routine",
            "acp-rt",
            serde_json::to_string(&empty_stored_session()).unwrap(),
            1i64,
        ),
        (
            "sess-task",
            "acp-tk",
            serde_json::to_string(&empty_stored_session()).unwrap(),
            1,
        ),
        (
            "sess-sub",
            "acp-sub",
            serde_json::to_string(&sub_stored).unwrap(),
            1,
        ),
        (
            "sess-rev-ext",
            "acp-1",
            serde_json::to_string(&base_stored_session()).unwrap(),
            4,
        ),
    ] {
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES (?1, 'claude-code', ?2, ?3, ?4, 1700000010000)",
            params![sid, acp, sjson, next_pos],
        )
        .unwrap();
    }
    for sid in ["sess-routine", "sess-task", "sess-sub"] {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
             VALUES (?1, 0, 0, 'e:0', 'agent', '{\"kind\":\"agent\",\"id\":\"e:0\",\"markdown\":\"ok\"}', NULL)",
            params![sid],
        )
        .unwrap();
    }

    let rev_entries = [
        (
            0i64,
            "e:0",
            "user",
            json!({
                "kind": "user",
                "id": "e:0",
                "kettu": true,
                "device": { "name": "Bearer secret_token_12345" },
                "content": [{ "type": "text", "text": "Automated step" }]
            }),
        ),
        (
            1,
            "e:1",
            "task_delivery",
            json!({
                "kind": "task_delivery",
                "id": "e:1",
                "taskId": "tk-1",
                "status": "done",
                "steps": 2,
                "title": "Ship release",
                "deliverables": [
                    { "kind": "pull_request", "url": "https://github.com/org/repo/pull/42" },
                    { "kind": "document", "artifactId": "art-9", "title": "Notes", "version": 2 }
                ],
                "written": { "agentId": "claude-code" }
            }),
        ),
        (
            2,
            "e:2",
            "settings_change",
            json!({
                "kind": "settings_change",
                "id": "e:2",
                "asked": true,
                "outcome": { "kind": "changed", "undone": false, "stale": false },
                "items": [{
                    "id": "appearance.color-mode",
                    "place": "App",
                    "name": "Theme",
                    "from": { "value": "light", "text": "Light" },
                    "to": { "value": "dark", "text": "Dark" }
                }]
            }),
        ),
        (
            3,
            "e:3",
            "project_mcp",
            json!({
                "kind": "project_mcp",
                "id": "e:3",
                "decision": "use",
                "servers": [{
                    "name": "srv",
                    "target": "C:\\Users\\alice\\bin\\tool.exe --token supersecret999",
                    "extraField": true
                }],
                "items": []
            }),
        ),
    ];
    for (pos, eid, kind, entry) in rev_entries {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
             VALUES ('sess-rev-ext', ?1, 0, ?2, ?3, ?4, NULL)",
            params![pos, eid, kind, entry.to_string()],
        )
        .unwrap();
    }
    drop(conn);

    assert_eq!(
        open(tmp.path(), 0, 1, "sess-routine").unwrap()[0]["info"]["title"],
        "Nightly Audit"
    );
    assert_eq!(
        open(tmp.path(), 0, 2, "sess-task").unwrap()[0]["info"]["title"],
        "Release \u{00b7} Build"
    );
    assert_eq!(
        open(tmp.path(), 0, 3, "sess-sub").unwrap()[0]["info"]["title"],
        "Helper"
    );

    let ext = open(tmp.path(), 0, 4, "sess-rev-ext").expect("open extended review entries");
    // Legacy bot work report excluded; regular kettu item preserved.
    assert_eq!(ext[0]["pendingInterSession"].as_array().unwrap().len(), 1);
    assert_eq!(
        ext[0]["pendingInterSession"][0]["summary"],
        "Normal kettu prompt"
    );
    let msgs = ext[0]["messages"].as_array().unwrap();
    // User entry with kettu:true renders with noEdit and drops redacted device name safely.
    assert_eq!(msgs[0]["kind"], "user");
    assert_eq!(msgs[0]["noEdit"], true);
    assert!(msgs[0].get("deviceName").is_none());
    // Task delivery with deliverables and written workflow links.
    assert_eq!(msgs[1]["info"]["review"]["kind"], "task_delivery");
    let links = msgs[1]["info"]["review"]["botLinks"].as_array().unwrap();
    assert_eq!(links.len(), 5);
    assert_eq!(links[1]["kind"], "external_url");
    assert_eq!(links[1]["clickable"], true);
    assert_eq!(links[2]["kind"], "artifact");
    assert_eq!(links[3]["key"], "save_workflow");
    // Settings change with active undo emits undo action.
    assert_eq!(msgs[2]["info"]["review"]["kind"], "settings_change");
    assert_eq!(msgs[2]["info"]["review"]["actions"][0]["id"], "undo");
    // Project MCP masks absolute path and CLI secret token natively.
    assert_eq!(
        msgs[3]["info"]["review"]["projectMcp"]["items"][0]["target"],
        "<path>/tool.exe --token [redacted]"
    );
}

#[test]
fn distinguishes_distinct_error_categories_for_safety_and_validation() {
    let tmp = TempProfile::new("distinct-errors");
    let mut prepared = base_session_record("sess-prepared", "claude-code");
    prepared["prepared"] = json!(true);
    let mut fake = base_session_record("sess-fake", "fake-agent");
    fake["acpSessionId"] = json!("acp-fake");
    let mut with_carry = base_session_record("sess-carry", "claude-code");
    with_carry["carry"] = json!({ "entryId": "e:0", "fromTurn": 1 });
    let mut mismatch = base_session_record("sess-mismatch", "claude-code");
    mismatch["acpSessionId"] = json!("acp-new");
    let unstarted_sub = json!({
        "id": "sess-unstarted-sub",
        "agentId": "claude-code",
        "acpSessionId": "",
        "projectPath": "C:/repo",
        "title": "Sub",
        "createdAt": 1_700_000_000_000i64,
        "updatedAt": 1_700_000_000_000i64,
        "parentId": null,
        "origin": "subagent"
    });
    let form_elic = base_session_record("sess-form-elic", "claude-code");
    tmp.write_sessions(json!([
        prepared,
        fake,
        with_carry,
        mismatch,
        unstarted_sub,
        form_elic
    ]));

    let conn = tmp.open_threads_rw(true);
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('sess-mismatch', 'claude-code', 'acp-old', ?1, 1, 1700000000000)",
        params![serde_json::to_string(&base_stored_session()).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('sess-form-elic', 'claude-code', 'acp-1', ?1, 1, 1700000000000)",
        params![serde_json::to_string(&base_stored_session()).unwrap()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd)
         VALUES ('sess-form-elic', 0, 0, 'e:0', 'tool', ?1, NULL)",
        params![
            json!({
                "kind": "tool",
                "id": "e:0",
                "toolKind": "other",
                "title": "Form ask",
                "status": "completed",
                "locations": [],
                "content": [],
                "elicitation": { "kind": "form", "server": "mcp", "message": "Fill fields" },
                "permission": null,
                "permissionResult": { "kind": "allow_once", "name": "Submit" }
            })
            .to_string()
        ],
    )
    .unwrap();
    drop(conn);

    // Invalid arguments.
    assert_eq!(
        open(tmp.path(), MAX_SESSION_INDEX + 1, 1, "sess-mismatch"),
        Err(ERR_INVALID_REQUEST)
    );
    assert_eq!(open(tmp.path(), 0, 1, "   "), Err(ERR_INVALID_REQUEST));
    assert_eq!(
        open(Path::new(""), 0, 1, "sess-mismatch"),
        Err(ERR_INVALID_REQUEST)
    );

    // Restricted path traversal.
    let traversal = tmp.path().join("..").join("escape");
    assert_eq!(
        open(&traversal, 0, 1, "sess-mismatch"),
        Err(ERR_RESTRICTED_PATH)
    );

    // Missing profile and missing session.
    let missing_dir = tmp.path().join("does-not-exist");
    assert_eq!(
        open(&missing_dir, 0, 1, "sess-mismatch"),
        Err(ERR_NOT_FOUND)
    );
    assert_eq!(
        open(tmp.path(), 0, 1, "no-such-session"),
        Err(ERR_NOT_FOUND)
    );

    // Operation restricted (prepared / fake-agent).
    assert_eq!(
        open(tmp.path(), 0, 1, "sess-prepared"),
        Err(ERR_OPERATION_RESTRICTED)
    );
    assert_eq!(
        open(tmp.path(), 0, 1, "sess-fake"),
        Err(ERR_OPERATION_RESTRICTED)
    );

    // Stale state (pending carry / head mismatch / hot SQLite journal).
    assert_eq!(open(tmp.path(), 0, 1, "sess-carry"), Err(ERR_STALE_STATE));
    assert_eq!(
        open(tmp.path(), 0, 1, "sess-mismatch"),
        Err(ERR_STALE_STATE)
    );
    let journal = tmp.state_dir().join("threads.db-journal");
    fs::write(&journal, b"hot-journal").unwrap();
    assert_eq!(
        open(tmp.path(), 0, 1, "sess-form-elic"),
        Err(ERR_STALE_STATE)
    );
    let _ = fs::remove_file(&journal);

    // Unsupported history (unstarted non-user session / non-URL elicitation form).
    assert_eq!(
        open(tmp.path(), 0, 1, "sess-unstarted-sub"),
        Err(ERR_UNSUPPORTED)
    );
    assert_eq!(
        open(tmp.path(), 0, 1, "sess-form-elic"),
        Err(ERR_UNSUPPORTED)
    );
}

#[test]
fn patch_preview_respects_utf16_surrogate_boundaries() {
    let emoji_line = format!("+{}", "\u{1f600}".repeat(20_000));
    let preview = patch_preview(&[emoji_line]);
    assert!(preview.ends_with("\n\u{2026}"));
    let first_line = preview.lines().next().unwrap();
    assert!(utf16_len(first_line) <= PATCH_PREVIEW_MAX_UNITS as usize);
    assert!(first_line.starts_with("+ "));
}
