//! Synthetic on-disk unit tests for desktop usage log scanners:
//! Antigravity (SQLite protobuf + transcript fallback), DeepSeek (concatenated zstd + JSONL),
//! Cline (SDK + classic), Qwen (JSONL + telemetry sidecar + glued objects), Kimi, MiniMax,
//! Goose, Hermes, and Codex/stream regressions.
//!
//! All tests use isolated temporary directories and synthetic fixtures; no real user profiles
//! or network endpoints are touched.

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::super::locations::{ScanEnv, reader_locations};
use super::super::parse_settings;
use super::extra_jsonl_readers::{cline_fresh_input, scan_zstd_frames};
use super::sqlite_readers::read_hermes_db;
use super::{is_supported_harness, reimport_local_agent_with, sync_local_logs_with};

static NEXT_SCAN_TEST_ID: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = NEXT_SCAN_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "kettu-usage-scan-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn test_env(home: &Path, vars: &[(&str, &str)]) -> ScanEnv {
    let is_windows = cfg!(windows);
    let mut map = HashMap::new();
    for &(k, v) in vars {
        let key = if is_windows {
            k.to_ascii_uppercase()
        } else {
            k.to_owned()
        };
        map.insert(key, v.to_owned());
    }
    ScanEnv {
        home: home.to_string_lossy().into_owned(),
        is_windows,
        is_macos: cfg!(target_os = "macos"),
        vars: map,
    }
}

fn set_mtime_secs(path: &Path, unix_secs: u64) {
    let file = File::options()
        .write(true)
        .open(path)
        .expect("open for mtime");
    let target = UNIX_EPOCH + Duration::from_secs(unix_secs);
    file.set_modified(target).expect("set_modified");
}

fn bump_mtime(path: &Path, secs: u64) {
    let file = File::options()
        .write(true)
        .open(path)
        .expect("open for mtime");
    let next = SystemTime::now() + Duration::from_secs(secs);
    file.set_modified(next).expect("set_modified");
}

#[derive(Debug)]
struct StoredRow {
    agent_id: String,
    session_id: Option<String>,
    project: Option<String>,
    model: String,
    at: i64,
    input: i64,
    output: i64,
    reasoning: Option<i64>,
    cache_read: i64,
    cache_write: i64,
    cost: Option<f64>,
}

fn load_usage_rows(profile: &Path) -> HashMap<String, StoredRow> {
    let db_path = profile.join("state").join("usage.db");
    let conn = Connection::open(db_path).expect("open usage.db");
    let mut stmt = conn
        .prepare(
            "SELECT key, agent_id, session_id, project, model, at, input, output, \
             reasoning, cache_read, cache_write, cost FROM usage",
        )
        .expect("prepare usage query");
    let mut out = HashMap::new();
    let mut rows = stmt.query([]).expect("query usage");
    while let Some(r) = rows.next().expect("next row") {
        let key: String = r.get(0).expect("key");
        out.insert(
            key,
            StoredRow {
                agent_id: r.get(1).expect("agent_id"),
                session_id: r.get(2).expect("session_id"),
                project: r.get(3).expect("project"),
                model: r.get(4).expect("model"),
                at: r.get(5).expect("at"),
                input: r.get(6).expect("input"),
                output: r.get(7).expect("output"),
                reasoning: r.get(8).expect("reasoning"),
                cache_read: r.get(9).expect("cache_read"),
                cache_write: r.get(10).expect("cache_write"),
                cost: r.get(11).expect("cost"),
            },
        );
    }
    out
}

fn load_cursors(profile: &Path) -> HashMap<String, (String, i64, Option<String>)> {
    let db_path = profile.join("state").join("usage.db");
    let conn = Connection::open(db_path).expect("open usage.db");
    let mut stmt = conn
        .prepare("SELECT id, agent_id, offset, state FROM cursors")
        .expect("prepare cursors");
    let mut out = HashMap::new();
    let mut rows = stmt.query([]).expect("query cursors");
    while let Some(r) = rows.next().expect("next cursor") {
        let id: String = r.get(0).expect("id");
        let agent_id: String = r.get(1).expect("agent_id");
        let offset: i64 = r.get(2).expect("offset");
        let state: Option<String> = r.get(3).expect("state");
        out.insert(id, (agent_id, offset, state));
    }
    out
}

#[test]
fn codex_resumes_rollout_names_and_native_paths_without_replaying_the_prefix() {
    use super::super::db::{FileCursorInput, UsageStore};
    use super::codex::scan_codex;
    use super::stream::sha1_u32_be;

    let id = "11111111-1111-1111-1111-111111111111";
    let name = format!("rollout-2026-12-30T09-00-00-{id}.jsonl");
    let now = 1_798_675_200_000;
    let prefix = b"{}\n";
    let next = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":125,"output_tokens":12}}}}"#;
    let content = format!("{{}}\n{next}\n");
    for (agent, path_key, compressed) in [
        ("codex", false, false),
        ("codex~work", false, true),
        ("codex~work", true, false),
    ] {
        let profile = TempDir::new("codex-resume");
        let root = profile.path().join("archived_sessions");
        fs::create_dir_all(&root).unwrap();
        let file = if compressed {
            let file = root.join(format!("{name}.zst"));
            fs::write(
                &file,
                zstd::stream::encode_all(content.as_bytes(), 0).unwrap(),
            )
            .unwrap();
            file
        } else {
            let file = root.join(&name);
            fs::write(&file, &content).unwrap();
            file
        };
        let key = if agent == "codex" {
            name.clone()
        } else {
            format!("{agent}:{name}")
        };
        let mut store = UsageStore::open(profile.path(), true).unwrap().unwrap();
        let cursor = FileCursorInput {
            id: if path_key {
                file.to_string_lossy().into_owned()
            } else {
                key.clone()
            },
            agent_id: agent.into(),
            size: prefix.len() as u64,
            mtime_ns: 0,
            offset: prefix.len() as u64,
            tail: Some(sha1_u32_be(&[prefix])),
            state: Some(
                json!({
                    "v":2, "metaSeen":true, "parent":{"kind":"none"}, "model":"gpt-5.4", "n":1,
                    "highWater":{"input":100,"cached":0,"cacheWrite":0,"output":10}
                })
                .to_string(),
            ),
        };
        store.write_batch(&[], Some(&cursor), None, now).unwrap();
        let roots = [root.to_string_lossy().into_owned()];
        if path_key {
            scan_codex(&mut store, "codex~other", &roots, now).unwrap();
            assert!(load_usage_rows(profile.path()).is_empty());
        }
        assert_eq!(
            scan_codex(&mut store, agent, &roots, now),
            Ok((true, false))
        );
        let rows = load_usage_rows(profile.path());
        assert_eq!(rows.len(), 1);
        let row = &rows[&format!("codex:{id}:2")];
        assert_eq!(row.agent_id, agent);
        assert_eq!((row.input, row.output), (25, 2));
        let saved = store.cursor(&key).unwrap().unwrap();
        assert_eq!(saved.offset, content.len() as u64);
        assert_eq!(saved.agent_id, agent);
        scan_codex(&mut store, agent, &roots, now + 1000).unwrap();
        let conn = Connection::open(profile.path().join("state/usage.db")).unwrap();
        let seen: i64 = conn
            .query_row("SELECT seen_at FROM cursors WHERE id = ?1", [&key], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(seen, now);
    }
}

// ---------------------------------------------------------------------------
// Protobuf encoding helpers for synthetic Antigravity tests
// ---------------------------------------------------------------------------

fn pb_varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let low = (n & 0x7f) as u8;
        n >>= 7;
        if n > 0 {
            out.push(low | 0x80);
        } else {
            out.push(low);
            break;
        }
    }
    out
}

fn pb_int(field: u32, value: u64) -> Vec<u8> {
    let mut out = pb_varint(u64::from(field << 3));
    out.extend(pb_varint(value));
    out
}

fn pb_bytes(field: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = pb_varint(u64::from((field << 3) | 2));
    out.extend(pb_varint(payload.len() as u64));
    out.extend_from_slice(payload);
    out
}

fn pb_text(field: u32, value: &str) -> Vec<u8> {
    pb_bytes(field, value.as_bytes())
}

fn agy_usage_blob(input: u64, output: u64, cache_read: u64, req_id: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(pb_int(2, input));
    out.extend(pb_int(3, output));
    if cache_read > 0 {
        out.extend(pb_int(5, cache_read));
    }
    if !req_id.is_empty() {
        out.extend(pb_text(7, req_id));
    }
    out
}

fn agy_step_blob(
    idx: u32,
    input: Option<(u64, u64, u64, &str)>,
    at_sec: Option<u64>,
    origin: &str,
    gen_idx: Option<u32>,
) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(sec) = at_sec {
        out.extend(pb_bytes(1, &pb_int(1, sec)));
        if input.is_some() {
            out.extend(pb_bytes(7, &pb_int(1, sec)));
        }
    }
    if let Some((inp, out_tok, cr, req_id)) = input {
        out.extend(pb_bytes(9, &agy_usage_blob(inp, out_tok, cr, req_id)));
    }
    let mut meta = Vec::new();
    meta.extend(pb_int(2, u64::from(idx)));
    if let Some(g) = gen_idx {
        meta.extend(pb_int(3, u64::from(g)));
    }
    meta.extend(pb_text(4, origin));
    out.extend(pb_bytes(20, &meta));
    out
}

fn agy_gen_blob(model: &str, input: u64, output: u64, cache_read: u64, req_id: &str) -> Vec<u8> {
    let mut chat = Vec::new();
    chat.extend(pb_bytes(
        4,
        &agy_usage_blob(input, output, cache_read, req_id),
    ));
    chat.extend(pb_text(19, model));
    pb_bytes(1, &chat)
}

#[test]
fn all_remaining_harnesses_are_supported() {
    for harness in [
        "antigravity",
        "deepseek",
        "cline",
        "qwen",
        "kimi",
        "minimax",
        "goose",
        "hermes",
    ] {
        assert!(
            is_supported_harness(harness),
            "{harness} should be supported"
        );
    }
}

#[test]
fn antigravity_scans_sqlite_late_steps_workspaces_and_transcript_backfill() {
    let profile = TempDir::new("agy-profile");
    let home = TempDir::new("agy-home");
    let now = 1_798_675_200_000i64;
    let sid_db = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let sid_child = "11111111-2222-4333-8444-555555555555";
    let sid_foreign = "ffffffff-bbbb-4ccc-8ddd-eeeeeeeeeeee";

    let root = home.path().join(".gemini").join("antigravity-cli");
    let conv_dir = root.join("conversations");
    fs::create_dir_all(&conv_dir).unwrap();

    // Seed workspace summaries with parent inheritance (sid_child inherits sid_db's workspace).
    {
        let ws_uri = if cfg!(windows) {
            "[\"file:///C:/repo/agy-app\"]"
        } else {
            "[\"file:///repo/agy-app\"]"
        };
        let conn = Connection::open(root.join("conversation_summaries.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
               conversation_id TEXT PRIMARY KEY,
               workspace_uris TEXT,
               parent_conversation_id TEXT
             );
             CREATE TABLE conversation_parents (
               conversation_id TEXT PRIMARY KEY,
               parent_id TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, NULL)",
            params![sid_db, ws_uri],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_parents VALUES (?1, ?2)",
            params![sid_child, sid_db],
        )
        .unwrap();
    }

    // Seed conversation DB with step 0 (resolved), step 1 (pending PLANNER=15),
    // step 2 (resolved with new model), and step 3 (copied from foreign cascade).
    let t0 = 1_798_600_000u64;
    let db_file = conv_dir.join(format!("{sid_db}.db"));
    {
        let conn = Connection::open(&db_file).unwrap();
        conn.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO gen_metadata VALUES (0, ?1)",
            params![agy_gen_blob("gemini-3-pro", 100, 10, 50, "req-0")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO gen_metadata VALUES (1, ?1)",
            params![agy_gen_blob("claude-sonnet-4-6", 300, 30, 0, "req-2")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO steps VALUES (0, 15, 0, ?1)",
            params![agy_step_blob(
                0,
                Some((100, 10, 50, "req-0")),
                Some(t0),
                sid_db,
                Some(0)
            )],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO steps VALUES (1, 15, 0, ?1)",
            params![agy_step_blob(1, None, Some(t0 + 60), sid_db, None)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO steps VALUES (2, 15, 0, ?1)",
            params![agy_step_blob(
                2,
                Some((300, 30, 0, "req-2")),
                Some(t0 + 60),
                sid_db,
                Some(1)
            )],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO steps VALUES (3, 15, 0, ?1)",
            params![agy_step_blob(
                3,
                Some((999, 99, 0, "req-f")),
                Some(t0 + 60),
                sid_foreign,
                None
            )],
        )
        .unwrap();
    }
    set_mtime_secs(&db_file, t0 + 60);

    // Transcript beside DB for sid_db must be suppressed once DB has steps.
    let db_tr_dir = root
        .join("brain")
        .join(sid_db)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&db_tr_dir).unwrap();
    fs::write(
        db_tr_dir.join("transcript.jsonl"),
        "{\"step_index\":99,\"input_tokens\":7777,\"output_tokens\":77}\n",
    )
    .unwrap();

    // Transcript-only session for sid_child: first line has placeholder model -> unresolved.
    let child_tr_dir = root
        .join("brain")
        .join(sid_child)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&child_tr_dir).unwrap();
    let child_tr = child_tr_dir.join("transcript.jsonl");
    let tr_line1 = format!(
        "{}\n{}\n",
        json!({
            "step_index": 0,
            "input_tokens": 120,
            "output_tokens": 15,
            "cache_read_tokens": 40,
            "model": "MODEL_PLACEHOLDER_M9999",
            "created_at": "2026-12-30T10:00:00.000Z"
        }),
        json!({
            "step_index": 1,
            "origin_cascade_id": sid_foreign,
            "input_tokens": 888,
            "output_tokens": 88
        })
    );
    fs::write(&child_tr, &tr_line1).unwrap();

    let env = test_env(home.path(), &[]);
    let parsed =
        parse_settings(&json!({ "version": 1, "usage": { "fromComputer": true } })).unwrap();
    let report = sync_local_logs_with(profile.path(), &parsed, &env, now).unwrap();
    assert!(!report.has_log_error);
    assert!(report.found_agents.contains(&"antigravity".to_owned()));

    let rows = load_usage_rows(profile.path());
    assert!(rows.contains_key(&format!("antigravity:{sid_db}:0")));
    assert!(rows.contains_key(&format!("antigravity:{sid_db}:2")));
    assert!(!rows.contains_key(&format!("antigravity:{sid_db}:1")));
    assert!(!rows.contains_key(&format!("antigravity:{sid_db}:3")));
    assert!(!rows.contains_key(&format!("antigravity:{sid_db}:99")));
    let expected_proj = if cfg!(windows) {
        "C:\\repo\\agy-app"
    } else {
        "/repo/agy-app"
    };
    assert_eq!(
        rows[&format!("antigravity:{sid_db}:0")].project.as_deref(),
        Some(expected_proj)
    );
    assert_eq!(
        rows[&format!("antigravity:{sid_child}:0")]
            .project
            .as_deref(),
        Some(expected_proj)
    );
    assert_eq!(
        rows[&format!("antigravity:{sid_child}:0")].model,
        "model_placeholder_m9999"
    );

    // Now fill in step 1 in DB AND append a resolved model line to child transcript.
    // Step 1 must inherit gemini-3-pro (before step 2 switched to claude-sonnet-4-6),
    // and child transcript's resumed scan must backfill step 0 with gemini-4-neon!
    {
        let conn = Connection::open(&db_file).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO steps VALUES (1, 15, 0, ?1)",
            params![agy_step_blob(
                1,
                Some((200, 20, 0, "req-1")),
                Some(t0 + 60),
                sid_db,
                None
            )],
        )
        .unwrap();
    }
    set_mtime_secs(&db_file, t0 + 120);
    let tr_line2 = format!(
        "{}\n",
        json!({
            "step_index": 2,
            "input_tokens": 250,
            "output_tokens": 25,
            "response_model": "gemini-4-neon",
            "created_at": "2026-12-30T10:02:00.000Z"
        })
    );
    fs::write(&child_tr, format!("{tr_line1}{tr_line2}")).unwrap();
    bump_mtime(&child_tr, 5);

    let report2 = sync_local_logs_with(profile.path(), &parsed, &env, now + 5000).unwrap();
    assert!(!report2.has_log_error);
    let rows2 = load_usage_rows(profile.path());
    assert_eq!(
        rows2[&format!("antigravity:{sid_db}:1")].agent_id,
        "antigravity"
    );
    assert_eq!(
        rows2[&format!("antigravity:{sid_db}:1")]
            .session_id
            .as_deref(),
        Some(sid_db)
    );
    assert_eq!(rows2[&format!("antigravity:{sid_db}:1")].input, 200);
    assert_eq!(
        rows2[&format!("antigravity:{sid_db}:1")].model,
        "gemini-3-pro"
    );
    assert_eq!(
        rows2[&format!("antigravity:{sid_db}:2")].model,
        "claude-sonnet-4-6"
    );
    assert_eq!(
        rows2[&format!("antigravity:{sid_child}:0")].model,
        "gemini-4-neon"
    );
    assert_eq!(
        rows2[&format!("antigravity:{sid_child}:2")].model,
        "gemini-4-neon"
    );

    // Verify KETTU_ANTIGRAVITY_EXTRA_HOMES and T3CODE_HOME root discovery.
    let extra_home = home.path().join("extra-agy");
    let t3_home = home.path().join("t3-home");
    let t3_root = t3_home
        .join("userdata")
        .join("providers")
        .join("antigravity")
        .join("inst-1")
        .join("antigravity-acp");
    fs::create_dir_all(&t3_root).unwrap();
    let extra_json = serde_json::to_string(&json!([
        { "home": extra_home.to_string_lossy(), "agentId": "antigravity~work" }
    ]))
    .unwrap();
    let env_extra = test_env(
        home.path(),
        &[
            ("KETTU_ANTIGRAVITY_EXTRA_HOMES", &extra_json),
            ("T3CODE_HOME", t3_home.to_str().unwrap()),
        ],
    );
    let roots = super::antigravity::discover_antigravity_roots("antigravity", &parsed, &env_extra);
    assert!(roots.iter().any(|r| r.agent_id == "antigravity~work"));
    assert!(
        roots
            .iter()
            .any(|r| r.root.ends_with("antigravity-acp") && r.agent_id == "antigravity")
    );

    // Verify addedAgents (`antigravity~work`), v1 cursor upgrade, late gen_metadata repair,
    // and late workspace project backfill (both unresolved and already-resolved model rows).
    let sid_late = "22222222-3333-4444-8555-666666666666";
    let sid_proj = "33333333-4444-4555-8666-777777777777";
    let work_home = home.path().join("agy-work-home");
    let work_root = work_home.join(".gemini").join("antigravity-cli");
    let work_conv = work_root.join("conversations");
    fs::create_dir_all(&work_conv).unwrap();
    let late_db = work_conv.join(format!("{sid_late}.db"));
    {
        let conn = Connection::open(&late_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
        )
        .unwrap();
        // Step 0 has usage + gen_metadata_idx=0, but gen_metadata has not been written yet.
        conn.execute(
            "INSERT INTO steps VALUES (0, 15, 0, ?1)",
            params![agy_step_blob(
                0,
                Some((150, 15, 0, "req-late-0")),
                Some(t0),
                sid_late,
                Some(0)
            )],
        )
        .unwrap();
        // Step 1 is pending PLANNER_RESPONSE without usage yet.
        conn.execute(
            "INSERT INTO steps VALUES (1, 15, 0, ?1)",
            params![agy_step_blob(1, None, Some(t0 + 60), sid_late, None)],
        )
        .unwrap();
    }
    set_mtime_secs(&late_db, t0 + 60);

    let proj_db = work_conv.join(format!("{sid_proj}.db"));
    {
        let conn = Connection::open(&proj_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO gen_metadata VALUES (0, ?1)",
            params![agy_gen_blob("gemini-3-pro", 90, 9, 0, "req-proj-0")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO steps VALUES (0, 15, 0, ?1)",
            params![agy_step_blob(
                0,
                Some((90, 9, 0, "req-proj-0")),
                Some(t0),
                sid_proj,
                Some(0)
            )],
        )
        .unwrap();
    }
    set_mtime_secs(&proj_db, t0);

    let parsed_with_added = parse_settings(&json!({
        "version": 1,
        "usage": { "fromComputer": true },
        "addedAgents": [{
            "id": "antigravity~work",
            "name": "Antigravity Work",
            "configDir": work_home.to_string_lossy(),
            "created": true,
            "sharedConfig": false
        }]
    }))
    .unwrap();

    sync_local_logs_with(profile.path(), &parsed_with_added, &env, now + 10_000).unwrap();
    let rows_late1 = load_usage_rows(profile.path());
    assert_eq!(
        rows_late1[&format!("antigravity:{sid_late}:0")].agent_id,
        "antigravity~work"
    );
    assert_eq!(rows_late1[&format!("antigravity:{sid_late}:0")].model, "");
    assert_eq!(
        rows_late1[&format!("antigravity:{sid_late}:0")].project,
        None
    );
    assert_eq!(
        rows_late1[&format!("antigravity:{sid_proj}:0")].model,
        "gemini-3-pro"
    );
    assert_eq!(
        rows_late1[&format!("antigravity:{sid_proj}:0")].project,
        None
    );

    // Late arrival: gen_metadata resolves step 0 model, step 1 receives usage,
    // and conversation_summaries.db backfills workspace project on both conversations.
    {
        let ws_uri = if cfg!(windows) {
            "[\"file:///C:/repo/agy-work\"]"
        } else {
            "[\"file:///repo/agy-work\"]"
        };
        let conn = Connection::open(work_root.join("conversation_summaries.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, workspace_uris TEXT);
             CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2)",
            params![sid_late, ws_uri],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2)",
            params![sid_proj, ws_uri],
        )
        .unwrap();
    }
    {
        let conn = Connection::open(&late_db).unwrap();
        conn.execute(
            "INSERT INTO gen_metadata VALUES (0, ?1)",
            params![agy_gen_blob("gemini-4-neon", 150, 15, 0, "req-late-0")],
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO steps VALUES (1, 15, 0, ?1)",
            params![agy_step_blob(
                1,
                Some((210, 21, 0, "req-late-1")),
                Some(t0 + 120),
                sid_late,
                None
            )],
        )
        .unwrap();
    }
    set_mtime_secs(&proj_db, t0 + 180);
    // Simulate a legacy v1 cursor stored past every step on an unchanged file to verify v1 upgrade.
    {
        let db_path = profile.path().join("state").join("usage.db");
        let conn = Connection::open(db_path).unwrap();
        let meta = fs::metadata(&late_db).unwrap();
        let mtime_i64 = super::stream::file_mtime_ns(&meta) as i64;
        let updated = conn
            .execute(
                "UPDATE cursors SET size = ?1, mtime_ns = ?2, state = ?3 WHERE id = ?4",
                params![
                    meta.len() as i64,
                    mtime_i64,
                    json!({ "v": 1, "lastStepIdx": 1, "stepCount": 2, "lastGenIdx": -1, "genCount": 0 })
                        .to_string(),
                    late_db.to_string_lossy().as_ref()
                ],
            )
            .unwrap();
        assert_eq!(updated, 1);
    }

    sync_local_logs_with(profile.path(), &parsed_with_added, &env, now + 15_000).unwrap();
    let rows_late2 = load_usage_rows(profile.path());
    let expected_work_proj = if cfg!(windows) {
        "C:\\repo\\agy-work"
    } else {
        "/repo/agy-work"
    };
    assert_eq!(
        rows_late2[&format!("antigravity:{sid_late}:0")].model,
        "gemini-4-neon"
    );
    assert_eq!(
        rows_late2[&format!("antigravity:{sid_late}:0")]
            .project
            .as_deref(),
        Some(expected_work_proj)
    );
    assert_eq!(rows_late2[&format!("antigravity:{sid_late}:1")].input, 210);
    assert_eq!(
        rows_late2[&format!("antigravity:{sid_late}:1")].model,
        "gemini-4-neon"
    );
    assert_eq!(
        rows_late2[&format!("antigravity:{sid_proj}:0")].model,
        "gemini-3-pro"
    );
    assert_eq!(
        rows_late2[&format!("antigravity:{sid_proj}:0")]
            .project
            .as_deref(),
        Some(expected_work_proj)
    );

    // Reimporting base "antigravity" clears and re-imports both primary and added antigravity~work.
    reimport_local_agent_with(
        profile.path(),
        &parsed_with_added,
        "antigravity",
        &env,
        now + 20_000,
    )
    .unwrap();
    let rows_reimported = load_usage_rows(profile.path());
    assert_eq!(
        rows_reimported[&format!("antigravity:{sid_db}:1")].input,
        200
    );
    assert_eq!(
        rows_reimported[&format!("antigravity:{sid_late}:1")].agent_id,
        "antigravity~work"
    );
}

#[test]
fn deepseek_scans_concatenated_zstd_with_torn_frame_and_plain_jsonl() {
    let profile = TempDir::new("dsh-profile");
    let home = TempDir::new("dsh-home");
    let now = 1_798_675_200_000i64;

    let sess_dir = home
        .path()
        .join(".dsh")
        .join("sessions")
        .join("ws-1")
        .join("dsh-1");
    fs::create_dir_all(&sess_dir).unwrap();

    let f1_text = format!(
        "{}\n{}\n",
        json!({ "type": "session", "version": 4, "id": "dsh-1", "cwd": "/repo/dsh" }),
        json!({
            "type": "assistant/message",
            "time": 1_797_760_800_000i64,
            "data": {
                "turn": 1,
                "step": 1,
                "message": { "id": "dm-1", "source": { "model": "deepseek-reasoner" } },
                "usage": {
                    "inputTokens": 800,
                    "outputTokens": 350,
                    "cacheReadTokens": 2000,
                    "cacheWriteTokens": 50
                }
            }
        })
    );
    let f2_text = format!(
        "{}\n",
        json!({
            "type": "compaction/summary",
            "time": 1_797_760_860_000i64,
            "data": {
                "compactionId": "cmp-1",
                "model": "deepseek-chat",
                "usage": {
                    "inputTokens": 400,
                    "outputTokens": 90,
                    "cacheReadTokens": 1000,
                    "cacheWriteTokens": 0
                }
            }
        })
    );

    let frame1 = zstd::stream::encode_all(f1_text.as_bytes(), 0).unwrap();
    let frame2 = zstd::stream::encode_all(f2_text.as_bytes(), 0).unwrap();
    let torn_len = (frame2.len() / 2).max(5).min(frame2.len() - 1);
    let mut partial = frame1.clone();
    partial.extend_from_slice(&frame2[..torn_len]);

    let (frames, boundary_ok) = scan_zstd_frames(&partial);
    assert!(boundary_ok);
    assert_eq!(frames.len(), 1);

    let zstd_file = sess_dir.join("session.v4.jsonl.zstd");
    fs::write(&zstd_file, &partial).unwrap();

    // Also place a plain JSONL session log alongside.
    let plain_file = sess_dir.join("session.plain.jsonl");
    fs::write(
        &plain_file,
        format!(
            "{}\n{}\n",
            json!({ "type": "session", "id": "dsh-plain", "cwd": "/repo/plain" }),
            json!({
                "type": "assistant/message",
                "time": 1_797_760_900i64,
                "data": {
                    "turn": 2,
                    "step": 3,
                    "model": "deepseek-chat",
                    "usage": { "inputTokens": 100, "outputTokens": 25 }
                }
            })
        ),
    )
    .unwrap();

    let env = test_env(home.path(), &[]);
    let parsed =
        parse_settings(&json!({ "version": 1, "usage": { "fromComputer": true } })).unwrap();
    let report = sync_local_logs_with(profile.path(), &parsed, &env, now).unwrap();
    assert!(!report.has_log_error);
    assert!(report.found_agents.contains(&"deepseek".to_owned()));

    let rows = load_usage_rows(profile.path());
    assert_eq!(rows["deepseek:dm-1"].input, 800);
    assert_eq!(rows["deepseek:dm-1"].output, 350);
    assert_eq!(rows["deepseek:dm-1"].cache_read, 2000);
    assert_eq!(rows["deepseek:dm-1"].cache_write, 50);
    assert_eq!(rows["deepseek:dm-1"].project.as_deref(), Some("/repo/dsh"));
    assert_eq!(rows["deepseek:dm-1"].model, "deepseek-reasoner");
    assert!(!rows.contains_key("deepseek:compact:cmp-1"));
    assert!(rows.contains_key("deepseek:dsh-plain:t2:s3:1797760900000"));

    // Complete frame 2 and re-sync -> resumes from end of frame 1 and imports compaction.
    let mut full = frame1;
    full.extend_from_slice(&frame2);
    fs::write(&zstd_file, &full).unwrap();
    bump_mtime(&zstd_file, 5);

    sync_local_logs_with(profile.path(), &parsed, &env, now + 5000).unwrap();
    let rows2 = load_usage_rows(profile.path());
    assert_eq!(rows2["deepseek:compact:cmp-1"].input, 400);
    assert_eq!(rows2["deepseek:compact:cmp-1"].model, "deepseek-chat");
    assert_eq!(
        rows2["deepseek:compact:cmp-1"].project.as_deref(),
        Some("/repo/dsh")
    );
}

#[test]
fn cline_scans_sdk_subagents_forks_legacy_resume_classic_and_env_overrides() {
    assert_eq!(cline_fresh_input(1000, 600, 100), 300);
    assert_eq!(cline_fresh_input(700, 600, 100), 0);
    assert_eq!(cline_fresh_input(20, 5000, 0), 20);

    let profile = TempDir::new("cline-profile");
    let home = TempDir::new("cline-home");
    let now = 1_798_675_200_000i64;
    let t0 = 1_797_760_800_000i64;

    let moved_sessions = home.path().join("custom-cline-sessions");
    let data_dir = home.path().join(".cline").join("data");

    // SDK session + subagent + fork + legacy resume.
    let s1 = moved_sessions.join("sess-1");
    fs::create_dir_all(&s1).unwrap();
    fs::write(
        s1.join("sess-1.json"),
        serde_json::to_string(&json!({
            "cwd": "/repo/cline-app",
            "model": "openai/gpt-5.4"
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        s1.join("sess-1.messages.json"),
        serde_json::to_string(&json!({
            "sessionId": "sess-1",
            "messages": [
                {
                    "id": "a1",
                    "role": "assistant",
                    "ts": t0 + 1000,
                    "modelInfo": { "id": "anthropic/claude-sonnet-4-5-20250929" },
                    "metrics": { "inputTokens": 1000, "outputTokens": 50, "cacheReadTokens": 600, "cacheWriteTokens": 100, "cost": 0.02 }
                },
                {
                    "id": "a2",
                    "role": "assistant",
                    "ts": t0 + 2000,
                    "metrics": { "inputTokens": 20, "outputTokens": 10, "cacheReadTokens": 5000, "cacheWriteTokens": 0, "cost": 0 }
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        s1.join("explorer.messages.json"),
        serde_json::to_string(&json!({
            "sessionId": "sess-1__explorer",
            "messages": [
                {
                    "id": "s1",
                    "role": "assistant",
                    "ts": t0 + 5000,
                    "modelInfo": { "id": "claude-haiku-4-5" },
                    "metrics": { "inputTokens": 300, "outputTokens": 30, "cacheReadTokens": 200, "cacheWriteTokens": 0 }
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // Forked session skips messages before forkedAt.
    let fork_dir = moved_sessions.join("fork-1");
    fs::create_dir_all(&fork_dir).unwrap();
    fs::write(
        fork_dir.join("fork-1.json"),
        serde_json::to_string(&json!({
            "metadata": { "fork": { "forkedAt": t0 + 1500 } }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        fork_dir.join("fork-1.messages.json"),
        serde_json::to_string(&json!({
            "messages": [
                { "id": "old", "role": "assistant", "ts": t0 + 1000, "metrics": { "inputTokens": 900, "outputTokens": 9 } },
                { "id": "new", "role": "assistant", "ts": t0 + 2000, "metrics": { "inputTokens": 70, "outputTokens": 7 } }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // Legacy resumed task skips pre-marker history.
    let legacy_dir = moved_sessions.join("legacy-1");
    fs::create_dir_all(&legacy_dir).unwrap();
    fs::write(
        legacy_dir.join("legacy-1.messages.json"),
        serde_json::to_string(&json!([
            { "id": "pre", "role": "assistant", "ts": t0, "metrics": { "inputTokens": 90000, "outputTokens": 9000 } },
            { "id": "warn", "role": "user", "content": "Warning: this is a legacy conversation, which means tool names may have changed." },
            { "id": "post", "role": "assistant", "ts": t0 + 100, "metrics": { "inputTokens": 45, "outputTokens": 5 } }
        ]))
        .unwrap(),
    )
    .unwrap();

    // Classic Cline task + taskHistory + task_metadata.
    let state_dir = data_dir.join("state");
    let task_dir = data_dir.join("tasks").join("task-1");
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&task_dir).unwrap();
    fs::write(
        state_dir.join("taskHistory.json"),
        serde_json::to_string(&json!([
            { "id": "task-1", "cwdOnTaskInitialization": "/repo/classic" }
        ]))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        task_dir.join("task_metadata.json"),
        serde_json::to_string(&json!({
            "model_usage": [{ "ts": t0 - 1000, "model_id": "gpt-5.4" }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        task_dir.join("ui_messages.json"),
        serde_json::to_string(&json!([
            {
                "ts": t0 + 100,
                "type": "say",
                "say": "api_req_started",
                "modelInfo": { "modelId": "claude-sonnet-4-5-20250929" },
                "text": serde_json::to_string(&json!({ "tokensIn": 3, "tokensOut": 200, "cacheWrites": 1500, "cacheReads": 20000, "cost": 0.05 })).unwrap()
            },
            {
                "ts": t0 + 200,
                "type": "say",
                "say": "api_req_started",
                "text": serde_json::to_string(&json!({ "tokensIn": 8000, "tokensOut": 100, "cacheReads": 2000, "cost": 0 })).unwrap()
            }
        ]))
        .unwrap(),
    )
    .unwrap();

    let env = test_env(
        home.path(),
        &[(
            "CLINE_SESSION_DATA_DIR",
            moved_sessions.to_str().expect("utf8 path"),
        )],
    );
    let parsed =
        parse_settings(&json!({ "version": 1, "usage": { "fromComputer": true } })).unwrap();
    let report = sync_local_logs_with(profile.path(), &parsed, &env, now).unwrap();
    assert!(!report.has_log_error);
    assert!(report.found_agents.contains(&"cline".to_owned()));

    let rows = load_usage_rows(profile.path());
    assert_eq!(rows["cline:sess-1:a1"].input, 300);
    assert_eq!(rows["cline:sess-1:a1"].model, "claude-sonnet-4-5");
    assert_eq!(rows["cline:sess-1:a1"].cost, Some(0.02));
    assert_eq!(rows["cline:sess-1:a2"].input, 20);
    assert_eq!(rows["cline:sess-1:a2"].model, "gpt-5.4");
    assert_eq!(rows["cline:sess-1:a2"].cost, None);
    assert_eq!(rows["cline:sess-1__explorer:s1"].input, 100);
    assert!(!rows.contains_key("cline:fork-1:old"));
    assert_eq!(rows["cline:fork-1:new"].input, 70);
    assert!(!rows.contains_key("cline:legacy-1:pre"));
    assert_eq!(rows["cline:legacy-1:post"].input, 45);
    assert_eq!(rows[&format!("cline:task-1:req:{}", t0 + 100)].input, 3);
    assert_eq!(
        rows[&format!("cline:task-1:req:{}", t0 + 100)].cost,
        Some(0.05)
    );
    assert_eq!(rows[&format!("cline:task-1:req:{}", t0 + 200)].input, 8000);
    assert_eq!(
        rows[&format!("cline:task-1:req:{}", t0 + 200)].model,
        "gpt-5.4"
    );
    assert_eq!(rows[&format!("cline:task-1:req:{}", t0 + 200)].cost, None);

    // Corrupt Cline log marks has_log_error without committing a cursor for it.
    let bad_dir = moved_sessions.join("bad");
    fs::create_dir_all(&bad_dir).unwrap();
    let bad_file = bad_dir.join("bad.messages.json");
    fs::write(&bad_file, "{\"messages\": [").unwrap();
    let report_bad = sync_local_logs_with(profile.path(), &parsed, &env, now + 5000).unwrap();
    assert!(report_bad.has_log_error);
    let cursors = load_cursors(profile.path());
    assert!(!cursors.contains_key(bad_file.to_str().unwrap()));

    // Added instance `cline~work` keeps isolated cursors prefixed with `cline~work:`.
    let work_cfg = home.path().join("cline-work");
    let work_sess = work_cfg.join("data").join("sessions").join("ws1");
    fs::create_dir_all(&work_sess).unwrap();
    let work_file = work_sess.join("ws1.messages.json");
    fs::write(
        &work_file,
        serde_json::to_string(&json!({
            "messages": [
                { "id": "w1", "role": "assistant", "ts": t0, "metrics": { "inputTokens": 30, "outputTokens": 5 } }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let parsed_work = parse_settings(&json!({
        "version": 1,
        "usage": { "fromComputer": true, "disabledLogAgents": ["cline"] },
        "addedAgents": [{
            "id": "cline~work",
            "name": "Cline Work",
            "configDir": work_cfg.to_string_lossy(),
            "created": true,
            "sharedConfig": false
        }]
    }))
    .unwrap();
    let report_work = sync_local_logs_with(profile.path(), &parsed_work, &env, now + 8000).unwrap();
    assert!(!report_work.has_log_error);
    let cursors_work = load_cursors(profile.path());
    let work_cid = format!("cline~work:{}", work_file.to_string_lossy());
    assert_eq!(cursors_work[&work_cid].0, "cline~work");
    assert!(cursors_work[&work_cid].1 > 0);
    let rows_work = load_usage_rows(profile.path());
    assert_eq!(rows_work["cline:ws1:w1"].agent_id, "cline~work");
}

#[test]
fn qwen_scans_jsonl_telemetry_archive_glued_objects_and_thoughts_apart() {
    let profile = TempDir::new("qwen-profile");
    let home = TempDir::new("qwen-home");
    let now = 1_798_675_200_000i64;
    let sid = "0a1b2c3d-1111-2222-3333-444455556666";
    let side_sid = "9f8e7d6c-1111-2222-3333-444455556666";

    let chats = home
        .path()
        .join(".qwen")
        .join("projects")
        .join("-repo-demo")
        .join("chats");
    let archive = chats.join("archive");
    fs::create_dir_all(&archive).unwrap();

    let api_event = |uuid: &str,
                     exec: Option<&str>,
                     model: &str,
                     auth: &str,
                     inp: i64,
                     out: i64,
                     cached: i64,
                     thoughts: i64,
                     total: i64,
                     forked: bool| {
        let mut obj = json!({
            "uuid": uuid,
            "sessionId": sid,
            "timestamp": "2026-12-20T10:00:01.000Z",
            "type": "system",
            "subtype": "ui_telemetry",
            "cwd": "/repo/demo",
            "systemPayload": {
                "uiEvent": {
                    "event.name": "qwen-code.api_response",
                    "event.timestamp": "2026-12-20T10:00:00.000Z",
                    "model": model,
                    "input_token_count": inp,
                    "output_token_count": out,
                    "cached_content_token_count": cached,
                    "thoughts_token_count": thoughts,
                    "total_token_count": total,
                    "auth_type": auth
                }
            }
        });
        if let Some(ex) = exec {
            obj["systemPayload"]["uiEvent"]["execution_id"] = json!(ex);
        }
        if forked {
            obj["forkedFrom"] = json!({ "sessionId": "other" });
        }
        serde_json::to_string(&obj).unwrap()
    };

    let main_file = chats.join(format!("{sid}.jsonl"));
    let glued = format!(
        "{}{}\n",
        api_event(
            "g1",
            Some("exec-g1"),
            "qwen3-coder-plus",
            "openai",
            1000,
            300,
            400,
            100,
            1300,
            false
        ),
        api_event(
            "g2",
            Some("exec-g2"),
            "gemini-2.5-pro",
            "gemini",
            500,
            50,
            100,
            20,
            570,
            false
        ),
    );
    let forked_line = format!(
        "{}\n",
        api_event(
            "f1",
            Some("exec-f1"),
            "qwen3-coder-plus",
            "openai",
            999,
            9,
            0,
            0,
            1008,
            true
        )
    );
    fs::write(&main_file, format!("{glued}{forked_line}")).unwrap();

    // Telemetry sidecar in archive/ without execution_id falls back to record.uuid.
    let mut side_obj = json!({
        "uuid": "side-1",
        "sessionId": side_sid,
        "timestamp": "2026-12-20T10:05:00.000Z",
        "type": "system",
        "subtype": "ui_telemetry",
        "cwd": "/repo/demo",
        "systemPayload": {
            "uiEvent": {
                "event.name": "qwen-code.api_response",
                "model": "qwen3-coder-plus",
                "input_token_count": 40,
                "output_token_count": 4,
                "auth_type": "openai"
            }
        }
    });
    fs::write(
        archive.join(format!("{side_sid}.telemetry.json")),
        format!("{}\n", serde_json::to_string(&side_obj).unwrap()),
    )
    .unwrap();
    // Non-matching sidecar ignored.
    side_obj["uuid"] = json!("ignored");
    fs::write(
        chats.join(format!("{side_sid}.title.json")),
        format!("{}\n", serde_json::to_string(&side_obj).unwrap()),
    )
    .unwrap();

    let env = test_env(home.path(), &[]);
    let parsed =
        parse_settings(&json!({ "version": 1, "usage": { "fromComputer": true } })).unwrap();
    let report = sync_local_logs_with(profile.path(), &parsed, &env, now).unwrap();
    assert!(!report.has_log_error);
    assert!(report.found_agents.contains(&"qwen".to_owned()));

    let rows = load_usage_rows(profile.path());
    let g1 = &rows[&format!("qwen:{sid}:exec-g1")];
    assert_eq!(
        (g1.input, g1.output, g1.cache_read, g1.reasoning),
        (600, 300, 400, None)
    );
    let g2 = &rows[&format!("qwen:{sid}:exec-g2")];
    assert_eq!(
        (g2.input, g2.output, g2.cache_read, g2.reasoning),
        (400, 50, 100, Some(20))
    );
    assert!(!rows.contains_key(&format!("qwen:{sid}:exec-f1")));
    assert_eq!(rows[&format!("qwen:{side_sid}:side-1")].input, 40);
    assert!(!rows.contains_key(&format!("qwen:{side_sid}:ignored")));

    // Incremental append only reads new line.
    let appended = format!(
        "{}\n",
        api_event(
            "a5",
            Some("exec-5"),
            "qwen3-coder-plus",
            "openai",
            10,
            5,
            0,
            0,
            15,
            false
        )
    );
    fs::write(&main_file, format!("{glued}{forked_line}{appended}")).unwrap();
    bump_mtime(&main_file, 5);
    sync_local_logs_with(profile.path(), &parsed, &env, now + 5000).unwrap();
    let rows2 = load_usage_rows(profile.path());
    assert_eq!(rows2[&format!("qwen:{sid}:exec-5")].input, 10);
}

#[test]
fn kimi_minimax_goose_and_hermes_scan_incrementally_and_reimport() {
    let profile = TempDir::new("rest-profile");
    let home = TempDir::new("rest-home");
    let now = 1_798_675_200_000i64;

    // 1. Kimi Code (`agents/main/wire.jsonl` + `agents/agent-1/wire.jsonl`)
    let kimi_sess = home
        .path()
        .join(".kimi-code")
        .join("sessions")
        .join("ws-1")
        .join("ksess-1");
    let kimi_main = kimi_sess.join("agents").join("main");
    let kimi_sub = kimi_sess.join("agents").join("agent-1");
    fs::create_dir_all(&kimi_main).unwrap();
    fs::create_dir_all(&kimi_sub).unwrap();
    fs::write(
        kimi_sess.join("session.json"),
        serde_json::to_string(&json!({ "cwd": "/repo/kimi" })).unwrap(),
    )
    .unwrap();
    fs::write(
        kimi_main.join("wire.jsonl"),
        format!(
            "{}\n{}\n{}\n",
            json!({
                "type": "usage.record",
                "time": 1_797_760_800i64,
                "model": "kimi-k2.5",
                "usage": { "inputOther": 500, "output": 120, "inputCacheRead": 300, "inputCacheCreation": 40 }
            }),
            json!({
                "type": "context.append_loop_event",
                "time": 1_797_760_801i64,
                "event": {
                    "type": "step.end",
                    "messageId": "km-1",
                    "usage": { "inputOther": 500, "output": 120, "inputCacheRead": 300, "inputCacheCreation": 40 }
                }
            }),
            json!({
                "type": "agent.message.appended",
                "time": 1_797_760_810i64,
                "message": {
                    "message": { "role": "assistant" },
                    "meta": {
                        "messageId": "km-2",
                        "model": { "provider": "kimi", "model": "kimi-k2-thinking" },
                        "usage": { "inputOther": 200, "output": 90, "inputCacheRead": 100, "inputCacheCreation": 0 }
                    }
                }
            })
        ),
    )
    .unwrap();
    fs::write(
        kimi_sub.join("wire.jsonl"),
        format!(
            "{}\n",
            json!({
                "type": "context.append_loop_event",
                "agentId": "agent-1",
                "time": 1_797_760_820i64,
                "event": {
                    "type": "step.end",
                    "model": "kimi-k2.5",
                    "usage": { "inputOther": 150, "output": 60, "inputCacheRead": 50, "inputCacheCreation": 0 }
                }
            })
        ),
    )
    .unwrap();

    // 2. MiniMax Code (`runtime-state.sqlite`)
    let mm_db = home
        .path()
        .join(".minimax")
        .join("v2")
        .join("sqlite")
        .join("runtime-state.sqlite");
    fs::create_dir_all(mm_db.parent().unwrap()).unwrap();
    {
        let conn = Connection::open(&mm_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE local_runtime_sessions (session_id TEXT PRIMARY KEY, workspace_dir TEXT, project_workspace_dir TEXT);
             CREATE TABLE local_runtime_token_usage (
               id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, model TEXT, ts INTEGER,
               input_tokens INTEGER, output_tokens INTEGER, reasoning_tokens INTEGER,
               cache_read_tokens INTEGER, cache_write_tokens INTEGER, cost_usd REAL
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO local_runtime_sessions VALUES ('mm-1', '/repo/ws', '/repo/minimax')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO local_runtime_token_usage (session_id, model, ts, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, cost_usd)
             VALUES ('mm-1', 'custom_provider:p1/MiniMax-M2.5', 1797760800000, 600, 180, 40, 200, 30, 0.0)",
            [],
        )
        .unwrap();
    }

    // 3. Goose (`sessions.db` via GOOSE_PATH_ROOT)
    let goose_root = home.path().join("goose-root");
    let goose_db = goose_root.join("data").join("sessions").join("sessions.db");
    fs::create_dir_all(goose_db.parent().unwrap()).unwrap();
    {
        let conn = Connection::open(&goose_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
               id TEXT PRIMARY KEY, working_dir TEXT, created_at TEXT, updated_at TEXT,
               accumulated_input_tokens INTEGER, accumulated_output_tokens INTEGER,
               accumulated_cache_read_tokens INTEGER, accumulated_cache_write_tokens INTEGER,
               model_config_json TEXT
             );
             CREATE TABLE usage_ledger (
               id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, created_timestamp INTEGER,
               model TEXT, input_tokens INTEGER, output_tokens INTEGER,
               cache_read_tokens INTEGER, cache_write_tokens INTEGER, cost REAL, cost_source TEXT
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('g1', '/repo/goose', '2026-12-20 10:00:00', '2026-12-20 10:00:00', 1000, 200, 600, 100, '{\"model_name\":\"gpt-5.4\"}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO usage_ledger (session_id, created_timestamp, model, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost, cost_source)
             VALUES ('g1', 1797760800, 'anthropic/claude-sonnet-4-5-20250929', 1000, 200, 600, 100, 0.01, 'provider_reported')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('g-old', '/repo/old', '2026-11-01 08:30:00', '2026-11-01 08:30:00', 400, 40, 100, 0, '{\"model_name\":\"gpt-5.4\"}')",
            [],
        )
        .unwrap();
    }

    // 4. Hermes (`state.db` + `profiles/work/state.db`)
    let hermes_home = home.path().join(".hermes");
    let hermes_db = hermes_home.join("state.db");
    let hermes_prof_db = hermes_home.join("profiles").join("work").join("state.db");
    fs::create_dir_all(hermes_prof_db.parent().unwrap()).unwrap();
    let hermes_schema = "
        CREATE TABLE sessions (
          id TEXT PRIMARY KEY, model TEXT, started_at REAL, cwd TEXT,
          input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
          cache_write_tokens INTEGER, actual_cost_usd REAL, cost_status TEXT
        );
        CREATE TABLE session_model_usage (
          session_id TEXT, model TEXT, billing_provider TEXT, billing_base_url TEXT,
          billing_mode TEXT, task TEXT, input_tokens INTEGER, output_tokens INTEGER,
          cache_read_tokens INTEGER, cache_write_tokens INTEGER, actual_cost_usd REAL,
          cost_status TEXT, first_seen REAL
        );";
    {
        let conn = Connection::open(&hermes_db).unwrap();
        conn.execute_batch(hermes_schema).unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('h1', 'anthropic/claude-opus-4.5', 1797760800.25, '/repo/h1', 600, 200, 3000, 200, 0.05, 'actual')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_model_usage VALUES ('h1', 'anthropic/claude-opus-4.5', 'anthropic', '', '', '', 600, 200, 3000, 200, 0.05, 'actual', 1797760860)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('h2', 'unknown', 1797760800.25, '/repo/h2', 70, 30, 0, 0, 0.0, 'estimated')",
            [],
        )
        .unwrap();
    }
    {
        let conn = Connection::open(&hermes_prof_db).unwrap();
        conn.execute_batch(hermes_schema).unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('p1', 'gpt-5.4', 1797760800.0, '/repo/p1', 5, 5, 0, 0, 0.0, 'estimated')",
            [],
        )
        .unwrap();
    }

    let env = test_env(
        home.path(),
        &[("GOOSE_PATH_ROOT", goose_root.to_str().expect("utf8 path"))],
    );
    let parsed =
        parse_settings(&json!({ "version": 1, "usage": { "fromComputer": true } })).unwrap();
    let report = sync_local_logs_with(profile.path(), &parsed, &env, now).unwrap();
    assert!(!report.has_log_error);
    for expected in ["kimi", "minimax", "goose", "hermes"] {
        assert!(
            report.found_agents.contains(&expected.to_owned()),
            "{expected} missing from found_agents"
        );
    }

    let rows = load_usage_rows(profile.path());
    // Kimi checks (including SHA-256 fallback identity for subagent without messageId).
    assert_eq!(rows["kimi:agent-loop:km-1"].model, "kimi-k2.5");
    assert_eq!(
        rows["kimi:agent-loop:km-1"].project.as_deref(),
        Some("/repo/kimi")
    );
    assert_eq!(rows["kimi:kimi:km-2"].model, "kimi-k2-thinking");
    assert!(
        rows.keys()
            .any(|k| k.starts_with("kimi:subagent:") && k.len() == "kimi:subagent:".len() + 24)
    );

    // MiniMax checks.
    assert_eq!(rows["minimax:mm-1:1"].model, "minimax-m2.5");
    assert_eq!(
        rows["minimax:mm-1:1"].project.as_deref(),
        Some("/repo/minimax")
    );
    assert_eq!(rows["minimax:mm-1:1"].reasoning, Some(40));
    assert_eq!(rows["minimax:mm-1:1"].cost, None);

    // Goose checks.
    assert_eq!(rows["goose:g1:1"].input, 300);
    assert_eq!(rows["goose:g1:1"].model, "claude-sonnet-4-5");
    assert_eq!(rows["goose:g1:1"].cost, Some(0.01));
    assert_eq!(rows["goose:g-old:carried"].input, 300);
    assert_eq!(rows["goose:g-old:carried"].model, "gpt-5.4");

    // Hermes checks.
    let opus_key = "hermes:h1:anthropic/claude-opus-4.5|anthropic|||";
    assert_eq!(rows[opus_key].input, 600);
    assert_eq!(rows[opus_key].cost, Some(0.05));
    assert_eq!(rows["hermes:h2:session"].model, "");
    assert_eq!(rows["hermes:h2:session"].at, 1_797_760_800_250);
    assert_eq!(rows["hermes:p1:session"].input, 5);

    // Verify Hermes leftover zeroing emission directly when per-route rows catch up.
    {
        let conn = Connection::open(&hermes_db).unwrap();
        let cursors = load_cursors(profile.path());
        let (_, _, state) = &cursors[hermes_db.to_str().unwrap()];
        let cursor = super::super::db::FileCursor {
            agent_id: "hermes".to_owned(),
            size: 0,
            mtime_ns: 0,
            offset: 0,
            tail: None,
            state: state.clone(),
        };
        conn.execute(
            "INSERT INTO session_model_usage VALUES ('h2', 'gpt-5.4', '', '', '', '', 70, 30, 0, 0, 0.0, 'estimated', 1797760860)",
            [],
        )
        .unwrap();
        let (emitted, next_state) = read_hermes_db(&conn, "hermes", now, Some(&cursor))
            .unwrap()
            .unwrap();
        let zeroed = emitted
            .iter()
            .find(|r| r.key == "hermes:h2:session")
            .expect("emits zeroed leftover row");
        assert_eq!((zeroed.input, zeroed.output), (0, 0));
        assert!(emitted.iter().any(|r| r.key == "hermes:h2:gpt-5.4||||"));
        // Unchanged session h1 must not be re-emitted.
        assert!(
            !emitted
                .iter()
                .any(|r| r.session_id.as_deref() == Some("h1"))
        );
        let parsed_state: Value = serde_json::from_str(&next_state).unwrap();
        assert!(
            !parsed_state["sessions"]["h2"]
                .as_str()
                .unwrap()
                .ends_with('+')
        );
    }

    // Reimport on MiniMax after adding row 2 purges and rebuilds cleanly.
    {
        let conn = Connection::open(&mm_db).unwrap();
        conn.execute(
            "INSERT INTO local_runtime_token_usage (session_id, model, ts, input_tokens, output_tokens, reasoning_tokens, cache_read_tokens, cache_write_tokens, cost_usd)
             VALUES ('mm-1', 'minimax/minimax-m2.5', 1797760860000, 300, 100, 0, 50, 0, 0.0125)",
            [],
        )
        .unwrap();
    }
    bump_mtime(&mm_db, 5);
    reimport_local_agent_with(profile.path(), &parsed, "minimax", &env, now + 10_000).unwrap();
    let rows_after = load_usage_rows(profile.path());
    assert_eq!(rows_after["minimax:mm-1:2"].input, 300);
    assert_eq!(rows_after["minimax:mm-1:2"].cost, Some(0.0125));
    assert_eq!(rows_after["minimax:mm-1:2"].reasoning, None);
}

#[test]
fn locations_align_cline_data_dir_and_cross_platform_paths() {
    let profile = TempDir::new("loc-profile");
    let home = TempDir::new("loc-home");
    let now = 1_798_675_200_000i64;
    let t0 = 1_797_760_800_000i64;

    // 1. CLINE_DATA_DIR moves both sessions and tasks and is scanned end-to-end.
    let cline_data = home.path().join("moved-cline-data");
    let cline_sess = cline_data.join("sessions").join("cs-1");
    let cline_task = cline_data.join("tasks").join("ct-1");
    fs::create_dir_all(&cline_sess).unwrap();
    fs::create_dir_all(&cline_task).unwrap();
    fs::write(
        cline_sess.join("cs-1.messages.json"),
        serde_json::to_string(&json!({
            "sessionId": "cs-1",
            "messages": [
                { "id": "m1", "role": "assistant", "ts": t0, "modelInfo": { "id": "gpt-5.4" }, "metrics": { "inputTokens": 400, "outputTokens": 40, "cacheReadTokens": 100, "cacheWriteTokens": 0 } }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        cline_task.join("ui_messages.json"),
        serde_json::to_string(&json!([
            { "ts": t0 + 100, "type": "say", "say": "api_req_started", "text": "{\"tokensIn\":50,\"tokensOut\":10}" }
        ]))
        .unwrap(),
    )
    .unwrap();

    let env = test_env(
        home.path(),
        &[("CLINE_DATA_DIR", cline_data.to_str().expect("utf8"))],
    );
    let locs = reader_locations("cline", &env, None, None, &[]);
    assert_eq!(locs.len(), 2);
    assert!(locs[0].ends_with("sessions"));
    assert!(locs[1].ends_with("tasks"));
    assert!(locs[0].contains("moved-cline-data"));
    assert!(locs[1].contains("moved-cline-data"));

    let parsed =
        parse_settings(&json!({ "version": 1, "usage": { "fromComputer": true } })).unwrap();
    let report = sync_local_logs_with(profile.path(), &parsed, &env, now).unwrap();
    assert!(!report.has_log_error);
    assert!(report.found_agents.contains(&"cline".to_owned()));
    let rows = load_usage_rows(profile.path());
    assert_eq!(rows["cline:cs-1:m1"].input, 300);
    assert_eq!(rows[&format!("cline:ct-1:req:{}", t0 + 100)].input, 50);

    // 2. Cross-platform path rules: Windows, macOS, and Linux.
    let mut win_vars = HashMap::new();
    win_vars.insert(
        "APPDATA".to_owned(),
        r"C:\Users\Alice\AppData\Roaming".to_owned(),
    );
    win_vars.insert(
        "LOCALAPPDATA".to_owned(),
        r"C:\Users\Alice\AppData\Local".to_owned(),
    );
    win_vars.insert("GOOSE_PATH_ROOT".to_owned(), "relative-ignored".to_owned());
    let win_env = ScanEnv {
        home: r"C:\Users\Alice".to_owned(),
        is_windows: true,
        is_macos: false,
        vars: win_vars,
    };
    assert_eq!(
        reader_locations("goose", &win_env, None, None, &[]),
        vec![r"C:\Users\Alice\AppData\Roaming\Block\goose\data\sessions\sessions.db"]
    );
    assert_eq!(
        reader_locations("devin", &win_env, None, None, &[]),
        vec![r"C:\Users\Alice\AppData\Roaming\devin\cli\sessions.db"]
    );
    assert_eq!(
        reader_locations("hermes", &win_env, None, None, &[]),
        vec![
            r"C:\Users\Alice\.hermes\state.db",
            r"C:\Users\Alice\AppData\Local\hermes\state.db",
        ]
    );

    let mut linux_vars = HashMap::new();
    linux_vars.insert("XDG_DATA_HOME".to_owned(), "/srv/xdg-data".to_owned());
    linux_vars.insert("HERMES_CONFIG_DIR".to_owned(), "/srv/hermes-cfg".to_owned());
    let linux_env = ScanEnv {
        home: "/home/alice".to_owned(),
        is_windows: false,
        is_macos: false,
        vars: linux_vars,
    };
    assert_eq!(
        reader_locations("goose", &linux_env, None, None, &[]),
        vec!["/srv/xdg-data/goose/sessions/sessions.db"]
    );
    assert_eq!(
        reader_locations("hermes", &linux_env, None, None, &[]),
        vec!["/srv/hermes-cfg/state.db"]
    );
    assert_eq!(
        reader_locations("antigravity", &linux_env, None, None, &[]),
        vec![
            "/home/alice/.gemini/antigravity-cli/conversations",
            "/home/alice/.gemini/antigravity/conversations",
        ]
    );

    // 3. Claude Desktop isolated session folder discovery on the current platform.
    let desktop_projects = if cfg!(target_os = "macos") {
        home.path()
            .join("Library")
            .join("Application Support")
            .join("Claude")
    } else if cfg!(windows) {
        home.path().join("AppData").join("Roaming").join("Claude")
    } else {
        home.path().join(".config").join("Claude")
    }
    .join("local-agent-mode-sessions")
    .join("org-1")
    .join("user-1")
    .join("local_abc")
    .join(".claude")
    .join("projects");
    fs::create_dir_all(&desktop_projects).unwrap();
    let claude_env = test_env(
        home.path(),
        &[
            (
                "APPDATA",
                home.path()
                    .join("AppData")
                    .join("Roaming")
                    .to_str()
                    .expect("utf8"),
            ),
            (
                "XDG_CONFIG_HOME",
                home.path().join(".config").to_str().expect("utf8"),
            ),
        ],
    );
    let claude_locs = reader_locations("claude-code", &claude_env, None, None, &[]);
    assert!(
        claude_locs
            .iter()
            .any(|p| p.contains("local_abc") && p.ends_with("projects")),
        "expected Claude Desktop isolated session dir in {claude_locs:?}"
    );
}

#[test]
fn corrupt_external_logs_report_errors_without_committing_cursors() {
    let profile = TempDir::new("corrupt-profile");
    let home = TempDir::new("corrupt-home");
    let now = 1_798_675_200_000i64;

    // 1. Corrupt DeepSeek .jsonl.zstd (invalid magic bytes).
    let dsh_dir = home
        .path()
        .join(".dsh")
        .join("sessions")
        .join("ws")
        .join("s-bad");
    fs::create_dir_all(&dsh_dir).unwrap();
    let bad_zstd = dsh_dir.join("session.v4.jsonl.zstd");
    fs::write(&bad_zstd, b"not-a-zstd-frame").unwrap();

    // 2. Corrupt Gemini JSON session.
    let gem_chats = home
        .path()
        .join(".gemini")
        .join("tmp")
        .join("proj")
        .join("chats");
    fs::create_dir_all(&gem_chats).unwrap();
    let bad_gem = gem_chats.join("session-bad.json");
    fs::write(&bad_gem, "{broken-json").unwrap();

    // 3. Corrupt Mistral Vibe meta.json.
    let vibe_sess = home
        .path()
        .join(".vibe")
        .join("logs")
        .join("session")
        .join("unified")
        .join("v-bad");
    fs::create_dir_all(&vibe_sess).unwrap();
    let bad_vibe = vibe_sess.join("meta.json");
    fs::write(&bad_vibe, "{broken-meta").unwrap();

    let env = test_env(home.path(), &[]);
    let parsed =
        parse_settings(&json!({ "version": 1, "usage": { "fromComputer": true } })).unwrap();
    let report = sync_local_logs_with(profile.path(), &parsed, &env, now).unwrap();
    assert!(report.has_log_error);

    let cursors = load_cursors(profile.path());
    assert!(!cursors.contains_key(bad_zstd.to_str().unwrap()));
    assert!(!cursors.contains_key(bad_gem.to_str().unwrap()));
    assert!(!cursors.contains_key(bad_vibe.to_str().unwrap()));

    // Explicit reimport on an agent with corrupt logs must fail closed (never report success).
    assert_eq!(
        reimport_local_agent_with(profile.path(), &parsed, "deepseek", &env, now + 5000),
        Err("request_failed")
    );
    assert_eq!(
        reimport_local_agent_with(profile.path(), &parsed, "gemini", &env, now + 5000),
        Err("request_failed")
    );
    assert_eq!(
        reimport_local_agent_with(profile.path(), &parsed, "mistral-vibe", &env, now + 5000),
        Err("request_failed")
    );
}
