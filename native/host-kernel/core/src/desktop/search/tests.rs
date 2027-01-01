use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::desktop::profile::ProfileLock;

use super::fold::{build_snippet, fold_bulk, fold_with_map, long_enough, query_words};
use super::redact::{message_anchor, redact_log_text_with_home, safe_line};
use super::session::{first_line, strip_legacy_bot_context, title_without_ahead};
use super::state::normalize_path_key;
use super::{Search, service};

fn create_threads_db(profile: &Path, with_zstd: bool) -> Connection {
    let state = profile.join("state");
    fs::create_dir_all(&state).unwrap();
    let db_path = state.join("threads.db");
    let conn = Connection::open(&db_path).unwrap();
    let extra_col = if with_zstd { ", json_zstd BLOB" } else { "" };
    conn.execute_batch(&format!(
        "PRAGMA user_version = 20;
         CREATE TABLE threads (
           session_id     TEXT PRIMARY KEY,
           agent_id       TEXT NOT NULL,
           acp_session_id TEXT NOT NULL,
           session_json   TEXT NOT NULL,
           next_pos       INTEGER NOT NULL,
           updated_at     INTEGER NOT NULL
         ) STRICT;
         CREATE TABLE entries (
           session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
           pos        INTEGER NOT NULL,
           turn       INTEGER NOT NULL,
           entry_id   TEXT NOT NULL,
           kind       TEXT NOT NULL,
           json       TEXT NOT NULL{extra_col},
           PRIMARY KEY (session_id, pos)
         ) STRICT, WITHOUT ROWID;
         CREATE TABLE outline_titles (
           session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
           pos        INTEGER NOT NULL,
           title      TEXT NOT NULL,
           PRIMARY KEY (session_id, pos)
         ) STRICT, WITHOUT ROWID;
         CREATE TABLE workflow_tasks (
           task_id      TEXT PRIMARY KEY,
           project_path TEXT NOT NULL,
           status       TEXT NOT NULL,
           updated_at   INTEGER NOT NULL,
           json         TEXT NOT NULL
         ) STRICT, WITHOUT ROWID;"
    ))
    .unwrap();
    conn
}

fn create_search_db(profile: &Path, with_fts: bool) -> Connection {
    let state = profile.join("state");
    fs::create_dir_all(&state).unwrap();
    let db_path = state.join("search-5.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
         CREATE TABLE source (session_id TEXT PRIMARY KEY, updated_at INTEGER NOT NULL) STRICT, WITHOUT ROWID;
         CREATE TABLE message (
           id         INTEGER PRIMARY KEY,
           session_id TEXT NOT NULL,
           pos        INTEGER NOT NULL,
           entry_id   TEXT NOT NULL,
           role       TEXT NOT NULL,
           global     INTEGER NOT NULL,
           text       TEXT NOT NULL,
           folded     TEXT NOT NULL
         ) STRICT;
         CREATE UNIQUE INDEX message_by_pos ON message (session_id, pos);",
    )
    .unwrap();
    if with_fts {
        conn.execute_batch(
            "CREATE VIRTUAL TABLE message_fts USING fts5(
               folded, content = 'message', content_rowid = 'id', tokenize = 'trigram');
             CREATE TRIGGER message_ai AFTER INSERT ON message WHEN new.global = 1 BEGIN
               INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded);
             END;",
        )
        .unwrap();
    }
    conn.execute("INSERT INTO meta (key, value) VALUES ('format', '5')", [])
        .unwrap();
    conn.execute(
        "INSERT INTO meta (key, value) VALUES ('fts', ?1)",
        [if with_fts { "1" } else { "0" }],
    )
    .unwrap();
    conn
}

fn insert_search_msg(
    conn: &Connection,
    session_id: &str,
    pos: i64,
    entry_id: &str,
    role: &str,
    global: bool,
    text: &str,
) {
    let folded = fold_bulk(text, true);
    let stored_text = if global { text } else { "" };
    conn.execute(
        "INSERT INTO message (session_id, pos, entry_id, role, global, text, folded) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            session_id,
            pos,
            entry_id,
            role,
            if global { 1i64 } else { 0i64 },
            stored_text,
            folded
        ],
    )
    .unwrap();
}

fn write_json(profile: &Path, rel: &[&str], value: &Value) {
    let mut path = profile.to_path_buf();
    for seg in rel {
        path.push(seg);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

fn ktgz_encode(raw: &str) -> String {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw.as_bytes()).unwrap();
    let gz = enc.finish().unwrap();
    format!("KTGZ:{}", STANDARD.encode(gz))
}

fn zstd_encode(raw: &str) -> Vec<u8> {
    zstd::stream::encode_all(raw.as_bytes(), 1).unwrap()
}

fn valid_agent_entry(id: &str, markdown: &str) -> Value {
    json!({
        "kind": "agent",
        "id": id,
        "markdown": markdown,
        "attachments": [],
        "streaming": false,
    })
}

fn valid_user_entry(id: &str, text: &str) -> Value {
    json!({
        "kind": "user",
        "id": id,
        "content": [{ "type": "text", "text": text }],
    })
}

fn session_json_record(id: &str, agent_id: &str, extra: Value) -> Value {
    let mut base = json!({
        "id": id,
        "agentId": agent_id,
        "acpSessionId": format!("acp-{id}"),
        "projectPath": "/workspace/demo",
        "origin": "user",
        "parentId": null,
        "createdAt": 1700000000000u64,
        "updatedAt": 1700000001000u64,
        "title": null,
    });
    if let (Some(dst), Some(src)) = (base.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    base
}

fn listed(ids: &[&str]) -> Vec<(String, String)> {
    ids.iter()
        .enumerate()
        .map(|(i, id)| ((*id).to_owned(), format!("handle-opaque-{i}")))
        .collect()
}

// ---------------------------------------------------------------------------
// Request validation tests
// ---------------------------------------------------------------------------

#[test]
fn request_validation_matches_preview_error_codes() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    for invalid in [
        json!(null),
        json!([]),
        json!({"action": "search", "query": 42}),
        json!({"action": "search", "query": ""}),
        json!({"action": "search", "query": " "}),
        json!({"action": "search", "query": " 工 "}),
        json!({"action": "search", "query": "🌍"}),
        json!({"action": "search", "query": "a\u{0301}"}),
        json!({"action": "search", "query": "ab\ncd"}),
        json!({"action": "search", "query": "ab\0"}),
        json!({"action": "search", "query": "saved", "includeArchived": "yes"}),
        json!({"action": "resources"}),
        json!({"action": "resources", "kinds": []}),
        json!({"action": "resources", "kinds": ["bots"]}),
        json!({"action": "resources", "kinds": ["tasks", "tasks"]}),
        json!({"action": "sessionFind", "query": ""}),
        json!({"action": "sessionFind", "query": "a"}),
        json!({"action": "sessionFind", "query": "ab\ncd"}),
    ] {
        assert_eq!(
            service(profile, &invalid, None, &[]),
            Err("invalid_request"),
            "expected invalid_request for {invalid}"
        );
    }

    for unexpected in [
        json!({"action": "search", "query": "saved", "sessionId": "s1"}),
        json!({"action": "search", "query": "saved", "limit": 500}),
        json!({"action": "resources", "kinds": ["tasks"], "extra": true}),
        json!({"action": "sessionFind", "query": "hello", "sessionId": "s1"}),
        json!({"action": "sessionOutline", "generate": true}),
    ] {
        assert_eq!(
            service(profile, &unexpected, None, &[]),
            Err("unexpected_field"),
            "expected unexpected_field for {unexpected}"
        );
    }

    for unsupported in [
        json!({}),
        json!({"action": "sessions.search", "query": "saved"}),
        json!({"action": "outlineTitles"}),
    ] {
        assert_eq!(
            service(profile, &unsupported, None, &[]),
            Err("unsupported_op"),
            "expected unsupported_op for {unsupported}"
        );
    }

    let too_long = format!("{}a", "🌍".repeat(100));
    assert_eq!(
        service(
            profile,
            &json!({"action": "search", "query": too_long}),
            None,
            &[]
        ),
        Err("text_too_long")
    );
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": too_long}),
            Some("s1"),
            &listed(&["s1"])
        ),
        Err("text_too_long")
    );

    // Stateless includeArchived: true is restricted because stateful archive grants are required.
    assert_eq!(
        service(
            profile,
            &json!({"action": "search", "query": "saved", "includeArchived": true}),
            None,
            &[]
        ),
        Err("operation_restricted")
    );
}

// ---------------------------------------------------------------------------
// Unicode folding, snippet, and redaction tests
// ---------------------------------------------------------------------------

#[test]
fn unicode_folding_and_snippets_match_js_semantics() {
    assert_eq!(fold_bulk("Fix the CAFÉ menu", true), "fix the cafe menu");
    assert_eq!(fold_bulk("Cafe\u{0301} menu", true), "cafe menu");
    assert_eq!(fold_bulk("a ≠ b", true), "a = b");
    // Both uppercase and lowercase Greek final sigma fold to medial sigma U+03C3.
    assert_eq!(fold_bulk("ΣΟΦΟΣ", true), "σοφοσ");
    assert_eq!(fold_bulk("σοφός", true), "σοφοσ");
    // Hangul syllables stay composed, and decomposed Jamo composes.
    assert_eq!(fold_bulk("\u{1112}\u{1161}\u{11AB}", true), "한");
    assert_eq!(query_words("  保存 历史  "), vec!["保存", "历史"]);
    assert!(long_enough(&query_words("保存")));
    assert!(!long_enough(&query_words("工")));
    assert!(!long_enough(&query_words("a\u{0301}")));

    let (folded, from) = fold_with_map("🦊Cafe\u{0301}!", true);
    assert_eq!(folded, "🦊cafe!");
    assert_eq!(from, vec![0, 0, 2, 3, 4, 5, 7, 8]);

    let emoji = format!("a{}needle{}z", "🦊".repeat(15), "🦊".repeat(90));
    let snip = build_snippet(&emoji, &fold_bulk(&emoji, true), "needle", true);
    assert!(snip.starts_with('…'));
    assert!(snip.ends_with('…'));
    assert!(snip.contains("needle"));

    // UTF-16 safe clipping never splits astral emoji.
    let long_emoji = "🌍".repeat(150);
    assert_eq!(safe_line(&long_emoji, 200), format!("{}…", "🌍".repeat(99)));
}

#[test]
fn redaction_masks_secrets_headers_paths_and_bidi() {
    let r = |s: &str| redact_log_text_with_home(s, Some("C:\\Users\\Alice"), true);
    assert_eq!(r("token=fake-private-value"), "token=<redacted>");
    assert_eq!(r("Bearer eyJhbGciOiJIUzI1NiJ9"), "Bearer <redacted>");
    assert_eq!(
        r("Authorization: Bearer secret123456"),
        "Authorization: Bearer <redacted>"
    );
    assert_eq!(
        r("Set-Cookie: sid=abc123; Path=/; HttpOnly"),
        "Set-Cookie: <redacted>"
    );
    assert_eq!(
        r("key sk-1234567890abcdef1234 and ghp_12345678901234567890 and AKIAIOSFODNN7EXAMPLE"),
        "key <redacted> and <redacted> and <redacted>"
    );
    assert_eq!(
        r("https://user:supersecret@example.com/repo"),
        "https://user:<redacted>@example.com/repo"
    );
    assert_eq!(
        r("-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----"),
        "<redacted>"
    );
    // Non-secret key suffixes remain intact while home folder is shortened to `~`.
    assert_eq!(
        r("sshKeyPath=C:\\Users\\Alice\\.ssh\\id_ed25519"),
        "sshKeyPath=~\\.ssh\\id_ed25519"
    );
    // Whole-segment check: C:\Users\Alice2 must NOT be replaced.
    assert_eq!(
        r("C:\\Users\\Alice2\\doc.txt and C:/Users/alice/doc.txt"),
        "C:\\Users\\Alice2\\doc.txt and ~/doc.txt"
    );
    // Numeric passcode is masked; ordinary token count stays plain.
    assert_eq!(r(r#"{"passcode":482910}"#), r#"{"passcode":"<redacted>"}"#);
    assert_eq!(r(r#"{"inputTokens":1234}"#), r#"{"inputTokens":1234}"#);
    // Bounded auth / session / pass keys vs lookalikes (including non-ASCII prefix).
    assert_eq!(r("x-auth=mysecretval"), "x-auth=<redacted>");
    assert_eq!(r("中文auth=mysecretval"), "中文auth=<redacted>");
    assert_eq!(r("sessionId=abc-123"), "sessionId=abc-123");
    assert_eq!(r("codex session: ENOENT"), "codex session: ENOENT");
    // Unix percent-encoded home path: hex case-insensitive, path segment case-sensitive.
    assert_eq!(
        redact_log_text_with_home(
            "%2fUsers%2FAnn%2fdoc and %2fUsers%2Fann%2fdoc",
            Some("/Users/Ann"),
            false
        ),
        "~%2fdoc and %2fUsers%2Fann%2fdoc"
    );
    // Bidi overrides and control characters are scrubbed to single spaces.
    assert_eq!(safe_line("one\u{202e} \t\n two", 200), "one two");
}

// ---------------------------------------------------------------------------
// Global search tests
// ---------------------------------------------------------------------------

#[test]
fn global_search_fts_non_ascii_redaction_archival_and_limits() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "projects.json"],
        &json!({
            "version": 1,
            "projects": [
                { "path": "/workspace/demo", "name": "Demo", "addedAt": 1, "lastOpenedAt": 1 },
                { "path": "/workspace/old", "name": "Old", "addedAt": 1, "lastOpenedAt": 1, "archivedAt": 100 }
            ]
        }),
    );
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("unopened", "claude-code", json!({})),
                session_json_record("current", "codex", json!({})),
                session_json_record("archived-self", "codex", json!({ "archivedAt": 500 })),
                session_json_record("archived-child", "codex", json!({ "parentId": "archived-self" })),
                session_json_record("archived-proj", "codex", json!({ "projectPath": "/workspace/old" })),
                session_json_record("sub-1", "codex", json!({ "origin": "subagent", "parentId": "current" })),
                session_json_record("bot-priv", "codex", json!({ "origin": "bot_work", "bot": { "botId": "b1", "visibility": "bot_private" } })),
                session_json_record("bot-proj", "codex", json!({ "origin": "bot_work", "bot": { "botId": "b1", "visibility": "project" } })),
                session_json_record("other-unlisted", "codex", json!({})),
            ]
        }),
    );

    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, true);
    for (sid, updated_at) in [
        ("unopened", 300i64),
        ("current", 200),
        ("archived-self", 400),
        ("archived-child", 410),
        ("archived-proj", 420),
        ("sub-1", 430),
        ("bot-priv", 440),
        ("bot-proj", 150),
        ("other-unlisted", 450),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 2, ?4)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), updated_at],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, updated_at],
        )
        .unwrap();
    }

    insert_search_msg(
        &sdb,
        "unopened",
        1,
        "entry-1",
        "agent",
        true,
        "  保存\n\t历史  token=fake-private-value  ",
    );
    insert_search_msg(
        &sdb,
        "unopened",
        2,
        "entry-2",
        "user",
        true,
        "保存 历史 第二次",
    );
    // In-session-only row (global=0) must NOT appear in global search.
    insert_search_msg(
        &sdb,
        "current",
        0,
        "tool-0",
        "agent",
        false,
        "保存 历史 tool",
    );
    insert_search_msg(
        &sdb,
        "current",
        1,
        "entry-c",
        "user",
        true,
        "Café 保存 历史",
    );
    insert_search_msg(&sdb, "archived-self", 1, "e-as", "user", true, "保存 历史");
    insert_search_msg(&sdb, "archived-child", 1, "e-ac", "user", true, "保存 历史");
    insert_search_msg(&sdb, "archived-proj", 1, "e-ap", "user", true, "保存 历史");
    insert_search_msg(&sdb, "sub-1", 1, "e-sub", "user", true, "保存 历史");
    insert_search_msg(&sdb, "bot-priv", 1, "e-bp", "user", true, "保存 历史");
    insert_search_msg(
        &sdb,
        "bot-proj",
        1,
        "e-bproj",
        "agent",
        true,
        "保存 历史 from bot",
    );
    insert_search_msg(&sdb, "other-unlisted", 1, "e-ou", "user", true, "保存 历史");
    drop(tdb);
    drop(sdb);

    let catalog_sessions = listed(&[
        "unopened",
        "current",
        "archived-self",
        "archived-child",
        "archived-proj",
        "sub-1",
        "bot-priv",
        "bot-proj",
    ]);

    let res = service(
        profile,
        &json!({"action": "search", "query": "  保存 历史  "}),
        None,
        &catalog_sessions,
    )
    .unwrap();
    assert_eq!(res["indexing"], json!(false));
    assert_eq!(res["limited"], json!(false));
    let hits = res["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 3);
    // Ordered by source.updated_at DESC: unopened (300), current (200), bot-proj (150).
    assert_eq!(hits[0]["sessionId"], "unopened");
    assert_eq!(hits[0]["anchor"], message_anchor("unopened", "entry-2"));
    assert_eq!(hits[0]["matches"], json!(2));
    assert_eq!(hits[1]["sessionId"], "current");
    assert_eq!(hits[1]["anchor"], message_anchor("current", "entry-c"));
    assert_eq!(hits[1]["matches"], json!(1));
    assert_eq!(hits[2]["sessionId"], "bot-proj");

    // Accent-insensitive FTS5 trigram query ("cafe" matches "Café") + redaction check.
    let res_cafe = service(
        profile,
        &json!({"action": "search", "query": "cafe"}),
        None,
        &catalog_sessions,
    )
    .unwrap();
    let cafe_hits = res_cafe["hits"].as_array().unwrap();
    assert_eq!(cafe_hits.len(), 1);
    assert_eq!(cafe_hits[0]["sessionId"], "current");

    // Redaction check on the snippet containing token=...
    let res_token = service(
        profile,
        &json!({"action": "search", "query": "fake-private-value"}),
        None,
        &catalog_sessions,
    )
    .unwrap();
    assert_eq!(
        res_token["hits"][0]["snippet"],
        "保存 历史 token=<redacted>"
    );

    // Ensure read-only access did not create WAL/SHM sidecar files on checkpointed DBs.
    assert!(!profile.join("state/search-5.db-wal").exists());
    assert!(!profile.join("state/search-5.db-shm").exists());
    assert!(!profile.join("state/threads.db-wal").exists());
}

#[test]
fn global_search_caps_at_50_hits_and_uses_delta_fallback_when_building_or_stale() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    let mut session_records = Vec::new();
    let mut ids = Vec::new();
    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, false); // Also exercises non-FTS instr fallback.

    for i in 0..60 {
        let sid = format!("saved-{i}");
        session_records.push(session_json_record(&sid, "codex", json!({})));
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), 1000 + i],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, 1000 + i],
        )
        .unwrap();
        insert_search_msg(&sdb, &sid, 0, "e0", "agent", true, &"🌍".repeat(150));
        ids.push((sid, format!("handle-{i}")));
    }
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({ "version": 1, "sessions": session_records }),
    );
    drop(tdb);
    drop(sdb);

    let res = service(
        profile,
        &json!({"action": "search", "query": "🌍".repeat(100)}),
        None,
        &ids,
    )
    .unwrap();
    assert_eq!(res["limited"], json!(true));
    assert_eq!(res["indexing"], json!(false));
    let hits = res["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 50);
    assert_eq!(hits[0]["sessionId"], "saved-59");
    // build_snippet slices SNIPPET_SPAN_UNITS (160 UTF-16 units = 80 astral emojis) + ellipsis.
    assert_eq!(hits[0]["snippet"], format!("{}…", "🌍".repeat(80)));

    // Index marked as building while all session marks match -> still returns complete exact hits.
    {
        let sdb = Connection::open(profile.join("state/search-5.db")).unwrap();
        sdb.execute(
            "INSERT INTO meta (key, value) VALUES ('build_done', '10')",
            [],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO meta (key, value) VALUES ('build_total', '60')",
            [],
        )
        .unwrap();
    }
    let while_building = service(
        profile,
        &json!({"action": "search", "query": "🌍🌍"}),
        None,
        &ids,
    )
    .unwrap();
    assert_eq!(while_building["limited"], json!(true));
    assert_eq!(while_building["indexing"], json!(false));
    assert_eq!(while_building["hits"].as_array().unwrap().len(), 50);
    assert_eq!(while_building["hits"][0]["sessionId"], "saved-59");

    // Make `saved-0` stale and update it in `threads.db` with newer `updated_at` and new content:
    // delta fallback scans only `saved-0` and merges it ahead of the 59 fresh indexed sessions.
    {
        let sdb = Connection::open(profile.join("state/search-5.db")).unwrap();
        sdb.execute(
            "DELETE FROM meta WHERE key IN ('build_done', 'build_total')",
            [],
        )
        .unwrap();
        sdb.execute(
            "UPDATE source SET updated_at = 1 WHERE session_id = 'saved-0'",
            [],
        )
        .unwrap();
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        tdb.execute(
            "UPDATE threads SET updated_at = 2500 WHERE session_id = 'saved-0'",
            [],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES ('saved-0', 0, 0, 'fresh-e0', 'agent', ?1)",
            [valid_agent_entry("fresh-e0", "🌍🌍 updated delta reply").to_string()],
        )
        .unwrap();
    }
    let after_delta = service(
        profile,
        &json!({"action": "search", "query": "🌍🌍"}),
        None,
        &ids,
    )
    .unwrap();
    assert_eq!(after_delta["limited"], json!(true));
    assert_eq!(after_delta["indexing"], json!(false));
    let delta_hits = after_delta["hits"].as_array().unwrap();
    assert_eq!(delta_hits.len(), 50);
    assert_eq!(delta_hits[0]["sessionId"], "saved-0");
    assert_eq!(
        delta_hits[0]["anchor"],
        message_anchor("saved-0", "fresh-e0")
    );
    assert_eq!(delta_hits[0]["snippet"], "🌍🌍 updated delta reply");
    assert_eq!(delta_hits[1]["sessionId"], "saved-59");

    // If stale `saved-0` no longer matches in `threads.db`, stale rows in `search-5.db` are ignored.
    {
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        tdb.execute(
            "UPDATE entries SET json = ?1 WHERE session_id = 'saved-0' AND pos = 0",
            [valid_agent_entry("fresh-e0", "edited away completely").to_string()],
        )
        .unwrap();
    }
    let after_removal = service(
        profile,
        &json!({"action": "search", "query": "🌍🌍"}),
        None,
        &ids,
    )
    .unwrap();
    let removal_hits = after_removal["hits"].as_array().unwrap();
    assert_eq!(removal_hits.len(), 50);
    assert_eq!(removal_hits[0]["sessionId"], "saved-59");
    assert!(!removal_hits.iter().any(|h| h["sessionId"] == "saved-0"));
}

// ---------------------------------------------------------------------------
// Session find tests
// ---------------------------------------------------------------------------

#[test]
fn session_find_enforces_binding_permissions_counts_and_cap() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("sess-live", "claude-code", json!({})),
                session_json_record("sess-archived", "claude-code", json!({ "archivedAt": 1700000000000u64 })),
                session_json_record("sess-fake", "fake-agent", json!({})),
                session_json_record("sess-subagent", "codex", json!({ "origin": "subagent", "parentId": "sess-live" })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, true);
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('sess-live', 'claude-code', 'acp-sess-live', '{\"id\":\"sess-live\"}', 505, 9000)",
        [],
    )
    .unwrap();
    sdb.execute(
        "INSERT INTO source (session_id, updated_at) VALUES ('sess-live', 9000)",
        [],
    )
    .unwrap();
    // Includes both global=1 and global=0 (tool/thought) messages; sessionFind searches both!
    insert_search_msg(
        &sdb,
        "sess-live",
        1,
        "u-1",
        "user",
        true,
        "Alpha beta and alpha-beta",
    );
    insert_search_msg(
        &sdb,
        "sess-live",
        2,
        "tool-2",
        "agent",
        false,
        "Tool output with ALPHA and BETA",
    );
    drop(tdb);
    drop(sdb);

    let all_listed = listed(&["sess-live", "sess-archived", "sess-fake", "sess-subagent"]);

    // Binding / permission checks.
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": "alpha"}),
            None,
            &all_listed
        ),
        Err("session_not_started")
    );
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": "alpha"}),
            Some("sess-unlisted"),
            &all_listed
        ),
        Err("session_closed")
    );
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": "alpha"}),
            Some("sess-archived"),
            &all_listed
        ),
        Err("session_closed")
    );
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": "alpha"}),
            Some("sess-fake"),
            &all_listed
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": "alpha"}),
            Some("sess-subagent"),
            &all_listed
        ),
        Err("operation_restricted")
    );

    // Valid sessionFind returns oldest-first anchors with merged occurrence counts.
    let res = service(
        profile,
        &json!({"action": "sessionFind", "query": "  alpha beta  "}),
        Some("sess-live"),
        &all_listed,
    )
    .unwrap();
    assert_eq!(
        res,
        json!({
            "action": "sessionFind",
            "matches": [
                { "anchor": message_anchor("sess-live", "u-1"), "role": "user", "occurrences": 4 },
                { "anchor": message_anchor("sess-live", "tool-2"), "role": "agent", "occurrences": 2 },
            ],
            "capped": false,
            "indexing": false,
        })
    );

    // Populate > 500 matches and verify newest 500 are returned oldest-first with capped: true.
    {
        let sdb = Connection::open(profile.join("state/search-5.db")).unwrap();
        for pos in 10..520i64 {
            insert_search_msg(
                &sdb,
                "sess-live",
                pos,
                &format!("e-{pos}"),
                "agent",
                true,
                "needle match",
            );
        }
    }
    let capped = service(
        profile,
        &json!({"action": "sessionFind", "query": "needle"}),
        Some("sess-live"),
        &all_listed,
    )
    .unwrap();
    assert_eq!(capped["capped"], json!(true));
    assert_eq!(capped["indexing"], json!(false));
    let matches = capped["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 500);
    // Newest 500 of 10..520 are 20..520, returned oldest-first.
    assert_eq!(matches[0]["anchor"], message_anchor("sess-live", "e-20"));
    assert_eq!(matches[499]["anchor"], message_anchor("sess-live", "e-519"));
}

// ---------------------------------------------------------------------------
// Session outline tests
// ---------------------------------------------------------------------------

#[test]
fn session_outline_decodes_ktgz_filters_preambles_redacts_and_truncates() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    assert_eq!(
        strip_legacy_bot_context("<kettu-bot-context>ctx</kettu-bot-context>\n\nReal prompt"),
        "Real prompt"
    );
    assert_eq!(
        title_without_ahead("<kettu-guide>hi</kettu-guide>\nActual title"),
        "Actual title"
    );
    assert_eq!(
        title_without_ahead("<kettu-guide>truncated without close"),
        ""
    );
    assert_eq!(
        title_without_ahead("<kettu-bot-routine bot=\"x\">meta</kettu-bot-routine> Daily run"),
        "Daily run"
    );
    assert_eq!(first_line("\n\n  Hello world  \nSecond"), "Hello world");

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("sess-outline", "claude-code", json!({})),
                session_json_record("sess-zstd", "claude-code", json!({})),
            ]
        }),
    );

    let tdb = create_threads_db(profile, true);
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('sess-outline', 'claude-code', 'acp-sess-outline', '{\"id\":\"sess-outline\"}', 10, 5000)",
        [],
    )
    .unwrap();

    // Entry 0: plain multiline prompt with legacy bot context, secret, bidi, title, and timestamp.
    let e0 = json!({
        "kind": "user",
        "id": "u-1",
        "content": [{
            "type": "text",
            "text": "<kettu-bot-context>hidden</kettu-bot-context>\nFirst line token=secret-1\nmore detail \u{202e} end"
        }],
        "at": 1700000000000u64,
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-outline', 0, 0, 'u-1', 'user', ?1, NULL)",
        [&e0],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO outline_titles (session_id, pos, title) \
         VALUES ('sess-outline', 0, '<kettu-memory>m</kettu-memory> Stored summary token=secret-2')",
        [],
    )
    .unwrap();

    // Entry 1: KTGZ-compressed single-line prompt (body equals text -> omitted).
    let e1 = json!({
        "kind": "user",
        "id": "u-2",
        "content": [{ "type": "text", "text": "Second prompt" }],
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-outline', 1, 1, 'u-2', 'user', ?1, NULL)",
        [ktgz_encode(&e1)],
    )
    .unwrap();

    // Entry 2: internal kettu / from / approval entries must be skipped.
    let e2 = json!({
        "kind": "user",
        "id": "u-internal",
        "kettu": true,
        "content": [{ "type": "text", "text": "Internal system prompt" }],
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-outline', 2, 2, 'u-internal', 'user', ?1, NULL)",
        [&e2],
    )
    .unwrap();

    // Entry 3: attachment ref fallback when no text part exists.
    let e3 = json!({
        "kind": "user",
        "id": "u-ref",
        "content": [{ "type": "ref", "ref": { "kind": "attachment", "attachment": { "name": "spec.pdf" } } }],
        "at": -5,
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-outline', 3, 3, 'u-ref', 'user', ?1, NULL)",
        [&e3],
    )
    .unwrap();

    // Entry 4: valid zstd-compressed user prompt decodes natively via `entries::read_column`.
    let e4 = json!({
        "kind": "user",
        "id": "u-zstd-ok",
        "content": [{ "type": "text", "text": "Compressed zstd prompt" }],
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-outline', 4, 4, 'u-zstd-ok', 'user', '', ?1)",
        [zstd_encode(&e4)],
    )
    .unwrap();

    // Session with corrupt/truncated zstd-compressed row must fail closed with request_failed.
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('sess-zstd', 'claude-code', 'acp-sess-zstd', '{\"id\":\"sess-zstd\"}', 1, 5000)",
        [],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-zstd', 0, 0, 'u-z', 'user', '', X'28B52FFD')",
        [],
    )
    .unwrap();
    drop(tdb);

    let sessions_list = listed(&["sess-outline", "sess-zstd"]);
    let res = service(
        profile,
        &json!({"action": "sessionOutline"}),
        Some("sess-outline"),
        &sessions_list,
    )
    .unwrap();
    assert_eq!(
        res,
        json!({
            "action": "sessionOutline",
            "entries": [
                {
                    "anchor": message_anchor("sess-outline", "u-1"),
                    "text": "First line token=<redacted>",
                    "title": "Stored summary token=<redacted>",
                    "body": "First line token=<redacted> more detail end",
                    "at": 1700000000000u64,
                },
                {
                    "anchor": message_anchor("sess-outline", "u-2"),
                    "text": "Second prompt",
                    "title": null,
                },
                {
                    "anchor": message_anchor("sess-outline", "u-ref"),
                    "text": "spec.pdf",
                    "title": null,
                },
                {
                    "anchor": message_anchor("sess-outline", "u-zstd-ok"),
                    "text": "Compressed zstd prompt",
                    "title": null,
                },
            ],
            "truncated": false,
        })
    );

    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionOutline"}),
            Some("sess-zstd"),
            &sessions_list
        ),
        Err("request_failed")
    );

    // > 1000 entries truncates cleanly with truncated: true.
    {
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        for pos in 10..1020i64 {
            let body = json!({
                "kind": "user",
                "id": format!("u-{pos}"),
                "content": [{ "type": "text", "text": format!("Turn {pos}") }],
            })
            .to_string();
            tdb.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
                 VALUES ('sess-outline', ?1, ?1, ?2, 'user', ?3, NULL)",
                params![pos, format!("u-{pos}"), body],
            )
            .unwrap();
        }
    }
    let capped = service(
        profile,
        &json!({"action": "sessionOutline"}),
        Some("sess-outline"),
        &sessions_list,
    )
    .unwrap();
    assert_eq!(capped["truncated"], json!(true));
    assert_eq!(capped["entries"].as_array().unwrap().len(), 1000);
}

// ---------------------------------------------------------------------------
// Resources (tasks & workflows) tests
// ---------------------------------------------------------------------------

#[test]
fn resources_projects_tasks_and_handles_empty_vs_present_workflows() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    let tdb = create_threads_db(profile, false);
    let task_alpha = json!({
        "id": "t-0123456789ab",
        "projectPath": "C:\\Users\\secret\\workspace\\Orbit",
        "title": "Ship release token=sk-live-secret12345678",
        "workflowId": "ship-release",
        "workflowName": "Ship Release",
        "status": "running",
        "rounds": [
            {
                "id": "r1",
                "stepId": "s1",
                "state": "working",
                "by": { "agentId": "codex" },
                "asking": true,
                "sessionId": "sess-1"
            }
        ],
        "waiting": [],
        "lanes": [
            { "id": "main", "worktree": { "branch": "feat/release" } }
        ],
        "ending": null,
        "pinnedAt": 1000,
        "archivedAt": null,
        "updatedAt": 1766010300000u64,
    });
    let task_archived = json!({
        "id": "t-0123456789ac",
        "projectPath": "/tmp/Orbit",
        "title": "Archived task",
        "workflowName": "Ship",
        "status": "done",
        "rounds": [],
        "waiting": [],
        "lanes": [{ "id": "main", "worktree": null }],
        "ending": null,
        "pinnedAt": null,
        "archivedAt": 1766000000000u64,
        "updatedAt": 1766010000000u64,
    });
    let task_fake = json!({
        "id": "t-0123456789ad",
        "projectPath": "/tmp/Orbit",
        "title": "Fake agent task",
        "workflowName": "Ship",
        "status": "running",
        "rounds": [{ "id": "r1", "stepId": "s1", "state": "working", "by": { "agentId": "fake~1" } }],
        "waiting": [],
        "lanes": [{ "id": "main", "worktree": null }],
        "ending": null,
        "pinnedAt": null,
        "archivedAt": null,
        "updatedAt": 1766010100000u64,
    });
    let task_stuck = json!({
        "id": "t-0123456789ae",
        "projectPath": "/tmp/Orbit",
        "title": "",
        "workflowName": "Fallback Name",
        "status": "running",
        "rounds": [{ "id": "r1", "stepId": "s1", "state": "stuck", "stuck": { "reason": "no_report", "detail": null }, "by": { "agentId": "claude-code" } }],
        "waiting": [],
        "lanes": [{ "id": "main", "worktree": null }],
        "ending": null,
        "pinnedAt": null,
        "archivedAt": null,
        "updatedAt": 1766010200000u64,
    });

    for (id, val, updated) in [
        ("t-0123456789ab", &task_alpha, 1766010300000i64),
        ("t-0123456789ac", &task_archived, 1766010000000i64),
        ("t-0123456789ad", &task_fake, 1766010100000i64),
        ("t-0123456789ae", &task_stuck, 1766010200000i64),
    ] {
        tdb.execute(
            "INSERT INTO workflow_tasks (task_id, project_path, status, updated_at, json) \
             VALUES (?1, '/p', 'running', ?2, ?3)",
            params![id, updated, val.to_string()],
        )
        .unwrap();
    }
    // Corrupt JSON row is ignored just like ThreadDb::taskAll.
    tdb.execute(
        "INSERT INTO workflow_tasks (task_id, project_path, status, updated_at, json) \
         VALUES ('t-corrupt00000', '/p', 'done', 1, '{not json')",
        [],
    )
    .unwrap();
    drop(tdb);

    // Both tasks and empty workflows succeed locally.
    let res = service(
        profile,
        &json!({"action": "resources", "kinds": ["tasks", "workflows"]}),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(
        res,
        json!({
            "action": "resources",
            "tasks": {
                "items": [
                    {
                        "id": "t-0123456789ab",
                        "title": "Ship release token=<redacted>",
                        "workflowName": "Ship Release",
                        "projectName": "Orbit",
                        "branch": "feat/release",
                        "status": "running",
                        "running": true,
                        "needsYou": true,
                        "error": false,
                        "pinned": true,
                        "updatedAt": 1766010300000u64,
                    },
                    {
                        "id": "t-0123456789ae",
                        "title": "Fallback Name",
                        "workflowName": "Fallback Name",
                        "projectName": "Orbit",
                        "branch": null,
                        "status": "running",
                        "running": false,
                        "needsYou": true,
                        "error": true,
                        "pinned": false,
                        "updatedAt": 1766010200000u64,
                    },
                ],
                "truncated": false,
                "error": null,
            },
            "workflows": {
                "items": [],
                "truncated": false,
                "error": null,
            }
        })
    );

    // Single-kind request omits the other bucket.
    let only_tasks = service(
        profile,
        &json!({"action": "resources", "kinds": ["tasks"]}),
        None,
        &[],
    )
    .unwrap();
    assert!(only_tasks.get("workflows").is_none());
    assert_eq!(only_tasks["tasks"]["items"].as_array().unwrap().len(), 2);

    // Non-workflow helper files inside `workflows/` are ignored; real workflow YAML files are
    // parsed and projected natively alongside tasks.
    fs::create_dir_all(profile.join("workflows")).unwrap();
    fs::write(profile.join("workflows/README.md"), "# Workflows\n").unwrap();
    fs::write(profile.join("workflows/_draft.yaml"), "format: 2\n").unwrap();
    assert_eq!(
        service(
            profile,
            &json!({"action": "resources", "kinds": ["workflows"]}),
            None,
            &[]
        )
        .unwrap(),
        json!({
            "action": "resources",
            "workflows": { "items": [], "truncated": false, "error": null },
        })
    );
    fs::write(
        profile.join("workflows/deploy.yaml"),
        "format: 2\nname: Deploy\n",
    )
    .unwrap();
    let wf_only = service(
        profile,
        &json!({"action": "resources", "kinds": ["workflows"]}),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(
        wf_only,
        json!({
            "action": "resources",
            "workflows": {
                "items": [{
                    "id": "deploy",
                    "name": "deploy",
                    "description": null,
                    "stepCount": 0,
                    "approval": "pending",
                    "enabled": true,
                    "usable": false,
                    "addedAt": 0,
                }],
                "truncated": false,
                "error": null,
            },
        })
    );
    let both = service(
        profile,
        &json!({"action": "resources", "kinds": ["tasks", "workflows"]}),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(both["tasks"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(both["workflows"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(both["workflows"]["items"][0]["id"], "deploy");
    assert!(
        service(
            profile,
            &json!({"action": "resources", "kinds": ["tasks"]}),
            None,
            &[]
        )
        .is_ok()
    );
}

#[test]
fn resources_tasks_caps_at_200_and_invalid_profile_fails_closed() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    let tdb = create_threads_db(profile, false);
    for i in 0..205u64 {
        let id = format!("t-{i:012x}");
        let rec = json!({
            "id": id,
            "projectPath": "/tmp/Orbit",
            "title": format!("Task {i}"),
            "workflowName": "Ship",
            "status": "done",
            "rounds": [],
            "waiting": [],
            "lanes": [{ "id": "main", "worktree": null }],
            "ending": null,
            "pinnedAt": null,
            "archivedAt": null,
            "updatedAt": 1766010000000u64 + i,
        });
        tdb.execute(
            "INSERT INTO workflow_tasks (task_id, project_path, status, updated_at, json) \
             VALUES (?1, '/tmp/Orbit', 'done', ?2, ?3)",
            params![id, (1766010000000u64 + i) as i64, rec.to_string()],
        )
        .unwrap();
    }
    drop(tdb);

    let capped = service(
        profile,
        &json!({"action": "resources", "kinds": ["tasks"]}),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(capped["tasks"]["truncated"], json!(true));
    assert_eq!(capped["tasks"]["error"], Value::Null);
    assert_eq!(capped["tasks"]["items"].as_array().unwrap().len(), 200);
    assert_eq!(capped["tasks"]["items"][0]["id"], "t-0000000000cc");

    // ParentDir in profile path fails closed.
    let bad_profile = profile.join("..").join("escape");
    assert_eq!(
        service(
            &bad_profile,
            &json!({"action": "search", "query": "saved"}),
            None,
            &[]
        ),
        Err("operation_restricted")
    );

    // Nonexistent profile directory returns empty search/resources cleanly.
    let missing_profile = profile.join("does-not-exist");
    assert_eq!(
        service(
            &missing_profile,
            &json!({"action": "search", "query": "saved"}),
            None,
            &[]
        )
        .unwrap(),
        json!({"hits": [], "indexing": false, "limited": false})
    );
    assert_eq!(
        service(
            &missing_profile,
            &json!({"action": "resources", "kinds": ["tasks", "workflows"]}),
            None,
            &[]
        )
        .unwrap(),
        json!({
            "action": "resources",
            "tasks": { "items": [], "truncated": false, "error": null },
            "workflows": { "items": [], "truncated": false, "error": null },
        })
    );
}

// ---------------------------------------------------------------------------
// Archived search (`includeArchived: true`), ephemeral handles, and jumpability
// ---------------------------------------------------------------------------

fn assert_valid_gpui_archive_wire(archives: &Value) {
    let obj = archives.as_object().expect("archives object");
    assert_eq!(obj.len(), 3, "unexpected keys on archives: {obj:?}");
    let rev = obj["revision"].as_u64().expect("positive revision");
    assert!(rev > 0);
    assert!(obj["more"].is_boolean());
    let items = obj["items"].as_array().expect("items array");
    assert!(items.len() <= 150);
    let mut seen_keys = std::collections::HashSet::new();
    for item in items {
        let map = item.as_object().expect("archive item object");
        for k in map.keys() {
            assert!(
                matches!(
                    k.as_str(),
                    "key" | "title" | "projectName" | "agent" | "snippet" | "matches"
                ),
                "disallowed archive item field: {k}"
            );
        }
        let key = map["key"].as_u64().expect("u64 key");
        assert!(key > 0);
        assert!(seen_keys.insert(key), "duplicate archive key {key}");
        let agent = map["agent"].as_str().expect("agent string");
        assert!(!agent.is_empty() && agent != "fake-agent" && agent.len() <= 64);
        assert!(
            agent
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        );
        let title = map["title"].as_str().expect("title string");
        assert!(title.chars().count() <= 256 && !title.chars().any(char::is_control));
        let proj = map["projectName"].as_str().expect("projectName string");
        assert!(proj.chars().count() <= 256 && !proj.chars().any(char::is_control));
        match (map.get("snippet"), map.get("matches")) {
            (None, None) => {}
            (Some(s), Some(m)) => {
                let s = s.as_str().expect("snippet string");
                assert!(!s.trim().is_empty() && s.chars().count() <= 256);
                assert!(!s.chars().any(char::is_control));
                assert!(m.as_u64().unwrap_or(0) > 0);
            }
            other => panic!("mismatched snippet/matches pair: {other:?}"),
        }
    }
}

#[test]
fn include_archived_search_returns_ephemeral_keys_redacts_secrets_and_supports_read_only_jump() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let secret = "private-host-canary-98765";
    let project_path = "/secret-home/private-ancestor/OrbitDocs";

    write_json(
        profile,
        &["state", "projects.json"],
        &json!({
            "version": 1,
            "projects": [
                { "path": project_path, "name": "Orbit Docs", "addedAt": 1, "lastOpenedAt": 1 }
            ]
        }),
    );
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("normal", "codex", json!({
                    "projectPath": project_path,
                    "title": "Active thread",
                    "acpSessionId": secret,
                })),
                session_json_record("arch-root", "codex~work", json!({
                    "projectPath": project_path,
                    "title": "Deploy checklist",
                    "archivedAt": 5000,
                    "acpSessionId": secret,
                })),
                session_json_record("arch-child", "claude-code", json!({
                    "projectPath": project_path,
                    "parentId": "arch-root",
                    "title": "Child follow-up",
                    "archivedAt": null,
                    "acpSessionId": secret,
                })),
                session_json_record("arch-title-only", "claude-code", json!({
                    "projectPath": project_path,
                    "title": "Hello title match",
                    "branch": "feat/hello-branch",
                    "archivedAt": 4000,
                    "acpSessionId": secret,
                })),
                session_json_record("arch-secret-title", "codex", json!({
                    "projectPath": project_path,
                    "title": format!("Authorization: Bearer {secret}"),
                    "archivedAt": 3000,
                    "acpSessionId": secret,
                })),
                session_json_record("arch-fake", "fake-agent", json!({
                    "projectPath": project_path,
                    "title": "Hello fake",
                    "archivedAt": 6000,
                })),
                session_json_record("arch-subagent", "codex", json!({
                    "projectPath": project_path,
                    "origin": "subagent",
                    "parentId": "arch-root",
                    "title": "Hello subagent",
                    "archivedAt": 6000,
                })),
                session_json_record("arch-loop", "codex", json!({
                    "projectPath": project_path,
                    "parentId": "arch-loop",
                    "title": "Loop",
                    "archivedAt": null,
                })),
                session_json_record("arch-task", "codex", json!({
                    "projectPath": project_path,
                    "origin": "task",
                    "title": "Hello task",
                    "archivedAt": 6000,
                })),
                session_json_record("arch-bot-main-empty", "codex", json!({
                    "projectPath": project_path,
                    "origin": "bot_main",
                    "title": "Hello empty bot",
                    "archivedAt": 6000,
                    "bot": { "botId": "b1", "role": "main", "botName": "Helper" },
                })),
                session_json_record("arch-bot-main-full", "codex", json!({
                    "projectPath": project_path,
                    "origin": "bot_main",
                    "title": "Hello active bot",
                    "hasMessages": true,
                    "archivedAt": 3500,
                    "bot": { "botId": "b1", "role": "main", "botName": "Helper", "botHandle": "helper" },
                })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, true);
    let sdb = create_search_db(profile, true);

    for (sid, agent, updated) in [
        ("normal", "codex", 1000i64),
        ("arch-root", "codex~work", 900),
        ("arch-child", "claude-code", 850),
        ("arch-secret-title", "codex", 800),
        ("arch-fake", "fake-agent", 950),
        ("arch-subagent", "codex", 940),
        ("arch-loop", "codex", 930),
        ("arch-task", "codex", 920),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 10, ?5)",
            params![sid, agent, secret, json!({"id": sid}).to_string(), updated],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, updated],
        )
        .unwrap();
    }

    insert_search_msg(&sdb, "normal", 0, "m-normal", "agent", true, "Hello active");
    insert_search_msg(
        &sdb,
        "arch-root",
        0,
        "m-root",
        "user",
        true,
        "Hello archived root",
    );
    insert_search_msg(
        &sdb,
        "arch-child",
        0,
        "m-child",
        "agent",
        true,
        &format!("Hello Authorization: Bearer {secret}"),
    );
    insert_search_msg(
        &sdb,
        "arch-secret-title",
        0,
        "m-sec",
        "user",
        true,
        "Hello secret",
    );
    insert_search_msg(&sdb, "arch-fake", 0, "m-fake", "user", true, "Hello fake");
    insert_search_msg(
        &sdb,
        "arch-subagent",
        0,
        "m-sub",
        "user",
        true,
        "Hello subagent",
    );
    insert_search_msg(&sdb, "arch-loop", 0, "m-loop", "user", true, "Hello loop");
    insert_search_msg(&sdb, "arch-task", 0, "m-task", "user", true, "Hello task");

    // Populate arch-child entries in threads.db for read-only transcript jumpability + redaction.
    let child_entries = [
        (
            0i64,
            "user",
            json!({"kind": "user", "id": "u0", "content": [{"type": "text", "text": "Earlier turn"}]}),
        ),
        (
            1,
            "user",
            json!({"kind": "user", "id": "u1", "content": [{"type": "text", "text": "Hello"}]}),
        ),
        (
            2,
            "agent",
            json!({"kind": "agent", "id": "a2", "markdown": "Answer"}),
        ),
        (
            3,
            "tool",
            json!({
                "kind": "tool",
                "id": "t3",
                "title": "Search",
                "rawInput": secret,
                "output": secret,
                "status": "completed",
            }),
        ),
        (
            4,
            "user",
            json!({"kind": "user", "id": "u4", "content": [{"type": "text", "text": format!("Authorization: Bearer {secret}")}]}),
        ),
        (
            5,
            "user",
            json!({"kind": "user", "id": "u5", "kettu": true, "content": [{"type": "text", "text": secret}]}),
        ),
    ];
    for (pos, kind, body) in child_entries {
        let raw = if pos == 2 {
            ktgz_encode(&body.to_string())
        } else {
            body.to_string()
        };
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
             VALUES ('arch-child', ?1, ?1, ?2, ?3, ?4, NULL)",
            params![pos, format!("e-{pos}"), kind, raw],
        )
        .unwrap();
    }
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    let now = 1_700_000_000_000u64;
    let catalog_listed = listed(&["normal"]);

    let res = search
        .service(
            profile,
            &json!({"action": "search", "query": "Hello", "includeArchived": true}),
            None,
            &catalog_listed,
            now,
        )
        .unwrap();

    // Never leak canary secrets or parent ancestor directories anywhere in wire output.
    let serialized = serde_json::to_string(&res).unwrap();
    assert!(!serialized.contains(secret));
    assert!(!serialized.contains("private-ancestor"));

    // Active hit is jumpable via sessionId + SHA-256 anchor.
    let active_hits = res["hits"].as_array().unwrap();
    assert_eq!(active_hits.len(), 1);
    assert_eq!(active_hits[0]["sessionId"], "normal");
    assert_eq!(
        active_hits[0]["anchor"],
        message_anchor("normal", "m-normal")
    );

    // Archived hits conform strictly to GPUI `Results::decode` wire schema.
    assert_valid_gpui_archive_wire(&res["archives"]);
    let rev = res["archives"]["revision"].as_u64().unwrap();
    let items = res["archives"]["items"].as_array().unwrap();
    assert_eq!(res["archives"]["more"], json!(false));

    // Expected order: 3 message hits (arch-root, arch-child, arch-secret-title),
    // then 2 top-level title hits (arch-title-only, arch-bot-main-full).
    assert_eq!(items.len(), 5);
    assert_eq!(items[0]["title"], "Deploy checklist");
    assert_eq!(items[0]["agent"], "codex");
    assert_eq!(items[0]["projectName"], "Orbit Docs");
    assert_eq!(items[0]["snippet"], "Hello archived root");
    assert_eq!(items[0]["matches"], json!(1));

    assert_eq!(items[1]["title"], "Child follow-up");
    assert_eq!(items[1]["agent"], "claude-code");
    assert_eq!(
        items[1]["snippet"],
        "Hello Authorization: Bearer <redacted>"
    );

    // Secret title is blanked to empty string.
    assert_eq!(items[2]["title"], "");
    assert_eq!(items[2]["snippet"], "Hello secret");

    // Top-level title hits omit snippet & matches; bot_main has empty projectName.
    assert_eq!(items[3]["title"], "Hello title match");
    assert!(items[3].get("snippet").is_none());
    assert!(items[3].get("matches").is_none());
    assert_eq!(items[4]["title"], "Hello active bot");
    assert_eq!(items[4]["projectName"], "");

    // Resolve server-issued grant internally and jump to arch-child read-only transcript.
    let child_key = items[1]["key"].as_u64().unwrap() as usize;
    assert!(child_key >= 0x1000_0000);
    let grant = search.resolve_archive_grant(child_key, rev, now).unwrap();
    assert_eq!(grant.session_id(), "arch-child");

    let read = search
        .archive_request(
            profile,
            &json!({
                "action": "archives",
                "request": "read",
                "revision": rev,
                "key": child_key,
                "older": false,
            }),
            now + 1000,
        )
        .unwrap();
    let read_wire = serde_json::to_string(&read).unwrap();
    assert!(!read_wire.contains(secret));
    assert_eq!(read["action"], "archives");
    assert_eq!(read["request"], "read");
    assert_eq!(read["key"], json!(child_key));
    assert_eq!(read["more"], json!(false));
    let entries = read["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[0], json!({"kind": "user", "text": "Earlier turn"}));
    assert_eq!(entries[1], json!({"kind": "user", "text": "Hello"}));
    assert_eq!(entries[2], json!({"kind": "agent", "text": "Answer"}));
    assert_eq!(entries[3], json!({"kind": "tool", "text": "Search"}));
    assert_eq!(
        entries[4],
        json!({"kind": "user", "text": "Authorization: Bearer <redacted>"})
    );
}

#[test]
fn include_archived_security_blocks_forgery_mutation_expiry_tampering_and_cancel() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-root", "codex", json!({ "title": "Root", "archivedAt": 5000 })),
                session_json_record("arch-child", "codex", json!({ "title": "Child", "parentId": "arch-root", "archivedAt": null })),
            ]
        }),
    );
    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, true);
    for sid in ["arch-root", "arch-child"] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, 500)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string()],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, 500)",
            params![sid],
        )
        .unwrap();
        insert_search_msg(&sdb, sid, 0, "e0", "user", true, "needle text");
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES (?1, 0, 0, 'e0', 'user', ?2)",
            params![
                sid,
                json!({"kind": "user", "id": "e0", "content": [{"type": "text", "text": "needle text"}]}).to_string()
            ],
        )
        .unwrap();
    }
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    let now = 1_700_000_000_000u64;
    let first = search
        .service(
            profile,
            &json!({"action": "search", "query": "needle", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let rev = first["archives"]["revision"].as_u64().unwrap();
    let items = first["archives"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let child_key = items.iter().find(|i| i["title"] == "Child").unwrap()["key"]
        .as_u64()
        .unwrap() as usize;

    // 1. Forged keys, extra fields, and wrong revision are rejected.
    for forged in [0usize, 1, 99_999_999, child_key + 10_000] {
        assert_eq!(
            search.archive_request(
                profile,
                &json!({"action": "archives", "request": "read", "revision": rev, "key": forged, "older": false}),
                now,
            ),
            Err("operation_restricted")
        );
    }
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": child_key, "older": false, "sessionId": "arch-child"}),
            now,
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev + 1, "key": child_key, "older": false}),
            now,
        ),
        Err("conflict")
    );

    // 2. Search-issued read-only keys cannot authorize restore, review, or delete.
    for mutating in [
        json!({"action": "archives", "request": "restore", "revision": rev, "keys": [child_key], "confirmed": true}),
        json!({"action": "archives", "request": "review", "revision": rev, "keys": [child_key]}),
        json!({"action": "archives", "request": "delete", "revision": rev, "keys": [child_key], "confirmed": true}),
    ] {
        assert_eq!(
            search.archive_request(profile, &mutating, now),
            Err("operation_restricted")
        );
    }

    // 3. Unarchiving the ancestor invalidates child read with conflict before reading transcript.
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-root", "codex", json!({ "title": "Root", "archivedAt": null })),
                session_json_record("arch-child", "codex", json!({ "title": "Child", "parentId": "arch-root", "archivedAt": null })),
            ]
        }),
    );
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": child_key, "older": false}),
            now,
        ),
        Err("conflict")
    );

    // Restore archived state so subsequent tests check TTL, re-search, and cancel.
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-root", "codex", json!({ "title": "Root", "archivedAt": 5000 })),
                session_json_record("arch-child", "codex", json!({ "title": "Child", "parentId": "arch-root", "archivedAt": null })),
            ]
        }),
    );

    // 4. Expired grant (> 5 min TTL) fails with conflict and clears search_rows.
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": child_key, "older": false}),
            now + 6 * 60_000,
        ),
        Err("conflict")
    );
    assert!(!search.has_archive_grants());

    // 5. Second search invalidates previous keys; cancel clears all grants.
    let second = search
        .service(
            profile,
            &json!({"action": "search", "query": "needle", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let second_key = second["archives"]["items"][0]["key"].as_u64().unwrap() as usize;
    assert_ne!(second_key, child_key);
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": child_key, "older": false}),
            now,
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        search
            .archive_request(
                profile,
                &json!({"action": "archives", "request": "cancel", "revision": rev}),
                now,
            )
            .unwrap(),
        json!({"action": "archives", "request": "cancel", "revision": rev})
    );
    assert!(!search.has_archive_grants());

    // 6. Pagination (`older: true`) requires an open transcript on the same key and loads older pages.
    {
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        for pos in 1..75i64 {
            tdb.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
                 VALUES ('arch-root', ?1, ?1, ?2, 'user', ?3)",
                params![
                    pos,
                    format!("e-{pos}"),
                    json!({"kind": "user", "id": format!("e-{pos}"), "content": [{"type": "text", "text": format!("Turn {pos}")}]}).to_string()
                ],
            )
            .unwrap();
        }
    }
    let third = search
        .service(
            profile,
            &json!({"action": "search", "query": "needle", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let root_key = third["archives"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["title"] == "Root")
        .unwrap()["key"]
        .as_u64()
        .unwrap() as usize;
    // older: true before initial read is rejected.
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": root_key, "older": true}),
            now,
        ),
        Err("operation_restricted")
    );
    let page1 = search
        .archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": root_key, "older": false}),
            now,
        )
        .unwrap();
    assert_eq!(page1["entries"].as_array().unwrap().len(), 60);
    assert_eq!(page1["more"], json!(true));
    // Continuing an already-open transcript still succeeds even after the 5-minute search TTL.
    let page2 = search
        .archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": root_key, "older": true}),
            now + 6 * 60_000,
        )
        .unwrap();
    assert_eq!(page2["entries"].as_array().unwrap().len(), 15);
    assert_eq!(page2["more"], json!(false));
    assert_eq!(page2["entries"][0]["text"], "needle text");

    // Invalidate drops everything immediately.
    search.invalidate();
    assert!(!search.has_archive_grants());
}

#[test]
fn include_archived_handles_missing_threads_db_and_caps_title_more_flag() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    // Missing profile still returns valid `archives` envelope with revision > 0.
    let mut search = Search::new();
    let empty_res = search
        .service(
            &profile.join("nonexistent"),
            &json!({"action": "search", "query": "alpha", "includeArchived": true}),
            None,
            &[],
            1000,
        )
        .unwrap();
    assert_valid_gpui_archive_wire(&empty_res["archives"]);
    assert_eq!(empty_res["archives"]["items"].as_array().unwrap().len(), 0);
    assert_eq!(empty_res["archives"]["more"], json!(false));

    // Profile with sessions.json (> 50 archived title matches) and NO threads.db.
    let mut records = Vec::new();
    for i in 0..55u64 {
        records.push(session_json_record(
            &format!("arch-{i:02}"),
            "codex",
            json!({
                "title": format!("Release checklist {i}"),
                "archivedAt": 1000 + i,
            }),
        ));
    }
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({ "version": 1, "sessions": records }),
    );
    let res = search
        .service(
            profile,
            &json!({"action": "search", "query": "release", "includeArchived": true}),
            None,
            &[],
            2000,
        )
        .unwrap();
    assert_valid_gpui_archive_wire(&res["archives"]);
    let items = res["archives"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 50);
    assert_eq!(res["archives"]["more"], json!(true));
    assert_eq!(items[0]["title"], "Release checklist 54");
}

// ---------------------------------------------------------------------------
// Real v20 zstd-compressed storage hits & fail-closed boundaries
// ---------------------------------------------------------------------------

#[test]
fn real_storage_v20_zstd_sessions_hit_search_find_outline_and_fail_closed_when_needed() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("zstd-active", "claude-code", json!({ "title": "Active zstd" })),
                session_json_record("zstd-arch-thought", "codex", json!({ "title": "Archived zstd thought", "archivedAt": 9000 })),
                session_json_record("zstd-arch-agent", "codex", json!({ "title": "Archived zstd agent", "archivedAt": 8000 })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, true);
    let sdb = create_search_db(profile, true);
    for (sid, agent, updated) in [
        ("zstd-active", "claude-code", 7000i64),
        ("zstd-arch-thought", "codex", 6500),
        ("zstd-arch-agent", "codex", 6000),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 4, ?5)",
            params![sid, agent, format!("acp-{sid}"), json!({"id": sid}).to_string(), updated],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, updated],
        )
        .unwrap();
    }

    // Realistic v20 storage: user rows are plaintext, while large agent/tool/thought rows use `json_zstd`.
    let user_row = json!({
        "kind": "user",
        "id": "u-0",
        "content": [{"type": "text", "text": "Inspect compression layout"}],
        "at": 1700000000000u64,
    })
    .to_string();
    let agent_plain = json!({
        "kind": "agent",
        "id": "a-1",
        "markdown": "Verified zstd-payload storage",
    })
    .to_string();

    // Active zstd session: plaintext user + zstd agent + zstd tool.
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-active', 0, 0, 'u-0', 'user', ?1, NULL)",
        [&user_row],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-active', 1, 0, 'a-zstd', 'agent', '', X'28B52FFD0058000000')",
        [],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-active', 2, 0, 't-zstd', 'tool', '', X'28B52FFD0058000000')",
        [],
    )
    .unwrap();

    // Archived session with zstd ONLY on non-displayable `thought` row + plain user/agent.
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-arch-thought', 0, 0, 'u-0', 'user', ?1, NULL)",
        [&user_row],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-arch-thought', 1, 0, 'th-zstd', 'thought', '', X'28B52FFD0058000000')",
        [],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-arch-thought', 2, 0, 'a-1', 'agent', ?1, NULL)",
        [&agent_plain],
    )
    .unwrap();

    // Archived session with zstd on displayable `agent` row.
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-arch-agent', 0, 0, 'u-0', 'user', ?1, NULL)",
        [&user_row],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('zstd-arch-agent', 1, 0, 'a-zstd', 'agent', '', ?1)",
        [zstd::stream::encode_all(agent_plain.replace("a-1", "a-zstd").as_bytes(), 1).unwrap()],
    )
    .unwrap();

    // search-5.db holds the indexed text/folded content for all three sessions.
    insert_search_msg(
        &sdb,
        "zstd-active",
        1,
        "a-zstd",
        "agent",
        true,
        "zstd-payload found in active reply",
    );
    insert_search_msg(
        &sdb,
        "zstd-active",
        2,
        "t-zstd",
        "agent",
        false,
        "zstd-payload found in tool output",
    );
    insert_search_msg(
        &sdb,
        "zstd-arch-thought",
        2,
        "a-1",
        "agent",
        true,
        "zstd-payload in archived thought session",
    );
    insert_search_msg(
        &sdb,
        "zstd-arch-agent",
        1,
        "a-zstd",
        "agent",
        true,
        "zstd-payload in archived zstd agent reply",
    );
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    let active_listed = listed(&["zstd-active"]);
    let now = 1_700_000_000_000u64;

    // 1. Global search (active-only) hits zstd-active natively.
    let active_res = search
        .service(
            profile,
            &json!({"action": "search", "query": "zstd-payload"}),
            None,
            &active_listed,
            now,
        )
        .unwrap();
    assert_eq!(active_res["hits"].as_array().unwrap().len(), 1);
    assert_eq!(active_res["hits"][0]["sessionId"], "zstd-active");
    assert_eq!(
        active_res["hits"][0]["anchor"],
        message_anchor("zstd-active", "a-zstd")
    );

    // 2. sessionFind hits both global=1 agent and global=0 tool rows of zstd-active natively.
    let find_res = search
        .service(
            profile,
            &json!({"action": "sessionFind", "query": "zstd-payload"}),
            Some("zstd-active"),
            &active_listed,
            now,
        )
        .unwrap();
    let find_matches = find_res["matches"].as_array().unwrap();
    assert_eq!(find_matches.len(), 2);
    assert_eq!(
        find_matches[0]["anchor"],
        message_anchor("zstd-active", "a-zstd")
    );
    assert_eq!(
        find_matches[1]["anchor"],
        message_anchor("zstd-active", "t-zstd")
    );

    // 3. sessionOutline succeeds natively on zstd-active (user rows are plaintext).
    let outline = search
        .service(
            profile,
            &json!({"action": "sessionOutline"}),
            Some("zstd-active"),
            &active_listed,
            now,
        )
        .unwrap();
    assert_eq!(outline["entries"].as_array().unwrap().len(), 1);
    assert_eq!(outline["entries"][0]["text"], "Inspect compression layout");

    // 4. Global search with includeArchived=true hits BOTH active and archived zstd sessions!
    let arch_res = search
        .service(
            profile,
            &json!({"action": "search", "query": "zstd-payload", "includeArchived": true}),
            None,
            &active_listed,
            now,
        )
        .unwrap();
    assert_valid_gpui_archive_wire(&arch_res["archives"]);
    let rev = arch_res["archives"]["revision"].as_u64().unwrap();
    let arch_items = arch_res["archives"]["items"].as_array().unwrap();
    assert_eq!(arch_items.len(), 2);

    let thought_key = arch_items
        .iter()
        .find(|i| i["title"] == "Archived zstd thought")
        .unwrap()["key"]
        .as_u64()
        .unwrap() as usize;
    let agent_key = arch_items
        .iter()
        .find(|i| i["title"] == "Archived zstd agent")
        .unwrap()["key"]
        .as_u64()
        .unwrap() as usize;

    // 5. Archived session with zstd ONLY on `thought` opens natively without waking Node.
    let thought_read = search
        .archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": thought_key, "older": false}),
            now,
        )
        .unwrap();
    assert_eq!(thought_read["entries"].as_array().unwrap().len(), 2);
    assert_eq!(
        thought_read["entries"][1]["text"],
        "Verified zstd-payload storage"
    );

    let replay = search.archive_request(
        profile,
        &json!({"action": "archives", "request": "read", "revision": rev, "key": agent_key, "older": false}),
        now,
    ).unwrap();
    assert_eq!(
        replay["entries"][1]["text"],
        "Verified zstd-payload storage"
    );
}

// ---------------------------------------------------------------------------
// Multi-root directory ownership, precedence, and normalization tests
// ---------------------------------------------------------------------------

#[test]
fn multi_root_project_ownership_precedence_and_archive_labels() {
    // Path key normalization covers Windows extended prefixes, UNC, slashes, case, and POSIX.
    assert_eq!(
        normalize_path_key(r"\\?\C:\Work\Repo\sub\..\", true),
        r"c:\work\repo"
    );
    assert_eq!(normalize_path_key(r"C:/Work//Repo/", true), r"c:\work\repo");
    assert_eq!(
        normalize_path_key(r"\\?\UNC\Server\Share\Pkg\", true),
        r"\\server\share\pkg"
    );
    assert_eq!(
        normalize_path_key("/work//repo/./sub/../", false),
        "/work/repo"
    );

    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    let (arch_main, arch_extra, moved_folder, shared_primary, active_main, mono_main, mono_extra) =
        if cfg!(windows) {
            (
                r"C:\ws\arch-main",
                r"C:\ws\arch-extra",
                r"C:\ws\moved-pkg",
                r"C:\ws\shared-pkg",
                r"C:\ws\active-main",
                r"C:\ws\mono-main",
                r"C:\ws\mono-extra",
            )
        } else {
            (
                "/ws/arch-main",
                "/ws/arch-extra",
                "/ws/moved-pkg",
                "/ws/shared-pkg",
                "/ws/active-main",
                "/ws/mono-main",
                "/ws/mono-extra",
            )
        };

    write_json(
        profile,
        &["state", "projects.json"],
        &json!({
            "version": 1,
            "projects": [
                {
                    "path": arch_main,
                    "name": "Archived Multi",
                    "folders": [arch_extra, shared_primary],
                    "addedAt": 1,
                    "lastOpenedAt": 1,
                    "archivedAt": 500
                },
                {
                    "path": active_main,
                    "name": "Active Multi",
                    "folders": [moved_folder],
                    "addedAt": 2,
                    "lastOpenedAt": 2
                },
                {
                    "path": shared_primary,
                    "name": "Primary Wins",
                    "addedAt": 3,
                    "lastOpenedAt": 3
                },
                {
                    "path": mono_main,
                    "name": "MonoWorkspace",
                    "folders": [mono_extra],
                    "addedAt": 4,
                    "lastOpenedAt": 4
                }
            ]
        }),
    );

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                // 1. Secondary folder of archived project -> must be hidden from active search.
                session_json_record("in-arch-extra", "codex", json!({
                    "projectPath": arch_extra,
                    "projectOwner": arch_main,
                })),
                // 2. Folder moved out of archived owner into active project -> active search MUST include it!
                session_json_record("moved-to-active", "codex", json!({
                    "projectPath": moved_folder,
                    "projectOwner": arch_main,
                })),
                // 3. Folder is secondary in earlier archived project AND primary in later active project -> primary wins!
                session_json_record("primary-beats-secondary", "codex", json!({
                    "projectPath": shared_primary,
                })),
                // 4. Archived session started in secondary folder of MonoWorkspace -> projectName is MonoWorkspace!
                session_json_record("arch-in-mono-extra", "claude-code", json!({
                    "projectPath": mono_extra,
                    "projectOwner": mono_main,
                    "title": "Subpackage cleanup",
                    "archivedAt": 9000,
                })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, true);
    for (sid, updated) in [
        ("in-arch-extra", 400i64),
        ("moved-to-active", 300),
        ("primary-beats-secondary", 200),
        ("arch-in-mono-extra", 100),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), updated],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, updated],
        )
        .unwrap();
        insert_search_msg(&sdb, sid, 0, "e0", "agent", true, "multiroot-needle");
    }
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    let all_listed = listed(&[
        "in-arch-extra",
        "moved-to-active",
        "primary-beats-secondary",
    ]);

    let active = search
        .service(
            profile,
            &json!({"action": "search", "query": "multiroot-needle"}),
            None,
            &all_listed,
            10_000,
        )
        .unwrap();
    let active_ids: Vec<&str> = active["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["sessionId"].as_str().unwrap())
        .collect();
    assert_eq!(
        active_ids,
        vec!["moved-to-active", "primary-beats-secondary"]
    );

    // Searching by owning multi-root project name finds archived session in secondary folder.
    let by_proj = search
        .service(
            profile,
            &json!({"action": "search", "query": "MonoWorkspace", "includeArchived": true}),
            None,
            &all_listed,
            10_000,
        )
        .unwrap();
    assert_valid_gpui_archive_wire(&by_proj["archives"]);
    let items = by_proj["archives"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "Subpackage cleanup");
    assert_eq!(items[0]["projectName"], "MonoWorkspace");
}

// ---------------------------------------------------------------------------
// Bot work visibility & large-profile performance/bounds checks
// ---------------------------------------------------------------------------

#[test]
fn bot_work_archived_exclusion_and_private_visibility_rules() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("bw-arch-proj", "codex", json!({
                    "origin": "bot_work",
                    "title": "Project bot work",
                    "archivedAt": 5000,
                    "bot": { "botId": "b1", "role": "work", "visibility": "project", "botName": "OpsBot" }
                })),
                session_json_record("bw-arch-priv", "codex", json!({
                    "origin": "bot_work",
                    "title": "Private bot work",
                    "archivedAt": 5001,
                    "bot": { "botId": "b1", "role": "work", "visibility": "bot_private", "botName": "OpsBot" }
                })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, true);
    let sdb = create_search_db(profile, true);
    // Notice bw-arch-proj is intentionally NOT in search-5.db by default (excluded from index!).
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('bw-arch-proj', 'codex', 'acp-bw', '{\"id\":\"bw-arch-proj\"}', 1, 500)",
        [],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('bw-arch-proj', 0, 0, 'bw-e0', 'agent', '', ?1)",
        [zstd_encode(
            &valid_agent_entry("bw-e0", "Archived bot work deployment summary").to_string(),
        )],
    )
    .unwrap();
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    // Default setting excludes archived bot_work from search-5.db -> must NOT spuriously need Node,
    // and still returns bw-arch-proj via title match while hiding bw-arch-priv!
    let default_res = search
        .service(
            profile,
            &json!({"action": "search", "query": "bot work", "includeArchived": true}),
            None,
            &[],
            10_000,
        )
        .unwrap();
    let titles: Vec<&str> = default_res["archives"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["Project bot work"]);
    assert!(default_res["archives"]["items"][0].get("snippet").is_none());

    // When `bots.searchIncludeArchivedWork: true` is enabled, missing search-5.db row is covered
    // by bounded read-only fallback from `threads.db` (including zstd rows) without waking Node.
    write_json(
        profile,
        &["settings.json"],
        &json!({ "version": 1, "bots": { "searchIncludeArchivedWork": true } }),
    );
    let included_res = search
        .service(
            profile,
            &json!({"action": "search", "query": "bot work", "includeArchived": true}),
            None,
            &[],
            10_000,
        )
        .unwrap();
    assert_valid_gpui_archive_wire(&included_res["archives"]);
    let included_items = included_res["archives"]["items"].as_array().unwrap();
    assert_eq!(included_items.len(), 2);
    // First item is the archived message hit from `threads.db`, second is the archived title hit.
    assert_eq!(included_items[0]["title"], "Project bot work");
    assert_eq!(
        included_items[0]["snippet"],
        "Archived bot work deployment summary"
    );
    assert_eq!(included_items[0]["matches"], json!(1));
    assert_eq!(included_items[1]["title"], "Project bot work");
    assert!(included_items[1].get("snippet").is_none());
}

#[test]
fn large_catalog_search_is_bounded_and_creates_no_sidecars() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    let mut projects = Vec::new();
    for p in 0..20usize {
        projects.push(json!({
            "path": format!("/ws/proj-{p}"),
            "name": format!("Project {p}"),
            "folders": [format!("/ws/proj-{p}-extra")],
            "addedAt": 1,
            "lastOpenedAt": 1,
        }));
    }
    write_json(
        profile,
        &["state", "projects.json"],
        &json!({ "version": 1, "projects": projects }),
    );

    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, true);
    let mut records = Vec::new();
    let mut active_listed = Vec::new();

    for i in 0..160usize {
        let sid = format!("s-{i:03}");
        let proj = format!("/ws/proj-{}-extra", i % 20);
        // 60 newest sessions are active, 100 older sessions are archived -> top 100 picks
        // hold 60 active (capped to 50 with limited=true) + 40 archived message hits, plus
        // 50 archived title hits (more=true).
        let archived = i < 100;
        records.push(session_json_record(
            &sid,
            "codex",
            json!({
                "projectPath": proj,
                "title": format!("Benchmark session {i}"),
                "archivedAt": if archived { json!(10_000 + i) } else { Value::Null },
            }),
        ));
        if !archived {
            active_listed.push((sid.clone(), format!("handle-{i}")));
        }
        let updated = 1000 + i as i64;
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), updated],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, updated],
        )
        .unwrap();
        insert_search_msg(&sdb, &sid, 0, "e0", "agent", true, "benchmark shared token");
    }
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({ "version": 1, "sessions": records }),
    );
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    let res = search
        .service(
            profile,
            &json!({"action": "search", "query": "benchmark", "includeArchived": true}),
            None,
            &active_listed,
            50_000,
        )
        .unwrap();
    assert_valid_gpui_archive_wire(&res["archives"]);
    assert_eq!(res["hits"].as_array().unwrap().len(), 50);
    assert_eq!(res["limited"], json!(true));
    assert_eq!(res["archives"]["more"], json!(true));
    assert_eq!(res["archives"]["items"].as_array().unwrap().len(), 90);

    // Read-only access leaves zero WAL/SHM sidecars behind.
    assert!(!profile.join("state/search-5.db-wal").exists());
    assert!(!profile.join("state/search-5.db-shm").exists());
    assert!(!profile.join("state/threads.db-wal").exists());
    assert!(!profile.join("state/threads.db-shm").exists());
}

// ---------------------------------------------------------------------------
// Bounded read-only `threads.db` fallback tests (missing/stale/building/zstd/fail-closed)
// ---------------------------------------------------------------------------

#[test]
fn fallback_global_search_covers_missing_index_new_project_zstd_ktgz_cards_and_redaction() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "projects.json"],
        &json!({
            "version": 1,
            "projects": [
                { "path": "/workspace/brand-new", "name": "Brand New", "addedAt": 1, "lastOpenedAt": 1 }
            ]
        }),
    );
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("new-s1", "claude-code", json!({ "projectPath": "/workspace/brand-new" })),
                session_json_record("new-s2", "codex", json!({ "projectPath": "/workspace/brand-new" })),
                session_json_record("new-s3", "codex", json!({ "projectPath": "/workspace/brand-new" })),
            ]
        }),
    );

    // Intentionally do NOT create `search-5.db` (simulates a newly created project before Node ran).
    let tdb = create_threads_db(profile, true);
    for (sid, agent, updated) in [
        ("new-s1", "claude-code", 2000i64),
        ("new-s2", "codex", 3000),
        ("new-s3", "codex", 2500),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 10, ?5)",
            params![sid, agent, format!("acp-{sid}"), json!({"id": sid}).to_string(), updated],
        )
        .unwrap();
    }

    // new-s1: user message with stripped legacy bot context, kettu internal entry (skipped),
    // real zstd agent message with accent + secret (redacted), and KTGZ genui card.
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s1', 0, 0, 'u-ctx', 'user', ?1, NULL)",
        [valid_user_entry(
            "u-ctx",
            "<kettu-bot-context>hidden launchbox</kettu-bot-context>\nLaunchbox café setup",
        )
        .to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s1', 1, 0, 'u-kettu', 'user', ?1, NULL)",
        [json!({
            "kind": "user",
            "id": "u-kettu",
            "kettu": true,
            "content": [{ "type": "text", "text": "Launchbox café internal prompt" }],
        })
        .to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s1', 2, 0, 'a-zstd', 'agent', '', ?1)",
        [zstd_encode(
            &valid_agent_entry(
                "a-zstd",
                "Launchbox Café token=sk-live-secret12345678 ready",
            )
            .to_string(),
        )],
    )
    .unwrap();
    let genui = json!({
        "kind": "genui",
        "id": "g-ktgz",
        "format": 1,
        "mode": "spec",
        "title": "Launchbox cafe panel",
        "interaction": "passive",
        "status": "active",
        "fallbackMarkdown": "summary",
        "after": null,
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s1', 3, 1, 'g-ktgz', 'genui', ?1, NULL)",
        [ktgz_encode(&genui)],
    )
    .unwrap();

    // new-s2: global workflow tool card (`mcp__kettu__suggest_workflow`, zstd-encoded) +
    // malformed entry (empty id -> skipped cleanly).
    let wf_card = json!({
        "kind": "tool",
        "id": "t-wf",
        "title": "mcp__kettu__suggest_workflow",
        "toolKind": "other",
        "status": "in_progress",
        "content": [],
        "locations": [],
        "rawInput": "{\"title\":\"Launchbox café release workflow\"}",
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s2', 0, 0, 't-wf', 'tool', '', ?1)",
        [zstd_encode(&wf_card)],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s2', 1, 0, 'bad-shape', 'agent', ?1, NULL)",
        [json!({
            "kind": "agent",
            "id": "",
            "markdown": "Launchbox cafe invalid id",
            "attachments": [],
            "streaming": false,
        })
        .to_string()],
    )
    .unwrap();

    // new-s3: ONLY ordinary tool + thought -> must NOT appear in global search!
    let ordinary_tool = json!({
        "kind": "tool",
        "id": "t-ord",
        "title": "Run shell",
        "toolKind": "execute",
        "status": "completed",
        "description": "Launchbox cafe command",
        "content": [],
        "locations": [],
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s3', 0, 0, 't-ord', 'tool', '', ?1)",
        [zstd_encode(&ordinary_tool)],
    )
    .unwrap();
    let thought = json!({
        "kind": "thought",
        "id": "th-1",
        "markdown": "Launchbox cafe internal thought",
        "streaming": false,
    })
    .to_string();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('new-s3', 1, 0, 'th-1', 'thought', '', ?1)",
        [zstd_encode(&thought)],
    )
    .unwrap();
    drop(tdb);

    let active_listed = listed(&["new-s1", "new-s2", "new-s3"]);
    let res = service(
        profile,
        &json!({"action": "search", "query": "launchbox cafe"}),
        None,
        &active_listed,
    )
    .unwrap();
    assert_eq!(res["indexing"], json!(false));
    assert_eq!(res["limited"], json!(false));
    let hits = res["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    // Ordered by threads.updated_at DESC: new-s2 (3000) then new-s1 (2000).
    assert_eq!(hits[0]["sessionId"], "new-s2");
    assert_eq!(hits[0]["anchor"], message_anchor("new-s2", "t-wf"));
    assert_eq!(hits[0]["matches"], json!(1));
    assert_eq!(hits[1]["sessionId"], "new-s1");
    assert_eq!(hits[1]["anchor"], message_anchor("new-s1", "g-ktgz"));
    assert_eq!(hits[1]["matches"], json!(3));

    // Secret in zstd agent row is redacted in snippet.
    let secret_res = service(
        profile,
        &json!({"action": "search", "query": "sk-live-secret12345678"}),
        None,
        &active_listed,
    )
    .unwrap();
    let secret_hits = secret_res["hits"].as_array().unwrap();
    assert_eq!(secret_hits.len(), 1);
    assert_eq!(secret_hits[0]["sessionId"], "new-s1");
    assert_eq!(secret_hits[0]["anchor"], message_anchor("new-s1", "a-zstd"));
    assert_eq!(
        secret_hits[0]["snippet"],
        "Launchbox Café token=<redacted> ready"
    );

    // Must never write to `threads.db` or create `search-5.db` or WAL/SHM sidecars.
    assert!(!profile.join("state/search-5.db").exists());
    assert!(!profile.join("state/threads.db-wal").exists());
    assert!(!profile.join("state/threads.db-shm").exists());
}

#[test]
fn fallback_delta_scan_only_reads_differing_sessions_and_early_stops_past_top_100() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    let tdb = create_threads_db(profile, true);
    let sdb = create_search_db(profile, true);
    let mut records = Vec::new();
    let mut active_listed = Vec::new();

    // 105 fresh indexed sessions (updated_at 2000..2104) with corrupt zstd in threads.db
    // that MUST NOT be touched because search-5.db is already current for them.
    for i in 0..105i64 {
        let sid = format!("fresh-{i:03}");
        records.push(session_json_record(&sid, "codex", json!({})));
        active_listed.push((sid.clone(), format!("h-fresh-{i}")));
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), 2000 + i],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
             VALUES (?1, 0, 0, 'bad-never-read', 'agent', '', X'28B52FFD')",
            [&sid],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, 2000 + i],
        )
        .unwrap();
        insert_search_msg(&sdb, &sid, 0, "e0", "agent", true, "delta-marker indexed");
    }

    // 2 newest differing sessions (updated_at 3000, 3001) missing from search-5.db.
    for (idx, (sid, updated)) in [("new-a", 3000i64), ("new-b", 3001)]
        .into_iter()
        .enumerate()
    {
        records.push(session_json_record(sid, "codex", json!({})));
        active_listed.push((sid.to_owned(), format!("h-new-{idx}")));
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), updated],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
             VALUES (?1, 0, 0, 'e-new', 'agent', '', ?2)",
            params![
                sid,
                zstd_encode(
                    &valid_agent_entry("e-new", &format!("delta-marker from {sid}")).to_string()
                )
            ],
        )
        .unwrap();
    }

    // 300 old unindexed sessions (> MAX_GLOBAL_FALLBACK_SESSIONS) with updated_at 1..300
    // and corrupt zstd; early stop past top 100 must skip ALL of them without waking Node.
    for i in 1..=300i64 {
        let sid = format!("old-unindexed-{i:03}");
        records.push(session_json_record(&sid, "codex", json!({})));
        active_listed.push((sid.clone(), format!("h-old-{i}")));
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
            params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), i],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
             VALUES (?1, 0, 0, 'old-bad', 'agent', '', X'28B52FFD')",
            [&sid],
        )
        .unwrap();
    }

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({ "version": 1, "sessions": records }),
    );
    drop(tdb);
    drop(sdb);

    let res = service(
        profile,
        &json!({"action": "search", "query": "delta-marker"}),
        None,
        &active_listed,
    )
    .unwrap();
    assert_eq!(res["indexing"], json!(false));
    assert_eq!(res["limited"], json!(true));
    let hits = res["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 50);
    assert_eq!(hits[0]["sessionId"], "new-b");
    assert_eq!(hits[0]["snippet"], "delta-marker from new-b");
    assert_eq!(hits[1]["sessionId"], "new-a");
    assert_eq!(hits[1]["snippet"], "delta-marker from new-a");
    assert_eq!(hits[2]["sessionId"], "fresh-104");
}

#[test]
fn fallback_session_find_covers_missing_stale_building_zstd_diffs_and_thoughts() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("sess-fb", "claude-code", json!({})),
            ]
        }),
    );

    let tdb = create_threads_db(profile, true);
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('sess-fb', 'claude-code', 'acp-sess-fb', '{\"id\":\"sess-fb\"}', 10, 5000)",
        [],
    )
    .unwrap();

    // pos 0: plain user prompt
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-fb', 0, 0, 'u-0', 'user', ?1, NULL)",
        [valid_user_entry("u-0", "Check CAFÉ token and cafe").to_string()],
    )
    .unwrap();
    // pos 1: real zstd thought (searchable in sessionFind!)
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-fb', 1, 0, 'th-1', 'thought', '', ?1)",
        [zstd_encode(
            &json!({
                "kind": "thought",
                "id": "th-1",
                "markdown": "Thinking about cafe token",
                "streaming": false,
            })
            .to_string(),
        )],
    )
    .unwrap();
    // pos 2: real zstd ordinary tool with unstructured diff (matches changed line, not context!)
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-fb', 2, 0, 't-diff', 'tool', '', ?1)",
        [zstd_encode(
            &json!({
                "kind": "tool",
                "id": "t-diff",
                "title": "Edit file",
                "toolKind": "edit",
                "status": "completed",
                "content": [{
                    "type": "diff",
                    "path": "/repo/menu.ts",
                    "oldText": "unchanged_line\nold_cafe_token\nkeep_footer",
                    "newText": "unchanged_line\nnew_cafe_token\nkeep_footer",
                }],
                "locations": [],
            })
            .to_string(),
        )],
    )
    .unwrap();
    // pos 3: completed artifact write tool (must be skipped!)
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-fb', 3, 0, 't-art', 'tool', ?1, NULL)",
        [json!({
            "kind": "tool",
            "id": "t-art",
            "title": "kettu:update_artifact",
            "toolKind": "other",
            "status": "completed",
            "content": [{ "type": "markdown", "markdown": "cafe token artifact body" }],
            "locations": [],
        })
        .to_string()],
    )
    .unwrap();
    // pos 4: KTGZ agent reply
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('sess-fb', 4, 0, 'a-ktgz', 'agent', ?1, NULL)",
        [ktgz_encode(
            &valid_agent_entry("a-ktgz", "Updated café token").to_string(),
        )],
    )
    .unwrap();
    drop(tdb);

    let sessions_list = listed(&["sess-fb"]);
    let expected = json!({
        "action": "sessionFind",
        "matches": [
            { "anchor": message_anchor("sess-fb", "u-0"), "role": "user", "occurrences": 3 },
            { "anchor": message_anchor("sess-fb", "th-1"), "role": "agent", "occurrences": 2 },
            { "anchor": message_anchor("sess-fb", "t-diff"), "role": "agent", "occurrences": 4 },
            { "anchor": message_anchor("sess-fb", "a-ktgz"), "role": "agent", "occurrences": 2 },
        ],
        "capped": false,
        "indexing": false,
    });

    // 1. Missing `search-5.db` -> exact fallback results.
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": "cafe token"}),
            Some("sess-fb"),
            &sessions_list,
        )
        .unwrap(),
        expected
    );

    // Unchanged diff context line must NOT match `t-diff`.
    let ctx_res = service(
        profile,
        &json!({"action": "sessionFind", "query": "keep_footer"}),
        Some("sess-fb"),
        &sessions_list,
    )
    .unwrap();
    assert_eq!(ctx_res["matches"], json!([]));

    // 2. Stale + building `search-5.db` -> still falls back to `threads.db` and returns exact results.
    {
        let sdb = create_search_db(profile, true);
        sdb.execute(
            "INSERT INTO meta (key, value) VALUES ('build_done', '0'), ('build_total', '5')",
            [],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES ('sess-fb', 100)",
            [],
        )
        .unwrap();
        insert_search_msg(&sdb, "sess-fb", 0, "stale-old", "user", true, "cafe token");
    }
    assert_eq!(
        service(
            profile,
            &json!({"action": "sessionFind", "query": "cafe token"}),
            Some("sess-fb"),
            &sessions_list,
        )
        .unwrap(),
        expected
    );

    // 3. > 500 matches in fallback caps to newest 500 in oldest-first order with `capped: true`.
    {
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        for pos in 10..520i64 {
            tdb.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
                 VALUES ('sess-fb', ?1, ?1, ?2, 'agent', ?3, NULL)",
                params![
                    pos,
                    format!("bulk-{pos}"),
                    valid_agent_entry(&format!("bulk-{pos}"), "bulkcap needle").to_string()
                ],
            )
            .unwrap();
        }
    }
    let capped = service(
        profile,
        &json!({"action": "sessionFind", "query": "bulkcap"}),
        Some("sess-fb"),
        &sessions_list,
    )
    .unwrap();
    assert_eq!(capped["capped"], json!(true));
    assert_eq!(capped["indexing"], json!(false));
    let matches = capped["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 500);
    assert_eq!(matches[0]["anchor"], message_anchor("sess-fb", "bulk-20"));
    assert_eq!(
        matches[499]["anchor"],
        message_anchor("sess-fb", "bulk-519")
    );
}

#[test]
fn fallback_archived_search_without_index_handles_zstd_grants_and_read_only_open() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let secret = "canary-archived-secret-55555";

    write_json(
        profile,
        &["state", "projects.json"],
        &json!({
            "version": 1,
            "projects": [
                { "path": "/ws/Orbit", "name": "Orbit", "addedAt": 1, "lastOpenedAt": 1 }
            ]
        }),
    );
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-root", "codex", json!({
                    "projectPath": "/ws/Orbit",
                    "title": "Archive parent",
                    "archivedAt": 5000,
                })),
                session_json_record("arch-child", "claude-code", json!({
                    "projectPath": "/ws/Orbit",
                    "parentId": "arch-root",
                    "title": "Archive child",
                    "archivedAt": null,
                })),
            ]
        }),
    );

    // No `search-5.db` on disk at all!
    let tdb = create_threads_db(profile, true);
    for (sid, agent, updated) in [
        ("arch-root", "codex", 4000i64),
        ("arch-child", "claude-code", 4500),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 4, ?5)",
            params![sid, agent, format!("acp-{sid}"), json!({"id": sid}).to_string(), updated],
        )
        .unwrap();
    }
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('arch-child', 0, 0, 'u0', 'user', '', ?1)",
        [zstd_encode(
            &valid_user_entry(
                "u0",
                &format!("Quarterly audit Authorization: Bearer {secret}"),
            )
            .to_string(),
        )],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('arch-child', 1, 0, 'a1', 'agent', '', ?1)",
        [zstd_encode(
            &valid_agent_entry("a1", "Quarterly audit complete").to_string(),
        )],
    )
    .unwrap();
    drop(tdb);

    let mut search = Search::new();
    let now = 1_700_000_000_000u64;
    let res = search
        .service(
            profile,
            &json!({"action": "search", "query": "quarterly audit", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let wire = serde_json::to_string(&res).unwrap();
    assert!(!wire.contains(secret));
    assert_valid_gpui_archive_wire(&res["archives"]);
    let rev = res["archives"]["revision"].as_u64().unwrap();
    let items = res["archives"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "Archive child");
    assert_eq!(items[0]["projectName"], "Orbit");
    assert_eq!(items[0]["agent"], "claude-code");
    assert_eq!(items[0]["snippet"], "Quarterly audit complete");
    assert_eq!(items[0]["matches"], json!(2));

    let key = items[0]["key"].as_u64().unwrap() as usize;
    let read = search
        .archive_request(
            profile,
            &json!({
                "action": "archives",
                "request": "read",
                "revision": rev,
                "key": key,
                "older": false,
            }),
            now + 500,
        )
        .unwrap();
    let read_wire = serde_json::to_string(&read).unwrap();
    assert!(!read_wire.contains(secret));
    assert_eq!(
        read["entries"],
        json!([
            { "kind": "user", "text": "Quarterly audit Authorization: Bearer <redacted>" },
            { "kind": "agent", "text": "Quarterly audit complete" },
        ])
    );
}

#[test]
fn fallback_fails_closed_on_corrupt_dbs_corrupt_zstd_and_huge_scan_bounds() {
    // 1. Corrupt `search-5.db` (non-SQLite garbage, wrong format, missing message table).
    {
        let tmp = TempDir::new().unwrap();
        let profile = tmp.path();
        write_json(
            profile,
            &["state", "sessions.json"],
            &json!({ "version": 1, "sessions": [session_json_record("s1", "codex", json!({}))] }),
        );
        let tdb = create_threads_db(profile, false);
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('s1', 'codex', 'acp-s1', '{\"id\":\"s1\"}', 1, 100)",
            [],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES ('s1', 0, 0, 'e0', 'agent', ?1)",
            [valid_agent_entry("e0", "needle text").to_string()],
        )
        .unwrap();
        drop(tdb);

        let sessions_list = listed(&["s1"]);
        // Garbage search-5.db fails closed for both global search and sessionFind.
        fs::write(profile.join("state/search-5.db"), b"not a sqlite db").unwrap();
        assert_eq!(
            service(
                profile,
                &json!({"action": "search", "query": "needle"}),
                None,
                &sessions_list,
            ),
            Err("request_failed")
        );
        assert_eq!(
            service(
                profile,
                &json!({"action": "sessionFind", "query": "needle"}),
                Some("s1"),
                &sessions_list,
            ),
            Err("request_failed")
        );

        // Wrong format in meta fails closed.
        fs::remove_file(profile.join("state/search-5.db")).unwrap();
        {
            let sdb = create_search_db(profile, false);
            sdb.execute("UPDATE meta SET value = '4' WHERE key = 'format'", [])
                .unwrap();
        }
        assert_eq!(
            service(
                profile,
                &json!({"action": "search", "query": "needle"}),
                None,
                &sessions_list,
            ),
            Err("request_failed")
        );

        // Missing `message` table fails closed.
        {
            let sdb = Connection::open(profile.join("state/search-5.db")).unwrap();
            sdb.execute("UPDATE meta SET value = '5' WHERE key = 'format'", [])
                .unwrap();
            sdb.execute("DROP TABLE message", []).unwrap();
        }
        assert_eq!(
            service(
                profile,
                &json!({"action": "sessionFind", "query": "needle"}),
                Some("s1"),
                &sessions_list,
            ),
            Err("request_failed")
        );
    }

    // 2. Corrupt `threads.db` and active rollback journal fail closed.
    {
        let tmp = TempDir::new().unwrap();
        let profile = tmp.path();
        write_json(
            profile,
            &["state", "sessions.json"],
            &json!({ "version": 1, "sessions": [session_json_record("s1", "codex", json!({}))] }),
        );
        fs::create_dir_all(profile.join("state")).unwrap();
        fs::write(profile.join("state/threads.db"), b"corrupt threads db").unwrap();
        assert_eq!(
            service(
                profile,
                &json!({"action": "search", "query": "needle"}),
                None,
                &listed(&["s1"]),
            ),
            Err("request_failed")
        );

        fs::remove_file(profile.join("state/threads.db")).unwrap();
        let tdb = create_threads_db(profile, false);
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('s1', 'codex', 'acp-s1', '{\"id\":\"s1\"}', 1, 100)",
            [],
        )
        .unwrap();
        drop(tdb);
        fs::write(
            profile.join("state/threads.db-journal"),
            b"non-empty-journal",
        )
        .unwrap();
        assert_eq!(
            service(
                profile,
                &json!({"action": "search", "query": "needle"}),
                None,
                &listed(&["s1"]),
            ),
            Err("request_failed")
        );
    }

    // 3. Corrupt zstd blob, corrupt KTGZ, and corrupt JSON syntax fail closed (never fake empty).
    for (label, raw_json, raw_zstd) in [
        (
            "corrupt-zstd",
            "".to_owned(),
            Some(vec![0x28u8, 0xB5, 0x2F, 0xFD]),
        ),
        ("corrupt-ktgz", "KTGZ:!!!not-base64!!!".to_owned(), None),
        ("corrupt-json", "{broken needle json".to_owned(), None),
    ] {
        let tmp = TempDir::new().unwrap();
        let profile = tmp.path();
        write_json(
            profile,
            &["state", "sessions.json"],
            &json!({ "version": 1, "sessions": [session_json_record("s1", "codex", json!({}))] }),
        );
        let tdb = create_threads_db(profile, true);
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('s1', 'codex', 'acp-s1', '{\"id\":\"s1\"}', 1, 100)",
            [],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
             VALUES ('s1', 0, 0, 'e0', 'agent', ?1, ?2)",
            params![raw_json, raw_zstd],
        )
        .unwrap();
        drop(tdb);

        let sessions_list = listed(&["s1"]);
        assert_eq!(
            service(
                profile,
                &json!({"action": "search", "query": "needle"}),
                None,
                &sessions_list,
            ),
            Err("request_failed"),
            "global search must fail closed on {label}"
        );
        assert_eq!(
            service(
                profile,
                &json!({"action": "sessionFind", "query": "needle"}),
                Some("s1"),
                &sessions_list,
            ),
            Err("request_failed"),
            "sessionFind must fail closed on {label}"
        );
    }

    // 4. Large unindexed profile (> 256 sessions) scans all sessions without silent row loss.
    {
        let tmp = TempDir::new().unwrap();
        let profile = tmp.path();
        let tdb = create_threads_db(profile, false);
        let mut records = Vec::new();
        let mut active_listed = Vec::new();
        for i in 0..260i64 {
            let sid = format!("huge-{i:03}");
            records.push(session_json_record(&sid, "codex", json!({})));
            active_listed.push((sid.clone(), format!("h-{i}")));
            tdb.execute(
                "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
                 VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
                params![sid, format!("acp-{sid}"), json!({"id": sid}).to_string(), i + 1],
            )
            .unwrap();
        }
        // Place the sole hit in the oldest session (260th scanned) to prove nothing is dropped.
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES ('huge-000', 0, 0, 'e-old', 'agent', ?1)",
            [valid_agent_entry("e-old", "deep-unindexed-needle").to_string()],
        )
        .unwrap();
        write_json(
            profile,
            &["state", "sessions.json"],
            &json!({ "version": 1, "sessions": records }),
        );
        drop(tdb);

        let found = service(
            profile,
            &json!({"action": "search", "query": "deep-unindexed-needle"}),
            None,
            &active_listed,
        )
        .unwrap();
        assert_eq!(found["hits"].as_array().unwrap().len(), 1);
        assert_eq!(found["hits"][0]["sessionId"], "huge-000");

        let none = service(
            profile,
            &json!({"action": "search", "query": "nonexistent"}),
            None,
            &active_listed,
        )
        .unwrap();
        assert_eq!(none["hits"], json!([]));
    }

    // 5. Large cumulative zstd payloads (> 16 MB across valid rows) stream in O(1) memory without dropping rows.
    {
        let tmp = TempDir::new().unwrap();
        let profile = tmp.path();
        write_json(
            profile,
            &["state", "sessions.json"],
            &json!({ "version": 1, "sessions": [session_json_record("big-zstd", "codex", json!({}))] }),
        );
        let tdb = create_threads_db(profile, true);
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('big-zstd', 'codex', 'acp-big-zstd', '{\"id\":\"big-zstd\"}', 6, 100)",
            [],
        )
        .unwrap();
        // Each row is ~3.5 MB uncompressed (under the 16 MB single-row cap), 5 rows = ~17.5 MB total.
        let big_payload = "a".repeat(3_500_000);
        let compressed = zstd_encode(&valid_agent_entry("big-e", &big_payload).to_string());
        let needle_compressed = zstd_encode(
            &valid_agent_entry("big-0", &format!("{big_payload} deep-zstd-needle")).to_string(),
        );
        for pos in 0..5i64 {
            let blob = if pos == 0 {
                &needle_compressed
            } else {
                &compressed
            };
            tdb.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
                 VALUES ('big-zstd', ?1, ?1, ?2, 'agent', '', ?3)",
                params![pos, format!("big-{pos}"), blob],
            )
            .unwrap();
        }
        drop(tdb);

        let sessions_list = listed(&["big-zstd"]);
        let found_in_session = service(
            profile,
            &json!({"action": "sessionFind", "query": "deep-zstd-needle"}),
            Some("big-zstd"),
            &sessions_list,
        )
        .unwrap();
        assert_eq!(found_in_session["matches"].as_array().unwrap().len(), 1);
        assert_eq!(
            found_in_session["matches"][0]["anchor"],
            message_anchor("big-zstd", "big-0")
        );

        let found_global = service(
            profile,
            &json!({"action": "search", "query": "deep-zstd-needle"}),
            None,
            &sessions_list,
        )
        .unwrap();
        assert_eq!(found_global["hits"].as_array().unwrap().len(), 1);
        assert_eq!(found_global["hits"][0]["sessionId"], "big-zstd");

        let miss = service(
            profile,
            &json!({"action": "sessionFind", "query": "missing-needle"}),
            Some("big-zstd"),
            &sessions_list,
        )
        .unwrap();
        assert_eq!(miss["matches"], json!([]));
    }
}

// ---------------------------------------------------------------------------
// Rust -> Node archive search export, expiry transcript clearing, and projectPath checks
// ---------------------------------------------------------------------------

#[test]
fn export_archives_preserves_read_only_handoff_cursor_ttl_bounds_and_redaction() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let secret = "canary-export-secret-91919";
    let scratch_path = profile.join("scratch").join("quick-session");
    let scratch_str = scratch_path.to_string_lossy().to_string();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-root", "codex", json!({
                    "projectPath": "/ws/Orbit",
                    "title": "Deploy \"v2\" \\ Café",
                    "archivedAt": 5000,
                    "updatedAt": 9000,
                    "acpSessionId": secret,
                })),
                session_json_record("arch-child", "claude-code", json!({
                    "projectPath": "/ws/Orbit",
                    "parentId": "arch-root",
                    "title": format!("Authorization: Bearer {secret}"),
                    "archivedAt": null,
                    "updatedAt": 9100,
                })),
                // Path-inferred scratch session (scratch flag omitted in JSON, under profile/scratch).
                session_json_record("arch-scratch", "codex", json!({
                    "projectPath": scratch_str,
                    "title": "Scratch archived",
                    "archivedAt": 4000,
                    "updatedAt": 8000,
                })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, true);
    // Use real StoredSession JSON (without `"id"` or `"projectPath"`) to verify real threads.db rows work.
    let stored_session = json!({
        "title": null,
        "config": [],
        "commands": [],
        "usage": null,
        "subagent": null,
    })
    .to_string();
    for (sid, agent, updated) in [
        ("arch-root", "codex", 9000i64),
        ("arch-child", "claude-code", 9100),
        ("arch-scratch", "codex", 8000),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, 80, ?5)",
            params![sid, agent, format!("acp-{sid}"), stored_session, updated],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2)",
            params![sid, updated],
        )
        .unwrap();
        insert_search_msg(
            &sdb,
            sid,
            0,
            "m0",
            "user",
            true,
            &format!("handoff needle {secret}"),
        );
    }
    // Populate 75 displayable entries (pos 0..74) on arch-root so page 1 delivers pos 15..74.
    for pos in 0..75i64 {
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES ('arch-root', ?1, ?1, ?2, 'user', ?3)",
            params![
                pos,
                format!("e-{pos}"),
                valid_user_entry(&format!("e-{pos}"), &format!("Turn {pos} {secret}")).to_string()
            ],
        )
        .unwrap();
    }
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    let now = 1_700_000_000_000u64;
    assert_eq!(search.export_archives(now), None);

    let res = search
        .service(
            profile,
            &json!({"action": "search", "query": "handoff needle", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let rev = res["archives"]["revision"].as_u64().unwrap();
    let items = res["archives"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let root_key = items
        .iter()
        .find(|i| i["title"] == "Deploy \"v2\" \\ Café")
        .unwrap()["key"]
        .as_u64()
        .unwrap() as usize;

    // 1. Export right after search (no open transcript yet).
    let exported = search.export_archives(now + 10_000).unwrap();
    let wire = serde_json::to_string(&exported).unwrap();
    assert!(wire.len() < 1024 * 1024);
    assert!(!wire.contains(secret));
    assert!(!wire.contains("Turn "));
    assert!(!wire.contains("handoff needle"));
    assert_eq!(exported["revision"], json!(rev));
    assert_eq!(exported["ttlMs"], json!(290_000));
    assert!(exported.get("history").is_none());
    let exported_items = exported["items"].as_array().unwrap();
    assert_eq!(exported_items.len(), 3);

    // Cross-language SHA-256 signature parity with TS live-admin-archives.ts.
    let root_export = exported_items
        .iter()
        .find(|item| item["id"] == "arch-root")
        .unwrap();
    assert_eq!(
        root_export["signature"],
        "342e7a6713c8bdc7492eb3ed810ba5dcb199a5796fd1fef272d78beee4939fa7"
    );
    assert!(root_export.get("ancestor").is_none());

    let child_export = exported_items
        .iter()
        .find(|item| item["id"] == "arch-child")
        .unwrap();
    assert_eq!(child_export["ancestor"], root_export["signature"]);

    // Verify path-inferred scratch session hashed scratch=true (matching Node's isScratchRecord).
    let scratch_export = exported_items
        .iter()
        .find(|item| item["id"] == "arch-scratch")
        .unwrap();
    let expected_scratch_sig = {
        use sha2::{Digest, Sha256};
        let canonical = json!([
            "arch-scratch",
            "user",
            null,
            "codex",
            scratch_str,
            null,
            true,
            4000,
            8000,
            "Scratch archived",
            null,
            null,
        ])
        .to_string();
        let digest = Sha256::digest(canonical.as_bytes());
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    assert_eq!(scratch_export["signature"], expected_scratch_sig);

    // Expired with no open transcript -> export returns None.
    assert_eq!(search.export_archives(now + 6 * 60_000), None);

    // 2. Open page 1 in Rust (60 entries, pos 15..74) -> export includes history cursor { key, older: 15 }
    // without exporting any raw messages.
    let page1 = search
        .archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": root_key, "older": false}),
            now + 15_000,
        )
        .unwrap();
    assert_eq!(page1["entries"].as_array().unwrap().len(), 60);
    assert_eq!(page1["more"], json!(true));

    let after_open = search.export_archives(now + 20_000).unwrap();
    let after_open_wire = serde_json::to_string(&after_open).unwrap();
    assert!(!after_open_wire.contains(secret));
    assert!(!after_open_wire.contains("Turn "));
    assert_eq!(
        after_open["history"],
        json!({ "key": root_key, "older": 15 })
    );
    assert_eq!(after_open["ttlMs"], json!(280_000));
    assert_eq!(after_open["items"].as_array().unwrap().len(), 3);

    // 3. Past TTL while transcript still has older pages -> exports ONLY that 1 grant with ttlMs: 0.
    let expired_with_open = search.export_archives(now + 6 * 60_000).unwrap();
    assert_eq!(expired_with_open["ttlMs"], json!(0));
    assert_eq!(
        expired_with_open["history"],
        json!({ "key": root_key, "older": 15 })
    );
    let only_items = expired_with_open["items"].as_array().unwrap();
    assert_eq!(only_items.len(), 1);
    assert_eq!(only_items[0]["key"], json!(root_key));

    // 4. Exhaust remaining older page -> history omitted when unexpired, and None when expired.
    let page2 = search
        .archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": root_key, "older": true}),
            now + 25_000,
        )
        .unwrap();
    assert_eq!(page2["entries"].as_array().unwrap().len(), 15);
    assert_eq!(page2["more"], json!(false));
    let after_exhaust = search.export_archives(now + 30_000).unwrap();
    assert!(after_exhaust.get("history").is_none());
    assert_eq!(search.export_archives(now + 6 * 60_000), None);
}

#[test]
fn expired_archive_read_clears_transcript_and_validates_project_path() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-a", "codex", json!({
                    "projectPath": "/ws/Alpha",
                    "title": "Alpha",
                    "archivedAt": 5000,
                })),
                session_json_record("arch-b", "codex", json!({
                    "projectPath": "/ws/Beta",
                    "title": "Beta",
                    "archivedAt": 5001,
                })),
                // Missing projectPath must be skipped cleanly by archive search.
                {
                    "id": "arch-no-proj",
                    "agentId": "codex",
                    "acpSessionId": "acp-no-proj",
                    "origin": "user",
                    "parentId": null,
                    "createdAt": 1,
                    "updatedAt": 2,
                    "archivedAt": 5002,
                    "title": "Alpha missing path",
                },
            ]
        }),
    );

    let tdb = create_threads_db(profile, false);
    let sdb = create_search_db(profile, true);
    for (sid, proj) in [("arch-a", "/ws/Alpha"), ("arch-b", "/ws/Beta")] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 5, 500)",
            params![
                sid,
                format!("acp-{sid}"),
                json!({"id": sid, "projectPath": proj}).to_string()
            ],
        )
        .unwrap();
        sdb.execute(
            "INSERT INTO source (session_id, updated_at) VALUES (?1, 500)",
            params![sid],
        )
        .unwrap();
        insert_search_msg(&sdb, sid, 0, "e0", "user", true, "shared archive token");
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES (?1, 0, 0, 'e0', 'user', ?2)",
            params![
                sid,
                valid_user_entry("e0", "shared archive token").to_string()
            ],
        )
        .unwrap();
    }
    drop(tdb);
    drop(sdb);

    let mut search = Search::new();
    let now = 1_700_000_000_000u64;
    let found = search
        .service(
            profile,
            &json!({"action": "search", "query": "shared archive", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let rev = found["archives"]["revision"].as_u64().unwrap();
    let items = found["archives"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let key_a = items.iter().find(|i| i["title"] == "Alpha").unwrap()["key"]
        .as_u64()
        .unwrap() as usize;
    let key_b = items.iter().find(|i| i["title"] == "Beta").unwrap()["key"]
        .as_u64()
        .unwrap() as usize;

    // Open arch-a to populate `self.transcript`.
    assert!(
        search
            .archive_request(
                profile,
                &json!({"action": "archives", "request": "read", "revision": rev, "key": key_a, "older": false}),
                now,
            )
            .is_ok()
    );
    assert!(search.has_archive_grants());

    // After TTL expires, attempting to open arch-b (older: false) must fail with conflict
    // AND clear both search_rows and transcript so no stale state remains.
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": key_b, "older": false}),
            now + 6 * 60_000,
        ),
        Err("conflict")
    );
    assert!(!search.has_archive_grants());
    assert_eq!(search.export_archives(now + 6 * 60_000), None);
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": key_a, "older": true}),
            now + 6 * 60_000,
        ),
        Err("operation_restricted")
    );

    // Re-search, then tamper projectPath in threads.db session_json -> read must fail with conflict.
    let found2 = search
        .service(
            profile,
            &json!({"action": "search", "query": "shared archive", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let key_a2 = found2["archives"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["title"] == "Alpha")
        .unwrap()["key"]
        .as_u64()
        .unwrap() as usize;
    {
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        tdb.execute(
            "UPDATE threads SET session_json = ?1 WHERE session_id = 'arch-a'",
            [json!({"id": "arch-a", "projectPath": "/ws/Tampered"}).to_string()],
        )
        .unwrap();
    }
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": key_a2, "older": false}),
            now,
        ),
        Err("conflict")
    );

    // Restore threads.db and tamper projectPath in sessions.json -> read must also fail with conflict.
    {
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        tdb.execute(
            "UPDATE threads SET session_json = ?1 WHERE session_id = 'arch-a'",
            [json!({"id": "arch-a", "projectPath": "/ws/Alpha"}).to_string()],
        )
        .unwrap();
    }
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-a", "codex", json!({
                    "projectPath": "/ws/Moved",
                    "title": "Alpha",
                    "archivedAt": 5000,
                })),
            ]
        }),
    );
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": key_a2, "older": false}),
            now,
        ),
        Err("conflict")
    );
}

// ---------------------------------------------------------------------------
// Profile-owned native FTS5 index create, incremental update, recovery & rebuild
// ---------------------------------------------------------------------------

struct OwnedTestProfile {
    // Declared before `_tmp` so `ProfileLock` closes `gpui-lock.sqlite` before cleanup.
    lock: ProfileLock,
    _tmp: TempDir,
}

impl OwnedTestProfile {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let profile = tmp.path().join("Oinas");
        let lock = ProfileLock::acquire(&profile).unwrap();
        Self { lock, _tmp: tmp }
    }

    fn dir(&self) -> &Path {
        self.lock.profile_dir()
    }
}

#[test]
fn owned_reconcile_creates_fts5_index_from_real_threads_db_with_zstd_ktgz_cards_and_exclusions() {
    let owned = OwnedTestProfile::new();
    let profile = owned.dir();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("s-rich", "codex", json!({
                    "projectPath": "/ws/demo",
                    "title": "Rich Thread",
                })),
                session_json_record("s-sparse", "codex", json!({
                    "projectPath": "/ws/demo",
                    "title": "Sparse Thread",
                })),
                session_json_record("s-arch", "codex", json!({
                    "projectPath": "/ws/demo",
                    "title": "Archived FTS Hit",
                    "archivedAt": 5000,
                })),
                session_json_record("s-bot-arch", "codex", json!({
                    "projectPath": "/ws/demo",
                    "origin": "bot_work",
                    "bot": { "botId": "b1", "visibility": "project" },
                    "archivedAt": 5001,
                })),
                session_json_record("s-side", "codex", json!({
                    "projectPath": "/ws/demo",
                    "side": { "parentEntryId": "u0" },
                })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, true);
    for (sid, next_pos, updated_at) in [
        ("s-rich", 7i64, 1000i64),
        ("s-sparse", 1_000_000_000i64, 900i64),
        ("s-arch", 1i64, 800i64),
        ("s-bot-arch", 1i64, 700i64),
        ("s-side", 1i64, 600i64),
    ] {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, ?4, ?5)",
            params![
                sid,
                format!("acp-{sid}"),
                json!({"id": sid, "agentId": "codex", "projectPath": "/ws/demo"}).to_string(),
                next_pos,
                updated_at,
            ],
        )
        .unwrap();
    }

    // s-rich: plain JSON + secret + Unicode/CJK, KTGZ, json_zstd, thought (global=0),
    // ordinary tool diff (global=0), genui card (global=1), and a damaged single entry row.
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-rich', 0, 0, 'u0', 'user', ?1, NULL)",
        [valid_user_entry(
            "u0",
            "Café résumé query with sk-secret1234567890abcdef and 中文搜索",
        )
        .to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-rich', 1, 0, 'a1', 'agent', ?1, NULL)",
        [ktgz_encode(
            &valid_agent_entry("a1", "KtgzReplyToken from compressed agent").to_string(),
        )],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-rich', 2, 0, 'a2', 'agent', '', ?1)",
        [zstd_encode(
            &valid_agent_entry("a2", "ZstdReplyToken with trigram match").to_string(),
        )],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-rich', 3, 0, 'th-1', 'thought', '', ?1)",
        [zstd_encode(
            &json!({
                "kind": "thought",
                "id": "th-1",
                "markdown": "PrivateThoughtOnlyToken",
                "streaming": false,
            })
            .to_string(),
        )],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-rich', 4, 0, 'tool-1', 'tool', ?1, NULL)",
        [json!({
            "kind": "tool",
            "id": "tool-1",
            "title": "edit_file",
            "toolKind": "edit",
            "status": "completed",
            "content": [{
                "type": "diff",
                "path": "src/lib.rs",
                "oldText": "old_val",
                "newText": "ToolDiffOnlyToken",
            }],
            "locations": [],
        })
        .to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-rich', 5, 0, 'gui-1', 'genui', ?1, NULL)",
        [json!({
            "kind": "genui",
            "id": "gui-1",
            "format": 1,
            "mode": "spec",
            "title": "Deploy Dashboard",
            "interaction": "passive",
            "status": "active",
            "fallbackMarkdown": "GenuiGlobalCardToken",
            "after": null,
        })
        .to_string()],
    )
    .unwrap();
    // Corrupt single entry row must be skipped cleanly without poisoning index creation.
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-rich', 6, 0, 'bad-1', 'user', '{corrupt-json', NULL)",
        [],
    )
    .unwrap();

    // s-sparse: huge next_pos and huge pos gap must still index rapidly via keyset pagination.
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-sparse', 0, 0, 'sp0', 'user', ?1, NULL)",
        [valid_user_entry("sp0", "SparseStartToken").to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-sparse', 500000, 1, 'sp1', 'agent', ?1, NULL)",
        [valid_agent_entry("sp1", "SparseFarEndToken").to_string()],
    )
    .unwrap();

    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-arch', 0, 0, 'ar0', 'user', ?1, NULL)",
        [valid_user_entry("ar0", "ArchivedOnlyNeedleToken").to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-bot-arch', 0, 0, 'ba0', 'user', ?1, NULL)",
        [valid_user_entry("ba0", "ExcludedBotWorkToken").to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES ('s-side', 0, 0, 'sd0', 'user', ?1, NULL)",
        [valid_user_entry("sd0", "ExcludedSideSessionToken").to_string()],
    )
    .unwrap();
    drop(tdb);

    // Seed obsolete index files that must be cleaned up when creating search-5.db.
    let state_dir = profile.join("state");
    fs::write(state_dir.join("search-1.db"), b"legacy-v1").unwrap();
    fs::write(state_dir.join("search-4.db"), b"legacy-v4").unwrap();
    fs::write(state_dir.join("search-4.db-wal"), b"legacy-v4-wal").unwrap();

    let mut search = Search::new();
    let report = search.reconcile_index(&owned.lock, None).unwrap();
    assert!(report.has_fts);
    assert!(!report.recovered);
    assert_eq!(report.sessions_indexed, 3);
    assert_eq!(report.sessions_removed, 0);
    assert_eq!(report.messages_indexed, 9);
    assert_eq!(report.obsolete_files_removed, 3);
    assert!(report.after_bytes > 0);
    assert!(!state_dir.join("search-1.db").exists());
    assert!(!state_dir.join("search-4.db").exists());
    assert!(!state_dir.join("search-4.db-wal").exists());
    assert!(state_dir.join("search-5.db").is_file());

    // Inspect created search-5.db schema, triggers, pragmas, FTS5, and exclusion scope directly.
    {
        let sdb = Connection::open(state_dir.join("search-5.db")).unwrap();
        let auto_vacuum: i64 = sdb
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap();
        assert_eq!(auto_vacuum, 2);

        let format: String = sdb
            .query_row("SELECT value FROM meta WHERE key = 'format'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let fts: String = sdb
            .query_row("SELECT value FROM meta WHERE key = 'fts'", [], |r| r.get(0))
            .unwrap();
        let build_keys: i64 = sdb
            .query_row(
                "SELECT count(*) FROM meta WHERE key IN ('build_done', 'build_total')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(format, "5");
        assert_eq!(fts, "1");
        assert_eq!(build_keys, 0);

        let trigger_count: i64 = sdb
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'message'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(trigger_count, 4);

        let unique_idx: i64 = sdb
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'message_by_pos'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(unique_idx, 1);

        let source_count: i64 = sdb
            .query_row("SELECT count(*) FROM source", [], |r| r.get(0))
            .unwrap();
        assert_eq!(source_count, 3);
        let excluded_in_source: i64 = sdb
            .query_row(
                "SELECT count(*) FROM source WHERE session_id IN ('s-bot-arch', 's-side')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(excluded_in_source, 0);

        let (th_global, th_text): (i64, String) = sdb
            .query_row(
                "SELECT global, text FROM message WHERE session_id = 's-rich' AND entry_id = 'th-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(th_global, 0);
        assert!(th_text.is_empty());

        let fts_thought: i64 = sdb
            .query_row(
                "SELECT count(*) FROM message_fts WHERE message_fts MATCH '\"privatethoughtonlytoken\"'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_thought, 0);

        let fts_genui: i64 = sdb
            .query_row(
                "SELECT count(*) FROM message_fts WHERE message_fts MATCH '\"genuiglobalcardtoken\"'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_genui, 1);
    }

    let active_list = listed(&["s-rich", "s-sparse"]);
    let now = 1_700_000_000_000u64;

    // Accent-folded query + secret redaction.
    let res_accent = search
        .service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "cafe resume"}),
            None,
            &active_list,
            now,
            None,
        )
        .unwrap();
    let hits = res_accent["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["sessionId"], "s-rich");
    assert_eq!(hits[0]["anchor"], message_anchor("s-rich", "u0"));
    let snippet = hits[0]["snippet"].as_str().unwrap();
    assert!(snippet.contains("<redacted>"));
    assert!(!snippet.contains("sk-secret1234567890abcdef"));

    // 2-char CJK query (uses instr path), KTGZ, zstd, genui, and sparse pos all hit.
    for (query, expected_sid) in [
        ("中文", "s-rich"),
        ("KtgzReplyToken", "s-rich"),
        ("ZstdReplyToken", "s-rich"),
        ("GenuiGlobalCardToken", "s-rich"),
        ("SparseFarEndToken", "s-sparse"),
    ] {
        let res = search
            .service_owned(
                &owned.lock,
                &json!({"action": "search", "query": query}),
                None,
                &active_list,
                now,
                None,
            )
            .unwrap();
        let found = res["hits"].as_array().unwrap();
        assert_eq!(found.len(), 1, "query={query}");
        assert_eq!(found[0]["sessionId"], expected_sid, "query={query}");
    }

    // Non-global entries (thought / ordinary tool diff) and excluded sessions stay out of global search.
    for query in [
        "PrivateThoughtOnlyToken",
        "ToolDiffOnlyToken",
        "ExcludedBotWorkToken",
        "ExcludedSideSessionToken",
    ] {
        let res = search
            .service_owned(
                &owned.lock,
                &json!({"action": "search", "query": query, "includeArchived": true}),
                None,
                &active_list,
                now,
                None,
            )
            .unwrap();
        assert_eq!(res["hits"], json!([]), "query={query}");
        assert_eq!(res["archives"]["items"], json!([]), "query={query}");
    }

    // Archived user session appears only with includeArchived: true.
    let arch_off = search
        .service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "ArchivedOnlyNeedleToken"}),
            None,
            &active_list,
            now,
            None,
        )
        .unwrap();
    assert_eq!(arch_off["hits"], json!([]));

    let arch_on = search
        .service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "ArchivedOnlyNeedleToken", "includeArchived": true}),
            None,
            &active_list,
            now,
            None,
        )
        .unwrap();
    assert_eq!(arch_on["hits"], json!([]));
    assert_eq!(arch_on["archives"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(arch_on["archives"]["items"][0]["title"], "Archived FTS Hit");

    // In-session find locates both thought and ordinary tool diff rows via indexed `folded`.
    for (query, entry_id) in [
        ("PrivateThoughtOnlyToken", "th-1"),
        ("ToolDiffOnlyToken", "tool-1"),
    ] {
        let found = search
            .service_owned(
                &owned.lock,
                &json!({"action": "sessionFind", "query": query}),
                Some("s-rich"),
                &active_list,
                now,
                None,
            )
            .unwrap();
        let matches = found["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 1, "query={query}");
        assert_eq!(matches[0]["anchor"], message_anchor("s-rich", entry_id));
        assert_eq!(matches[0]["role"], "agent");
    }

    // Read-only Search::service answers from the freshly built search-5.db without creating WAL/SHM.
    let mut ro = Search::new();
    let ro_res = ro
        .service(
            profile,
            &json!({"action": "search", "query": "ZstdReplyToken"}),
            None,
            &active_list,
            now,
        )
        .unwrap();
    assert_eq!(ro_res["hits"].as_array().unwrap().len(), 1);
    assert!(!state_dir.join("search-5.db-wal").exists());
    assert!(!state_dir.join("search-5.db-shm").exists());
}

#[test]
fn owned_incremental_delta_reconcile_session_priority_and_exclusion_sync() {
    let owned = OwnedTestProfile::new();
    let profile = owned.dir();

    // sync_exclusions on a profile without search-5.db must be a no-op and never create a file.
    let mut search = Search::new();
    let empty_sync = search.sync_exclusions(&owned.lock).unwrap();
    assert_eq!(empty_sync.sessions_removed, 0);
    assert!(!profile.join("state/search-5.db").exists());

    // Seed 6 sessions (>= ANNOUNCE_FROM = 5) so build progress tracking is exercised and cleared.
    let mut session_records = Vec::new();
    let mut ids = Vec::new();
    for i in 0..5 {
        let sid = format!("s-{i}");
        session_records.push(session_json_record(&sid, "codex", json!({})));
        ids.push(sid);
    }
    session_records.push(session_json_record(
        "s-bot",
        "codex",
        json!({
            "origin": "bot_work",
            "bot": { "botId": "b1", "visibility": "project" },
        }),
    ));
    ids.push("s-bot".to_owned());
    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({ "version": 1, "sessions": session_records }),
    );

    let tdb = create_threads_db(profile, false);
    for (idx, sid) in ids.iter().enumerate() {
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, 'codex', ?2, ?3, 1, ?4)",
            params![
                sid,
                format!("acp-{sid}"),
                json!({"id": sid}).to_string(),
                1000 + idx as i64,
            ],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES (?1, 0, 0, 'e0', 'user', ?2)",
            params![
                sid,
                valid_user_entry("e0", &format!("InitialSeedToken_{sid}")).to_string()
            ],
        )
        .unwrap();
    }
    drop(tdb);

    let initial = search.reconcile_index(&owned.lock, None).unwrap();
    assert_eq!(initial.sessions_indexed, 6);
    assert_eq!(initial.messages_indexed, 6);

    // Mutate `s-0` and add a brand-new `s-new` in threads.db.
    {
        let mut updated_sessions = session_records.clone();
        updated_sessions.push(session_json_record("s-new", "codex", json!({})));
        write_json(
            profile,
            &["state", "sessions.json"],
            &json!({ "version": 1, "sessions": updated_sessions }),
        );
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        tdb.execute(
            "UPDATE threads SET next_pos = 2, updated_at = 2000 WHERE session_id = 's-0'",
            [],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES ('s-0', 1, 1, 'e1', 'agent', ?1)",
            [valid_agent_entry("e1", "PrioritizedHotSessionToken").to_string()],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('s-new', 'codex', 'acp-s-new', ?1, 1, 2001)",
            [json!({"id": "s-new"}).to_string()],
        )
        .unwrap();
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES ('s-new', 0, 0, 'n0', 'user', ?1)",
            [valid_user_entry("n0", "DeferredNewSessionToken").to_string()],
        )
        .unwrap();
    }

    let list = listed(&["s-0", "s-1", "s-2", "s-3", "s-4", "s-bot", "s-new"]);
    let now = 1_700_000_000_000u64;

    // `sessionFind` on `s-0` prioritizes indexing ONLY `s-0` without indexing `s-new` yet.
    let find_hot = search
        .service_owned(
            &owned.lock,
            &json!({"action": "sessionFind", "query": "PrioritizedHotSessionToken"}),
            Some("s-0"),
            &list,
            now,
            None,
        )
        .unwrap();
    assert_eq!(find_hot["matches"].as_array().unwrap().len(), 1);
    assert_eq!(
        find_hot["matches"][0]["anchor"],
        message_anchor("s-0", "e1")
    );
    {
        let sdb = Connection::open(profile.join("state/search-5.db")).unwrap();
        let s0_mark: Option<i64> = sdb
            .query_row(
                "SELECT updated_at FROM source WHERE session_id = 's-0'",
                [],
                |r| r.get(0),
            )
            .ok();
        let snew_mark: Option<i64> = sdb
            .query_row(
                "SELECT updated_at FROM source WHERE session_id = 's-new'",
                [],
                |r| r.get(0),
            )
            .ok();
        assert_eq!(s0_mark, Some(2000));
        assert_eq!(snew_mark, None);
    }

    // Reconciling an already-current session is an idempotent no-op.
    let noop = search.reconcile_session(&owned.lock, "s-0", None).unwrap();
    assert_eq!(noop.sessions_indexed, 0);
    assert_eq!(noop.deleted_rows, 0);

    // Global search via `service_owned` now reconciles `s-new` into `search-5.db` and finds it.
    let global_new = search
        .service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "DeferredNewSessionToken"}),
            None,
            &list,
            now,
            None,
        )
        .unwrap();
    assert_eq!(global_new["hits"].as_array().unwrap().len(), 1);
    assert_eq!(global_new["hits"][0]["sessionId"], "s-new");

    // Archive `s-bot` (making it excluded) and delete `s-4` from threads.db, then sync exclusions.
    {
        let mut next_sessions = Vec::new();
        for i in 0..4 {
            next_sessions.push(session_json_record(&format!("s-{i}"), "codex", json!({})));
        }
        next_sessions.push(session_json_record("s-new", "codex", json!({})));
        next_sessions.push(session_json_record(
            "s-bot",
            "codex",
            json!({
                "origin": "bot_work",
                "bot": { "botId": "b1", "visibility": "project" },
                "archivedAt": 9999,
            }),
        ));
        write_json(
            profile,
            &["state", "sessions.json"],
            &json!({ "version": 1, "sessions": next_sessions }),
        );
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        tdb.execute("DELETE FROM entries WHERE session_id = 's-4'", [])
            .unwrap();
        tdb.execute("DELETE FROM threads WHERE session_id = 's-4'", [])
            .unwrap();
    }

    let pruned = search.sync_exclusions(&owned.lock).unwrap();
    assert_eq!(pruned.sessions_removed, 2);
    assert_eq!(pruned.deleted_rows, 2);
    {
        let sdb = Connection::open(profile.join("state/search-5.db")).unwrap();
        let remaining_bad: i64 = sdb
            .query_row(
                "SELECT count(*) FROM source WHERE session_id IN ('s-bot', 's-4')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining_bad, 0);
    }
}

#[test]
fn owned_recovers_corrupt_wrong_format_missing_triggers_and_latent_fts_corruption() {
    let owned = OwnedTestProfile::new();
    let profile = owned.dir();
    let state_dir = profile.join("state");

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("s-rec", "codex", json!({ "projectPath": "/ws/demo" })),
            ]
        }),
    );
    let tdb = create_threads_db(profile, false);
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('s-rec', 'codex', 'acp-s-rec', ?1, 1, 500)",
        [json!({"id": "s-rec"}).to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
         VALUES ('s-rec', 0, 0, 'r0', 'user', ?1)",
        [valid_user_entry("r0", "RecoverablePhoenixToken").to_string()],
    )
    .unwrap();
    drop(tdb);

    let list = listed(&["s-rec"]);
    let now = 1_700_000_000_000u64;
    let mut search = Search::new();

    // 1. Corrupt non-SQLite bytes in search-5.db: read-only fails closed (`request_failed`)
    // without touching disk; `service_owned` recovers and returns real FTS5 hits.
    fs::write(
        state_dir.join("search-5.db"),
        b"definitely not a sqlite database",
    )
    .unwrap();
    assert_eq!(
        search.service(
            profile,
            &json!({"action": "search", "query": "RecoverablePhoenixToken"}),
            None,
            &list,
            now,
        ),
        Err("request_failed")
    );
    assert_eq!(
        fs::read(state_dir.join("search-5.db")).unwrap(),
        b"definitely not a sqlite database"
    );

    let recovered_res = search
        .service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "RecoverablePhoenixToken"}),
            None,
            &list,
            now,
            None,
        )
        .unwrap();
    assert_eq!(recovered_res["hits"].as_array().unwrap().len(), 1);
    assert_eq!(recovered_res["hits"][0]["sessionId"], "s-rec");

    // 2. Wrong format / missing triggers / non-incremental auto_vacuum -> recovered cleanly.
    fs::remove_file(state_dir.join("search-5.db")).unwrap();
    {
        let bad = create_search_db(profile, true);
        bad.execute("UPDATE meta SET value = '4' WHERE key = 'format'", [])
            .unwrap();
    }
    let fix_report = search.reconcile_index(&owned.lock, None).unwrap();
    assert!(fix_report.recovered);
    assert!(fix_report.has_fts);
    assert_eq!(fix_report.sessions_indexed, 1);

    // 3. Orphan search-5.db-wal with missing search-5.db -> read-only fails closed, owned recovers.
    fs::remove_file(state_dir.join("search-5.db")).unwrap();
    fs::write(state_dir.join("search-5.db-wal"), b"orphan wal bytes").unwrap();
    assert_eq!(
        search.service(
            profile,
            &json!({"action": "search", "query": "RecoverablePhoenixToken"}),
            None,
            &list,
            now,
        ),
        Err("request_failed")
    );
    let orphan_res = search
        .service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "RecoverablePhoenixToken"}),
            None,
            &list,
            now,
            None,
        )
        .unwrap();
    assert_eq!(orphan_res["hits"].as_array().unwrap().len(), 1);

    // 4. Latent FTS5 shadow-table corruption discovered only on query (`MATCH`) ->
    // read-only fails closed, `service_owned` recovers once and returns hits.
    {
        let sdb = Connection::open(state_dir.join("search-5.db")).unwrap();
        // The first two FTS5 records hold statistics and structure. Corrupt
        // the actual segment data read by MATCH, even without ranking.
        let changed = sdb
            .execute(
                "UPDATE message_fts_data SET block = X'deadbeef00010203' WHERE id > 10",
                [],
            )
            .unwrap();
        assert!(changed > 0);
    }
    assert_eq!(
        search.service(
            profile,
            &json!({"action": "search", "query": "RecoverablePhoenixToken"}),
            None,
            &list,
            now,
        ),
        Err("request_failed")
    );
    let latent_res = search
        .service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "RecoverablePhoenixToken"}),
            None,
            &list,
            now,
            None,
        )
        .unwrap();
    assert_eq!(latent_res["hits"].as_array().unwrap().len(), 1);
    assert_eq!(latent_res["hits"][0]["sessionId"], "s-rec");

    // 5. Online lossless rebuild removes obsolete files and recreates clean FTS5 index.
    fs::write(state_dir.join("search-3.db"), b"legacy-v3").unwrap();
    let rebuilt = search.rebuild_index(&owned.lock, None).unwrap();
    assert!(rebuilt.recovered);
    assert!(rebuilt.has_fts);
    assert_eq!(rebuilt.sessions_indexed, 1);
    assert_eq!(rebuilt.messages_indexed, 1);
    assert_eq!(rebuilt.obsolete_files_removed, 1);
    assert!(!state_dir.join("search-3.db").exists());
}

#[test]
fn owned_cancellation_preserves_consistency_and_read_only_never_writes() {
    let owned = OwnedTestProfile::new();
    let profile = owned.dir();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("s-c", "codex", json!({ "projectPath": "/ws/demo" })),
            ]
        }),
    );
    let tdb = create_threads_db(profile, false);
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('s-c', 'codex', 'acp-s-c', ?1, 1, 500)",
        [json!({"id": "s-c"}).to_string()],
    )
    .unwrap();
    tdb.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
         VALUES ('s-c', 0, 0, 'c0', 'user', ?1)",
        [valid_user_entry("c0", "CancellationGuardToken").to_string()],
    )
    .unwrap();
    drop(tdb);

    let list = listed(&["s-c"]);
    let now = 1_700_000_000_000u64;
    let mut search = Search::new();

    // 1. Read-only `service` & `Search::service` must NEVER create `search-5.db` on disk.
    let ro_stateless = service(
        profile,
        &json!({"action": "search", "query": "CancellationGuardToken"}),
        None,
        &list,
    )
    .unwrap();
    assert_eq!(ro_stateless["hits"].as_array().unwrap().len(), 1);
    assert!(!profile.join("state/search-5.db").exists());

    let ro_stateful = search
        .service(
            profile,
            &json!({"action": "sessionFind", "query": "CancellationGuardToken"}),
            Some("s-c"),
            &list,
            now,
        )
        .unwrap();
    assert_eq!(ro_stateful["matches"].as_array().unwrap().len(), 1);
    assert!(!profile.join("state/search-5.db").exists());

    // 2. Cooperative cancellation aborts cleanly before any mutation across all entry points.
    let cancelled = AtomicBool::new(true);
    assert_eq!(
        search.service_cancellable(
            profile,
            &json!({"action": "search", "query": "CancellationGuardToken"}),
            None,
            &list,
            now,
            Some(&cancelled),
        ),
        Err("cancelled")
    );
    assert_eq!(
        search.service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "CancellationGuardToken"}),
            None,
            &list,
            now,
            Some(&cancelled),
        ),
        Err("cancelled")
    );
    assert_eq!(
        search.reconcile_index(&owned.lock, Some(&cancelled)),
        Err("cancelled")
    );
    assert_eq!(
        search.reconcile_session(&owned.lock, "s-c", Some(&cancelled)),
        Err("cancelled")
    );
    assert_eq!(
        search.rebuild_index(&owned.lock, Some(&cancelled)),
        Err("cancelled")
    );
    assert!(!profile.join("state/search-5.db").exists());

    // 3. Unsupported future threads.db schema version fails closed (`request_failed`) BEFORE any mutation.
    search.reconcile_index(&owned.lock, None).unwrap();
    let before_bytes = fs::read(profile.join("state/search-5.db")).unwrap();
    {
        let tdb = Connection::open(profile.join("state/threads.db")).unwrap();
        tdb.execute_batch("PRAGMA user_version = 99;").unwrap();
    }
    assert_eq!(
        search.rebuild_index(&owned.lock, None),
        Err("request_failed")
    );
    assert_eq!(
        search.reconcile_index(&owned.lock, None),
        Err("request_failed")
    );
    assert_eq!(
        search.service_owned(
            &owned.lock,
            &json!({"action": "search", "query": "CancellationGuardToken"}),
            None,
            &list,
            now,
            None,
        ),
        Err("request_failed")
    );
    // Existing search-5.db was NOT deleted or altered before failing.
    assert_eq!(
        fs::read(profile.join("state/search-5.db")).unwrap(),
        before_bytes
    );
}

#[test]
fn resources_workflows_projects_approved_pending_redacted_errors_and_caps_at_200() {
    use sha2::{Digest, Sha256};

    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    let wf_yaml = "\
format: 2
name: Ship Release
description: Deploy with token=sk-secret1234567890abcdef
steps:
  - id: plan
    name: Plan
    mode: auto
    prompt: Plan the release
    next: done
";
    let disabled_yaml = "\
format: 2
name: Disabled Flow
description: Off for now
steps:
  - id: run
    name: Run
    mode: auto
    prompt: Run check
    next: done
";
    let wf_hash = format!("{:x}", Sha256::digest(wf_yaml.as_bytes()));
    let disabled_hash = format!("{:x}", Sha256::digest(disabled_yaml.as_bytes()));

    fs::create_dir_all(profile.join("workflows")).unwrap();
    fs::write(profile.join("workflows/ship.yaml"), wf_yaml).unwrap();
    fs::write(profile.join("workflows/disabled.yaml"), disabled_yaml).unwrap();
    fs::write(
        profile.join("workflows/pending.yaml"),
        "format: 2\nname: Draft\n",
    )
    .unwrap();
    write_json(
        profile,
        &["state", "workflows.json"],
        &json!({
            "version": 2,
            "entries": {
                "ship": {
                    "source": "user",
                    "origin": null,
                    "addedAt": 1700000000100u64,
                    "approved": wf_hash,
                    "approvedAt": 1700000000200u64,
                },
                "disabled": {
                    "source": "file",
                    "origin": null,
                    "addedAt": 1700000000300u64,
                    "approved": disabled_hash,
                    "approvedAt": 1700000000400u64,
                    "disabled": true,
                }
            }
        }),
    );

    let res = service(
        profile,
        &json!({"action": "resources", "kinds": ["workflows"]}),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(res["workflows"]["error"], Value::Null);
    assert_eq!(res["workflows"]["truncated"], json!(false));
    let items = res["workflows"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);

    let ship = items.iter().find(|i| i["id"] == "ship").unwrap();
    assert_eq!(ship["name"], "Ship Release");
    assert_eq!(ship["description"], "Deploy with token=<redacted>");
    assert_eq!(ship["stepCount"], json!(1));
    assert_eq!(ship["approval"], "approved");
    assert_eq!(ship["enabled"], json!(true));
    assert_eq!(ship["usable"], json!(true));
    assert_eq!(ship["addedAt"], json!(1700000000100u64));

    let disabled = items.iter().find(|i| i["id"] == "disabled").unwrap();
    assert_eq!(disabled["approval"], "approved");
    assert_eq!(disabled["enabled"], json!(false));
    assert_eq!(disabled["usable"], json!(false));

    let pending = items.iter().find(|i| i["id"] == "pending").unwrap();
    assert_eq!(pending["approval"], "pending");
    assert_eq!(pending["usable"], json!(false));
    assert_eq!(pending["addedAt"], json!(0));

    // > 200 workflow YAML files set truncated: true and cap at 200 items.
    for i in 0..202usize {
        fs::write(profile.join(format!("workflows/wf-{i:03}.yaml")), wf_yaml).unwrap();
    }
    let capped = service(
        profile,
        &json!({"action": "resources", "kinds": ["workflows"]}),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(capped["workflows"]["error"], Value::Null);
    assert_eq!(capped["workflows"]["truncated"], json!(true));
    assert_eq!(capped["workflows"]["items"].as_array().unwrap().len(), 200);

    // A non-directory `workflows` path surfaces `operation_restricted` in the workflows bucket
    // without breaking tasks in the same request.
    let bad_tmp = TempDir::new().unwrap();
    let bad_profile = bad_tmp.path();
    fs::write(bad_profile.join("workflows"), b"not-a-dir").unwrap();
    let mixed = service(
        bad_profile,
        &json!({"action": "resources", "kinds": ["tasks", "workflows"]}),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(mixed["tasks"]["error"], Value::Null);
    assert_eq!(mixed["workflows"]["items"], json!([]));
    assert_eq!(mixed["workflows"]["error"], json!("operation_restricted"));
}

#[test]
fn archive_owns_request_multi_window_pagination_and_stale_handles() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();

    write_json(
        profile,
        &["state", "sessions.json"],
        &json!({
            "version": 1,
            "sessions": [
                session_json_record("arch-long", "codex", json!({
                    "title": "Long Archive",
                    "archivedAt": 5000,
                })),
            ]
        }),
    );

    let tdb = create_threads_db(profile, false);
    tdb.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES ('arch-long', 'codex', 'acp-arch-long', ?1, 250, 900)",
        [json!({"id": "arch-long", "agentId": "codex", "projectPath": "/workspace/demo"}).to_string()],
    )
    .unwrap();
    for pos in 0..250i64 {
        tdb.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
             VALUES ('arch-long', ?1, ?1, ?2, 'user', ?3)",
            params![
                pos,
                format!("u-{pos}"),
                valid_user_entry(&format!("u-{pos}"), &format!("LongArchiveToken msg {pos}"))
                    .to_string(),
            ],
        )
        .unwrap();
    }
    drop(tdb);

    let mut search = Search::new();
    let now = 1_700_000_000_000u64;

    // Before any search, archive requests fail closed with conflict/invalid_request.
    assert!(!search.owns_archive_request(
        &json!({"action": "archives", "request": "read", "revision": 1, "key": 1, "older": false}),
    ));
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": 1, "key": 1, "older": false}),
            now,
        ),
        Err("conflict")
    );
    assert_eq!(
        search.archive_request(profile, &json!({"action": "other"}), now),
        Err("invalid_request")
    );

    let found = search
        .service(
            profile,
            &json!({"action": "search", "query": "LongArchiveToken", "includeArchived": true}),
            None,
            &[],
            now,
        )
        .unwrap();
    let rev = found["archives"]["revision"].as_u64().unwrap();
    let key = found["archives"]["items"][0]["key"].as_u64().unwrap() as usize;

    assert!(search.owns_archive_request(
        &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": false}),
    ));
    assert!(search.owns_archive_request(
        &json!({"action": "archives", "request": "cancel", "revision": rev}),
    ));
    assert!(search.owns_archive_request(
        &json!({"action": "archives", "request": "restore", "revision": rev, "keys": [key]}),
    ));
    assert!(!search.owns_archive_request(
        &json!({"action": "archives", "request": "list", "revision": 0}),
    ));

    // Paginate through all 250 entries across multiple 200-row DB windows and 60-entry wire pages.
    let mut collected: Vec<String> = Vec::new();
    let mut older = false;
    loop {
        let page = search
            .archive_request(
                profile,
                &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": older}),
                now,
            )
            .unwrap();
        let entries = page["entries"].as_array().unwrap();
        assert!(entries.len() <= 60);
        let mut page_texts: Vec<String> = entries
            .iter()
            .map(|e| e["text"].as_str().unwrap().to_owned())
            .collect();
        page_texts.extend(collected);
        collected = page_texts;
        if page["more"] == json!(false) {
            break;
        }
        older = true;
    }
    assert_eq!(collected.len(), 250);
    assert_eq!(collected[0], "LongArchiveToken msg 0");
    assert_eq!(collected[249], "LongArchiveToken msg 249");

    // Exhausted older read fails cleanly with operation_restricted.
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": true}),
            now,
        ),
        Err("operation_restricted")
    );

    // Direct Settings-only archive action on Search invalidates grants and returns unsupported_op.
    assert_eq!(
        search.archive_request(
            profile,
            &json!({"action": "archives", "request": "list", "revision": 0}),
            now,
        ),
        Err("unsupported_op")
    );
    assert!(!search.has_archive_grants());
    assert!(!search.owns_archive_request(
        &json!({"action": "archives", "request": "read", "revision": rev, "key": key, "older": false}),
    ));
}
