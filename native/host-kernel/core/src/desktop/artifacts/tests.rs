use std::fs;
use std::path::Path;

use rusqlite::{Connection, params};
use serde_json::json;
use tempfile::tempdir;

use super::service;
use super::service_with_events;
use super::state::put_content;

const DOC_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3";
const SLIDES_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4";
const SHEET_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D5";
const WEB_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D6";
const CANVAS_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D7";
const DIAGRAM_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D8";
const TRASH_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D9";
const OTHER_ACCT_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2DA";
const OWN_ACCT_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2DB";
const BIG_DOC_ID: &str = "art_01J9Z3K4V5W6X7Y8Z9A0B1C2DC";

const SCHEMA_V20: &str = "
  PRAGMA foreign_keys = ON;
  CREATE TABLE artifacts (
    id               TEXT PRIMARY KEY,
    project          TEXT NOT NULL,
    title            TEXT NOT NULL,
    head             INTEGER NOT NULL,
    session_id       TEXT NOT NULL,
    created_at       INTEGER NOT NULL,
    updated_at       INTEGER NOT NULL,
    deleted_at       INTEGER,
    seen             INTEGER,
    owner_account_id TEXT
  ) STRICT;
  CREATE TABLE artifact_versions (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    n           INTEGER NOT NULL,
    size        INTEGER NOT NULL,
    pages       INTEGER NOT NULL,
    author      TEXT,
    note        TEXT,
    created_at  INTEGER NOT NULL,
    batch_id    TEXT,
    PRIMARY KEY (artifact_id, n)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_files (
    artifact_id TEXT NOT NULL,
    n           INTEGER NOT NULL,
    path        TEXT NOT NULL,
    hash        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n, path),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_types (
    artifact_id TEXT NOT NULL,
    n           INTEGER NOT NULL,
    type        TEXT NOT NULL,
    format      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_runtime (
    artifact_id  TEXT NOT NULL,
    n            INTEGER NOT NULL,
    capabilities TEXT NOT NULL,
    runtime      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_consents (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    capability  TEXT NOT NULL,
    granted_at  INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, capability)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_threads (
    artifact_id    TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    id             TEXT NOT NULL,
    anchor         TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    resolved_at    INTEGER,
    sent_at        INTEGER,
    sent_to        TEXT,
    changed_at     INTEGER,
    changed_by     TEXT,
    batch_id       TEXT,
    before_version INTEGER,
    after_version  INTEGER,
    PRIMARY KEY (artifact_id, id)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_comments (
    artifact_id   TEXT NOT NULL,
    thread_id     TEXT NOT NULL,
    n             INTEGER NOT NULL,
    person        TEXT NOT NULL,
    session_id    TEXT,
    body          TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    sent_at       INTEGER,
    sent_to       TEXT,
    sent_batch_id TEXT,
    PRIMARY KEY (artifact_id, thread_id, n),
    FOREIGN KEY (artifact_id, thread_id) REFERENCES artifact_threads (artifact_id, id) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_comment_batches (
    artifact_id         TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    id                  TEXT NOT NULL,
    sent_by             TEXT NOT NULL,
    session_id          TEXT NOT NULL,
    note                TEXT,
    before_version      INTEGER NOT NULL,
    after_version       INTEGER,
    status              TEXT NOT NULL,
    created_at          INTEGER NOT NULL,
    ended_at            INTEGER,
    review_dismissed_at INTEGER,
    PRIMARY KEY (artifact_id, id)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_comment_batch_items (
    artifact_id     TEXT NOT NULL,
    batch_id        TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    thread_id       TEXT NOT NULL,
    outcome         TEXT NOT NULL,
    changed_version INTEGER,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, batch_id, thread_id),
    FOREIGN KEY (artifact_id, batch_id) REFERENCES artifact_comment_batches (artifact_id, id) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;
  PRAGMA user_version = 20;
";

fn make_png(width: u32, height: u32, animated: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&0u32.to_be_bytes()); // crc
    if animated {
        out.extend_from_slice(&8u32.to_be_bytes());
        out.extend_from_slice(b"acTL");
        out.extend_from_slice(&2u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
    }
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(b"IEND");
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

fn init_db(profile: &Path) -> Connection {
    fs::create_dir_all(profile.join("state")).unwrap();
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    conn.execute_batch(SCHEMA_V20).unwrap();
    conn
}

#[allow(clippy::too_many_arguments)]
fn seed_artifact(
    conn: &Connection,
    profile: &Path,
    id: &str,
    project: &str,
    title: &str,
    session_id: &str,
    type_name: Option<&str>,
    files: &[(&str, &[u8])],
    pages: i64,
    deleted_at: Option<i64>,
    seen: Option<i64>,
    owner_account_id: Option<&str>,
) {
    let total_size: i64 = files.iter().map(|(_, b)| b.len() as i64).sum();
    conn.execute(
        "INSERT INTO artifacts (id, project, title, head, session_id, created_at, updated_at, deleted_at, seen, owner_account_id)
         VALUES (?, ?, ?, 1, ?, 1700000000000, 1700000100000, ?, ?, ?)",
        params![id, project, title, session_id, deleted_at, seen, owner_account_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO artifact_versions (artifact_id, n, size, pages, author, note, created_at, batch_id)
         VALUES (?, 1, ?, ?, ?, 'Initial', 1700000000000, NULL)",
        params![id, total_size, pages, if session_id.is_empty() { None } else { Some(session_id) }],
    )
    .unwrap();
    for (p, data) in files {
        let hash = put_content(profile, data).unwrap();
        conn.execute(
            "INSERT INTO artifact_files (artifact_id, n, path, hash, size) VALUES (?, 1, ?, ?, ?)",
            params![id, p, hash, data.len() as i64],
        )
        .unwrap();
    }
    if let Some(tn) = type_name {
        conn.execute(
            "INSERT INTO artifact_types (artifact_id, n, type, format) VALUES (?, 1, ?, 1)",
            params![id, tn],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO artifact_runtime (artifact_id, n, capabilities, runtime) VALUES (?, 1, '[]', 1)",
        params![id],
    )
    .unwrap();
}

fn add_version(
    conn: &Connection,
    profile: &Path,
    id: &str,
    n: i64,
    type_name: Option<&str>,
    files: &[(&str, &[u8])],
    pages: i64,
    author: Option<&str>,
    note: Option<&str>,
) {
    let total_size: i64 = files.iter().map(|(_, b)| b.len() as i64).sum();
    conn.execute(
        "INSERT INTO artifact_versions (artifact_id, n, size, pages, author, note, created_at, batch_id)
         VALUES (?, ?, ?, ?, ?, ?, ?, NULL)",
        params![id, n, total_size, pages, author, note, 1700000000000i64 + n * 100_000],
    )
    .unwrap();
    for (p, data) in files {
        let hash = put_content(profile, data).unwrap();
        conn.execute(
            "INSERT INTO artifact_files (artifact_id, n, path, hash, size) VALUES (?, ?, ?, ?, ?)",
            params![id, n, p, hash, data.len() as i64],
        )
        .unwrap();
    }
    if let Some(tn) = type_name {
        conn.execute(
            "INSERT INTO artifact_types (artifact_id, n, type, format) VALUES (?, ?, ?, 1)",
            params![id, n, tn],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO artifact_runtime (artifact_id, n, capabilities, runtime) VALUES (?, ?, '[]', 1)",
        params![id, n],
    )
    .unwrap();
    conn.execute(
        "UPDATE artifacts SET head = ?, updated_at = ? WHERE id = ?",
        params![n, 1700000000000i64 + n * 100_000, id],
    )
    .unwrap();
}

fn write_account(profile: &Path, account_id: &str) {
    fs::create_dir_all(profile.join("remote")).unwrap();
    fs::write(
        profile.join("remote").join("account.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "token": "tok_test",
            "subscription": "pro",
            "encrypted": false,
            "plainText": true,
            "profile": { "id": account_id, "email": "user@example.com" }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn write_sessions(profile: &Path) {
    fs::create_dir_all(profile.join("state")).unwrap();
    fs::write(
        profile.join("state").join("sessions.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "sessions": [
                { "id": "sess-1", "title": "Build Artifacts UI", "agentId": "codex", "projectPath": "/repo/proj", "scratch": false },
                { "id": "sess-fake", "title": "Fake Run", "agentId": "fake-agent", "projectPath": "/repo/proj", "scratch": false },
                { "id": "sess-arch", "title": "Archived", "agentId": "codex", "projectPath": "/repo/proj", "scratch": false, "archivedAt": 1700000000000i64 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn empty_or_missing_profile_returns_empty_lists_and_not_found() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("nonexistent-profile");

    let list = service(&missing, &json!({ "action": "list" }), None, &[], &[]).unwrap();
    assert_eq!(list["action"], "list");
    assert_eq!(list["items"].as_array().unwrap().len(), 0);
    assert_eq!(list["deleted"].as_array().unwrap().len(), 0);
    assert_eq!(list["hiddenCount"], 0);

    let hidden = service(&missing, &json!({ "action": "hidden" }), None, &[], &[]).unwrap();
    assert_eq!(hidden["count"], 0);

    let consents = service(&missing, &json!({ "action": "consents" }), None, &[], &[]).unwrap();
    assert_eq!(consents["rows"].as_array().unwrap().len(), 0);

    assert_eq!(
        service(
            &missing,
            &json!({ "action": "read", "id": DOC_ID }),
            None,
            &[],
            &[]
        ),
        Err("not_found")
    );
}

#[test]
fn account_isolation_hides_other_accounts_and_rejects_access() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    write_account(profile, "acct-1");
    write_sessions(profile);

    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Unowned Local",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Local\n\nBody")],
        1,
        None,
        None,
        None,
    );
    seed_artifact(
        &conn,
        profile,
        OWN_ACCT_ID,
        "/repo/proj",
        "Mine",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Mine")],
        1,
        None,
        Some(1),
        Some("acct-1"),
    );
    seed_artifact(
        &conn,
        profile,
        OTHER_ACCT_ID,
        "/repo/proj",
        "Secret Other",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Secret")],
        1,
        None,
        Some(1),
        Some("acct-2"),
    );
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];
    let sessions = vec![
        ("sess-1".to_owned(), "s1".to_owned()),
        ("sess-fake".to_owned(), "s2".to_owned()),
    ];

    let list = service(
        profile,
        &json!({ "action": "list" }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    let ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&DOC_ID));
    assert!(ids.contains(&OWN_ACCT_ID));
    assert!(!ids.contains(&OTHER_ACCT_ID));
    assert_eq!(list["hiddenIds"], json!([OTHER_ACCT_ID]));
    assert_eq!(list["hiddenCount"], 1);

    // Every direct operation on another account's artifact returns not_found.
    for req in [
        json!({ "action": "read", "id": OTHER_ACCT_ID }),
        json!({ "action": "rename", "id": OTHER_ACCT_ID, "title": "Steal" }),
        json!({ "action": "trash", "id": OTHER_ACCT_ID }),
        json!({ "action": "comments", "id": OTHER_ACCT_ID }),
        json!({ "action": "revokeConsent", "id": OTHER_ACCT_ID }),
    ] {
        assert_eq!(
            service(profile, &req, None, &projects, &sessions),
            Err("not_found")
        );
    }

    // Legacy unclaimed Kettu owner in published-artifacts.json forces fail-closed needs_host.
    fs::write(
        profile.join("published-artifacts.json"),
        serde_json::to_vec(&json!({
            "version": 2,
            "published": [{ "target": "kettu", "id": DOC_ID, "accountId": "acct-2" }]
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        service(
            profile,
            &json!({ "action": "list" }),
            None,
            &projects,
            &sessions
        ),
        Err("needs_host")
    );
}

#[test]
fn read_document_slides_sheet_canvas_web_and_changes() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    write_sessions(profile);

    let png = make_png(16, 12, false);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Architecture Spec",
        "sess-1",
        Some("document"),
        &[
            ("document.md", b"# Overview\n\nInitial outline."),
            ("images/diagram.png", &png),
        ],
        1,
        None,
        Some(1),
        None,
    );
    add_version(
        &conn,
        profile,
        DOC_ID,
        2,
        Some("document"),
        &[
            (
                "document.md",
                b"# Overview\n\nUpdated with native reader.\n\n![System](images/diagram.png)",
            ),
            ("images/diagram.png", &png),
        ],
        1,
        Some("sess-1"),
        Some("Second revision"),
    );

    let scratch_dir = profile.join("scratch").join("scratch-2026-12-31-abcdef");
    let scratch_str = scratch_dir.to_string_lossy().to_string();
    seed_artifact(
        &conn,
        profile,
        SLIDES_ID,
        &scratch_str,
        "Q4 Deck",
        "sess-fake",
        Some("slides"),
        &[
            (
                "slides.json",
                br#"{"title":"Q4 Deck","aspect":"16:9","slides":[{"layout":"title","title":"Review","subtitle":"Summary"},{"layout":"bullets","title":"Highlights","bullets":["Retention +12%",{"text":"Desktop","bullets":["Native GPUI"]}],"image":"images/chart.png","alt":"Chart","notes":"Keep crisp"}]}"#,
            ),
            ("images/chart.png", &png),
        ],
        1,
        None,
        Some(1),
        None,
    );

    seed_artifact(
        &conn,
        profile,
        SHEET_ID,
        "/repo/proj",
        "Metrics",
        "",
        Some("sheet"),
        &[(
            "workbook.json",
            br#"{"title":"Metrics","sheets":[{"name":"Summary","cells":{"A1":"Metric","B1":"Value","A2":"DAU","B2":1200,"B3":{"f":"=SUM(B2:B2)","v":1200}}}]}"#,
        )],
        1,
        None,
        None,
        None,
    );

    seed_artifact(
        &conn,
        profile,
        CANVAS_ID,
        "/repo/proj",
        "Flow Canvas",
        "sess-1",
        None,
        &[
            (
                "canvas.json",
                br#"{"format":1,"canvases":[{"id":"c1","name":"Main"}],"pages":[{"id":"p1","canvas":"c1","name":"Landing","file":"home.html","x":0,"y":0,"width":1280,"height":800,"locked":true}],"notes":[{"id":"n1","canvas":"c1","kind":"sticky","color":"yellow","x":40,"y":20,"width":220,"text":"Approved","done":true}]}"#,
            ),
            ("home.html", b"<!doctype html><html><body><h1>Home</h1></body></html>"),
        ],
        2,
        None,
        Some(1),
        None,
    );

    seed_artifact(
        &conn,
        profile,
        WEB_ID,
        "/repo/proj",
        "Interactive App",
        "sess-1",
        None,
        &[(
            "index.html",
            br##"<!doctype html><html><head><title>App &amp; Demo</title><script type="application/json" data-kettu-params>{"accent":{"type":"color","label":"Accent","value":"#2563eb"}}</script></head><body><h1>Dashboard</h1><h2 style="color: #112233; font-size: 18px">Live Metrics</h2></body></html>"##,
        )],
        1,
        None,
        Some(1),
        None,
    );

    seed_artifact(
        &conn,
        profile,
        DIAGRAM_ID,
        "/repo/proj",
        "Flow Diagram",
        "sess-1",
        Some("diagram"),
        &[(
            "diagram.json",
            br#"{"pages":[{"id":"p1","name":"Start","nodes":[],"edges":[]}]}"#,
        )],
        1,
        None,
        None,
        None,
    );

    let big_md = vec![b'a'; 300_000];
    seed_artifact(
        &conn,
        profile,
        BIG_DOC_ID,
        "/repo/proj",
        "Huge",
        "sess-1",
        Some("document"),
        &[("document.md", &big_md)],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];
    let sessions = vec![
        ("sess-1".to_owned(), "s1".to_owned()),
        ("sess-fake".to_owned(), "s2".to_owned()),
    ];

    // Document read + markSeen + anchors + images + suggestedSavePath + section changes.
    let doc = service(
        profile,
        &json!({ "action": "read", "id": DOC_ID, "markSeen": true }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    let d = &doc["detail"];
    assert_eq!(d["version"], 2);
    assert_eq!(d["latestVersion"], 2);
    assert_eq!(d["summary"]["seen"], 2);
    assert_eq!(d["summary"]["unseen"], false);
    assert_eq!(d["summary"]["sessionTitle"], "Build Artifacts UI");
    assert_eq!(d["summary"]["agentId"], "codex");
    assert_eq!(d["content"]["kind"], "document");
    assert_eq!(d["content"]["images"], json!(["images/diagram.png"]));
    assert_eq!(d["content"]["suggestedSavePath"], "Architecture Spec.md");
    assert!(!d["content"]["anchors"].as_array().unwrap().is_empty());
    assert_eq!(d["changes"]["kind"], "sections");
    assert_eq!(d["changes"]["from"], 1);
    assert_eq!(d["changes"]["to"], 2);

    // Slides read: scratch hides project path, fake-agent stripped from agentId.
    let slides = service(
        profile,
        &json!({ "action": "read", "id": SLIDES_ID }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    assert_eq!(slides["detail"]["summary"]["scratch"], true);
    assert!(slides["detail"]["summary"]["project"].is_null());
    assert!(slides["detail"]["summary"]["agentId"].is_null());
    assert_eq!(slides["detail"]["content"]["kind"], "slides");
    assert_eq!(slides["detail"]["content"]["totalSlides"], 2);
    assert_eq!(
        slides["detail"]["content"]["slides"][1]["image"],
        "images/chart.png"
    );

    // Sheet read.
    let sheet = service(
        profile,
        &json!({ "action": "read", "id": SHEET_ID }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    assert_eq!(sheet["detail"]["content"]["kind"], "sheet");
    assert_eq!(
        sheet["detail"]["content"]["sheets"][0]["headers"],
        json!(["A", "B"])
    );
    assert_eq!(
        sheet["detail"]["content"]["sheets"][0]["rows"][1],
        json!(["DAU", "1200"])
    );

    // Canvas read.
    let canvas = service(
        profile,
        &json!({ "action": "read", "id": CANVAS_ID }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    assert_eq!(canvas["detail"]["content"]["kind"], "canvas");
    assert_eq!(canvas["detail"]["content"]["pages"][0]["name"], "Landing");
    assert_eq!(canvas["detail"]["content"]["notes"][0]["text"], "Approved");

    // Web read.
    let web = service(
        profile,
        &json!({ "action": "read", "id": WEB_ID }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    assert_eq!(web["detail"]["content"]["kind"], "web");
    assert_eq!(web["detail"]["content"]["pageTitle"], "App & Demo");
    assert_eq!(web["detail"]["content"]["params"][0]["name"], "accent");

    // Oversized document returns tooLarge instead of reading into memory.
    let big = service(
        profile,
        &json!({ "action": "read", "id": BIG_DOC_ID }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    assert_eq!(big["detail"]["content"]["kind"], "tooLarge");

    // Diagram rendering delegates to Node host.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "read", "id": DIAGRAM_ID }),
            None,
            &projects,
            &sessions,
        ),
        Err("needs_host")
    );
}

#[test]
fn image_and_read_file_enforce_bounds_and_animation_checks() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);

    let ok_png = make_png(16, 12, false);
    let anim_png = make_png(16, 12, true);
    let huge_dim_png = make_png(9000, 12, false);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Images",
        "",
        Some("document"),
        &[
            ("document.md", b"# Images"),
            ("images/ok.png", &ok_png),
            ("images/anim.png", &anim_png),
            ("images/wide.png", &huge_dim_png),
            ("images/bad.png", b"not-an-image"),
        ],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    let ok = service(
        profile,
        &json!({ "action": "image", "id": DOC_ID, "version": 1, "path": "images/ok.png" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(ok["status"], "ready");
    assert_eq!(ok["mimeType"], "image/png");
    assert_eq!(ok["width"], 16);
    assert_eq!(ok["height"], 12);

    let anim = service(
        profile,
        &json!({ "action": "image", "id": DOC_ID, "version": 1, "path": "images/anim.png" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(anim["status"], "animated");

    let wide = service(
        profile,
        &json!({ "action": "image", "id": DOC_ID, "version": 1, "path": "images/wide.png" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(wide["status"], "too_large");

    let bad = service(
        profile,
        &json!({ "action": "image", "id": DOC_ID, "version": 1, "path": "images/bad.png" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(bad["status"], "unsupported");

    assert_eq!(
        service(
            profile,
            &json!({ "action": "image", "id": DOC_ID, "version": 1, "path": "../escape.png" }),
            None,
            &[],
            &[],
        ),
        Err("invalid_path")
    );

    let rf = service(
        profile,
        &json!({ "action": "readFile", "id": DOC_ID, "version": 1, "path": "document.md" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(rf["type"], "text/markdown; charset=utf-8");
    assert!(!rf["base64"].as_str().unwrap().is_empty());
}

#[test]
fn lifecycle_writes_rename_trash_restore_erase_and_restore_version() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "V1 Title",
        "sess-1",
        Some("document"),
        &[("document.md", b"# V1")],
        1,
        None,
        Some(1),
        None,
    );
    add_version(
        &conn,
        profile,
        DOC_ID,
        2,
        Some("document"),
        &[("document.md", b"# V2")],
        1,
        None,
        None,
    );
    seed_artifact(
        &conn,
        profile,
        TRASH_ID,
        "/repo/proj",
        "Shared Blob",
        "sess-1",
        Some("document"),
        &[
            ("document.md", b"# V1"),
            ("images/only_trash.png", &make_png(4, 4, false)),
        ],
        1,
        Some(1700000000000),
        Some(1),
        None,
    );
    drop(conn);

    // Rename.
    let renamed = service(
        profile,
        &json!({ "action": "rename", "id": DOC_ID, "title": "  Renamed Spec  " }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(renamed["title"], "Renamed Spec");
    assert_eq!(renamed["items"][0]["title"], "Renamed Spec");

    // Restore historical version v1 from baseVersion 2 -> creates v3.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "restoreVersion", "id": DOC_ID, "version": 1, "baseVersion": 99 }),
            None,
            &[],
            &[],
        ),
        Err("conflict")
    );
    let restored_v = service(
        profile,
        &json!({ "action": "restoreVersion", "id": DOC_ID, "version": 1, "baseVersion": 2 }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(restored_v["version"], 3);
    assert_eq!(restored_v["detail"]["content"]["markdown"], "# V1");

    // Erase requires confirm: true and cleans up only unreferenced blobs.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "erase", "id": TRASH_ID, "confirm": false }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );
    let erased = service(
        profile,
        &json!({ "action": "erase", "id": TRASH_ID, "confirm": true }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(erased["deleted"].as_array().unwrap().len(), 0);
    // Shared blob "# V1" must still be readable from DOC_ID.
    let doc_after = service(
        profile,
        &json!({ "action": "read", "id": DOC_ID, "version": 1 }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(doc_after["detail"]["content"]["markdown"], "# V1");

    // Trash -> Restore roundtrip.
    let trashed = service(
        profile,
        &json!({ "action": "trash", "id": DOC_ID }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(trashed["items"].as_array().unwrap().len(), 0);
    assert_eq!(trashed["deleted"].as_array().unwrap().len(), 1);

    let restored = service(
        profile,
        &json!({ "action": "restore", "id": DOC_ID }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(restored["items"].as_array().unwrap().len(), 1);
    assert_eq!(restored["deleted"].as_array().unwrap().len(), 0);
}

#[test]
fn html_inspect_set_params_edit_element_and_document_write_content() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    let html_src = "<!doctype html><html><head><title>Hi 🚀</title><script type=\"application/json\" data-kettu-params>{\"accent\":{\"type\":\"color\",\"label\":\"Accent\",\"value\":\"#2563eb\"}}</script></head><body><h1>Hello 🌍</h1><p>Old text</p></body></html>";
    seed_artifact(
        &conn,
        profile,
        WEB_ID,
        "/repo/proj",
        "Web",
        "",
        None,
        &[("index.html", html_src.as_bytes())],
        1,
        None,
        Some(1),
        None,
    );
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Doc",
        "",
        Some("document"),
        &[("document.md", b"# Hello\n\nWorld")],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    // Inspect HTML and verify UTF-16 offset for <p> after non-BMP emoji.
    let inspected = service(
        profile,
        &json!({ "action": "inspectHtml", "id": WEB_ID, "version": 1, "path": "index.html" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    let elements = inspected["inspection"]["elements"].as_array().unwrap();
    let p_el = elements.iter().find(|e| e["tag"] == "p").unwrap();
    let p_offset = p_el["offset"].as_i64().unwrap();

    // Edit element text & style using UTF-16 offset -> v2.
    let edited = service(
        profile,
        &json!({
            "action": "editElement",
            "id": WEB_ID,
            "baseVersion": 1,
            "path": "index.html",
            "offset": p_offset,
            "style": { "color": "#ff0000" },
            "text": "New & improved"
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(edited["version"], 2);
    assert!(
        edited["detail"]["content"]["elements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["tag"] == "p"
                && e["text"] == "New & improved"
                && e["style"]["color"] == "#ff0000")
    );

    // Set params on v2 -> v3.
    let param_res = service(
        profile,
        &json!({
            "action": "setParams",
            "id": WEB_ID,
            "baseVersion": 2,
            "path": "index.html",
            "values": { "accent": "#10b981" }
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(param_res["version"], 3);
    assert_eq!(
        param_res["detail"]["content"]["params"][0]["value"],
        "#10b981"
    );

    // Stale baseVersion conflict.
    assert_eq!(
        service(
            profile,
            &json!({
                "action": "setParams",
                "id": WEB_ID,
                "baseVersion": 1,
                "path": "index.html",
                "values": { "accent": "#000000" }
            }),
            None,
            &[],
            &[],
        ),
        Err("conflict")
    );

    // Safe document writeContent -> v2; invalid external image rejected; kettu:// delegates.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": "![x](https://evil.test/a.png)" }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": format!("![d](kettu://artifact/{DIAGRAM_ID})") }),
            None,
            &[],
            &[],
        ),
        Err("needs_host")
    );
    let written = service(
        profile,
        &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": "# Updated\n\nClean text" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(written["version"], 2);
    assert_eq!(
        written["detail"]["content"]["markdown"],
        "# Updated\n\nClean text"
    );
}

#[test]
fn comments_positions_consents_and_stop_sync_work_end_to_end() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Doc",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Intro\n\nParagraph one.")],
        1,
        None,
        Some(1),
        None,
    );
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'files', 1700000000000)",
        params![DOC_ID],
    )
    .unwrap();
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];

    // Comments lifecycle: comment -> reply -> markSent -> deleteCommentMessage (sent rejected) -> resolve -> repin -> deleteComment.
    let c1 = service(
        profile,
        &json!({
            "action": "comment",
            "id": DOC_ID,
            "body": "Clarify intro",
            "anchor": { "offset": 0, "tag": "h1", "text": "Intro" }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let tid = c1["thread"]["id"].as_str().unwrap().to_owned();
    assert_eq!(c1["thread"]["comments"][0]["body"], "Clarify intro");

    let r1 = service(
        profile,
        &json!({ "action": "reply", "id": DOC_ID, "threadId": tid, "body": "Second note" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(r1["thread"]["comments"].as_array().unwrap().len(), 2);

    // Mark only comment n=0 sent, leaving n=1 unsent.
    service(
        profile,
        &json!({
            "action": "markSent",
            "id": DOC_ID,
            "threadIds": [tid],
            "sessionId": "sess-1",
            "sentComments": [{ "threadId": tid, "comments": [{ "n": 0 }] }]
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();

    // Deleting sent comment n=0 is refused with conflict.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "deleteCommentMessage", "id": DOC_ID, "threadId": tid, "commentN": 0 }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );
    // Deleting unsent draft n=1 succeeds and restores thread sentAt from n=0.
    let del_msg = service(
        profile,
        &json!({ "action": "deleteCommentMessage", "id": DOC_ID, "threadId": tid, "commentN": 1 }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(del_msg["thread"]["comments"].as_array().unwrap().len(), 1);
    assert!(del_msg["thread"]["sentAt"].as_i64().is_some());

    let res = service(
        profile,
        &json!({ "action": "resolve", "id": DOC_ID, "threadId": tid, "resolved": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(res["thread"]["resolved"], true);

    let repinned = service(
        profile,
        &json!({
            "action": "repin",
            "id": DOC_ID,
            "threadId": tid,
            "anchor": { "offset": 9, "tag": "p", "text": "Paragraph one." }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(repinned["thread"]["anchorTag"], "p");

    service(
        profile,
        &json!({ "action": "deleteComment", "id": DOC_ID, "threadId": tid }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let after_del = service(
        profile,
        &json!({ "action": "comments", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(after_del["threads"].as_array().unwrap().len(), 0);

    // Position keep & read.
    service(
        profile,
        &json!({
            "action": "keepPosition",
            "id": DOC_ID,
            "position": { "place": { "kind": "section", "slug": "intro" }, "camera": { "x": 1, "y": 2, "z": 1, "fitted": false } }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let pos = service(
        profile,
        &json!({ "action": "position", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(pos["position"]["place"]["slug"], "intro");
    // Camera is stripped for non-page places.
    assert!(pos["position"]["camera"].is_null());

    // Consents list & revoke (files-only works locally).
    let consents = service(
        profile,
        &json!({ "action": "consents" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(consents["rows"].as_array().unwrap().len(), 1);
    assert_eq!(consents["rows"][0]["capabilities"], json!(["files"]));

    let revoked = service(
        profile,
        &json!({ "action": "revokeConsent", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(revoked["rows"].as_array().unwrap().len(), 0);

    // stopSync updates artifact-project-files.json and blocks unauthorized projects.
    fs::write(
        profile.join("state").join("artifact-project-files.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "synced": { DOC_ID: { "path": "docs/spec.md", "at": 1700000000000i64 } }
        }))
        .unwrap(),
    )
    .unwrap();
    // Active sync blocks native writeContent -> needs_host before writing!
    assert_eq!(
        service(
            profile,
            &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": "# New" }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    // Unauthorized project rejected on stopSync.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "stopSync", "id": DOC_ID, "version": 1, "projectFile": "docs/spec.md" }),
            None,
            &[],
            &[],
        ),
        Err("project_unavailable")
    );
    let stopped = service(
        profile,
        &json!({ "action": "stopSync", "id": DOC_ID, "version": 1, "projectFile": "docs/spec.md" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(stopped["stoppedPath"], "docs/spec.md");
    assert!(stopped["items"][0]["projectFile"].is_null());
}

#[test]
fn validation_and_needs_host_delegation_before_writes() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Doc",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Doc")],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];

    // Strict input validation.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "list", "extra": 1 }),
            None,
            &projects,
            &[]
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(profile, &json!({ "action": "nope" }), None, &projects, &[]),
        Err("unsupported_op")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "read", "id": "bad-id" }),
            None,
            &projects,
            &[]
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "officeSummary", "projectPath": "/other", "path": "a.docx" }),
            None,
            &projects,
            &[],
        ),
        Err("project_unavailable")
    );

    // Delegated JS/host services return needs_host after validation & auth.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "officeSummary", "projectPath": "/repo/proj", "path": "a.docx" }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": DOC_ID, "version": 1, "format": "docx" }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "openFrame", "id": DOC_ID, "theme": "dark", "locale": "en" }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "saveToProject", "id": DOC_ID, "version": 1, "path": "docs/a.md" }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    // Schema mismatch fails closed with needs_host.
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    conn.execute_batch("PRAGMA user_version = 19;").unwrap();
    drop(conn);
    assert_eq!(
        service(profile, &json!({ "action": "list" }), None, &projects, &[]),
        Err("needs_host")
    );
}

#[test]
fn extensionless_paths_reanchoring_sample_consents_and_running_sessions_guard() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Doc",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Heading\n\nTarget paragraph here.")],
        1,
        None,
        Some(1),
        None,
    );
    // Anchor comment on v1 at paragraph offset 11, then advance doc to v2 shifting paragraph down.
    let c = service(
        profile,
        &json!({
            "action": "comment",
            "id": DOC_ID,
            "body": "Check wording",
            "anchor": { "offset": 11, "tag": "p", "text": "Target paragraph here." }
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    let tid = c["thread"]["id"].as_str().unwrap().to_owned();
    add_version(
        &conn,
        profile,
        DOC_ID,
        2,
        Some("document"),
        &[(
            "document.md",
            b"# Heading\n\nNew intro block.\n\nTarget paragraph here.",
        )],
        1,
        None,
        None,
    );
    // Also seed a second artifact with `sample` consent.
    seed_artifact(
        &conn,
        profile,
        WEB_ID,
        "/repo/proj",
        "Web",
        "sess-1",
        None,
        &[("index.html", b"<html><body>Hi</body></html>")],
        1,
        None,
        Some(1),
        None,
    );
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'files', 1700000000000)",
        params![DOC_ID],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'sample', 1700000000000)",
        params![WEB_ID],
    )
    .unwrap();
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];

    // Extensionless filenames must be rejected with invalid_path.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "saveToProject", "id": DOC_ID, "version": 2, "path": "docs/README" }),
            None,
            &projects,
            &[],
        ),
        Err("invalid_path")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "officeSummary", "projectPath": "/repo/proj", "path": "docs/README" }),
            None,
            &projects,
            &[],
        ),
        Err("invalid_path")
    );

    // Reanchoring moves v1 comment to v2 paragraph offset.
    let comments = service(
        profile,
        &json!({ "action": "comments", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(comments["threads"][0]["id"], tid);
    assert_eq!(comments["threads"][0]["anchorVersion"], 2);
    assert_eq!(comments["threads"][0]["anchorMissing"], false);
    assert!(comments["threads"][0]["anchorOffset"].as_i64().unwrap() > 11);

    // Deleting the only unsent message removes the thread and returns thread: null.
    let del_last = service(
        profile,
        &json!({ "action": "deleteCommentMessage", "id": DOC_ID, "threadId": tid, "commentN": 0 }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert!(del_last["thread"].is_null());

    // watch / view / unwatch work locally.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "watch", "id": DOC_ID }),
            None,
            &projects,
            &[]
        )
        .unwrap()["action"],
        "watch"
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "view", "id": DOC_ID, "page": "page_1" }),
            None,
            &projects,
            &[]
        )
        .unwrap()["page"],
        "page_1"
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "unwatch", "id": DOC_ID }),
            None,
            &projects,
            &[]
        )
        .unwrap()["action"],
        "unwatch"
    );

    // `sample` consent delegates BEFORE any write on revokeConsent of DOC_ID.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "consents" }),
            None,
            &projects,
            &[]
        ),
        Err("needs_host")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "revokeConsent", "id": DOC_ID }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    // Verify DOC_ID consent was NOT deleted before returning needs_host!
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifact_consents WHERE artifact_id = ?",
            params![DOC_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    drop(conn);

    // Non-empty running-sessions.json fails closed with needs_host.
    fs::write(
        profile.join("state").join("running-sessions.json"),
        serde_json::to_vec(&json!({ "version": 1, "sessions": ["sess-1"] })).unwrap(),
    )
    .unwrap();
    assert_eq!(
        service(profile, &json!({ "action": "list" }), None, &projects, &[]),
        Err("needs_host")
    );
}

#[test]
fn service_with_events_read_only_and_seen_advances_forward_only() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    let png = make_png(8, 8, false);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Spec",
        "sess-1",
        Some("document"),
        &[("document.md", b"# V1"), ("images/a.png", &png)],
        1,
        None,
        None,
        None,
    );
    add_version(
        &conn,
        profile,
        DOC_ID,
        2,
        Some("document"),
        &[("document.md", b"# V2"), ("images/a.png", &png)],
        1,
        Some("sess-1"),
        None,
    );
    seed_artifact(
        &conn,
        profile,
        TRASH_ID,
        "/repo/proj",
        "Deleted",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Trash")],
        1,
        Some(1700000000000),
        None,
        None,
    );
    seed_artifact(
        &conn,
        profile,
        WEB_ID,
        "/repo/proj",
        "Web",
        "sess-1",
        None,
        &[(
            "index.html",
            b"<!doctype html><html><body><p>Hi</p></body></html>",
        )],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];

    // Pure reads and non-event actions emit zero events.
    for req in [
        json!({ "action": "list" }),
        json!({ "action": "hidden" }),
        json!({ "action": "read", "id": DOC_ID, "markSeen": false }),
        json!({ "action": "comments", "id": DOC_ID }),
        json!({ "action": "position", "id": DOC_ID }),
        json!({ "action": "keepPosition", "id": DOC_ID, "position": { "place": { "kind": "section", "slug": "v2" }, "camera": null } }),
        json!({ "action": "image", "id": DOC_ID, "version": 2, "path": "images/a.png" }),
        json!({ "action": "readFile", "id": DOC_ID, "version": 2, "path": "document.md" }),
        json!({ "action": "inspectHtml", "id": WEB_ID, "version": 1, "path": "index.html" }),
        json!({ "action": "consents" }),
        json!({ "action": "watch", "id": DOC_ID }),
        json!({ "action": "view", "id": DOC_ID, "page": "p1" }),
        json!({ "action": "unwatch", "id": DOC_ID }),
    ] {
        let (_, events) = service_with_events(profile, &req, None, &projects, &[]).unwrap();
        assert!(events.is_empty(), "unexpected events for {req}: {events:?}");
    }

    // Historical read with markSeen: true does not mark seen or emit an event.
    let (_, hist_events) = service_with_events(
        profile,
        &json!({ "action": "read", "id": DOC_ID, "version": 1, "markSeen": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert!(hist_events.is_empty());

    // Latest read with markSeen: true advances seen from None -> 2 and emits `seen`.
    let (res, seen_events) = service_with_events(
        profile,
        &json!({ "action": "read", "id": DOC_ID, "markSeen": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(res["detail"]["summary"]["seen"], 2);
    assert_eq!(
        seen_events,
        vec![json!({ "event": "seen", "id": DOC_ID, "version": 2 })]
    );

    // Retrying latest read with markSeen: true has no change and emits nothing.
    let (_, retry_events) = service_with_events(
        profile,
        &json!({ "action": "read", "id": DOC_ID, "markSeen": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert!(retry_events.is_empty());

    // Reading a deleted artifact with markSeen: true never marks seen or emits an event.
    let (_, trash_events) = service_with_events(
        profile,
        &json!({ "action": "read", "id": TRASH_ID, "markSeen": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert!(trash_events.is_empty());

    // Corrupt/ahead seen value (> head) must never move backward or emit `seen`.
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    conn.execute(
        "UPDATE artifacts SET seen = 5 WHERE id = ?",
        params![DOC_ID],
    )
    .unwrap();
    drop(conn);
    let (_, ahead_events) = service_with_events(
        profile,
        &json!({ "action": "read", "id": DOC_ID, "markSeen": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert!(ahead_events.is_empty());
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let seen_after: Option<i64> = conn
        .query_row(
            "SELECT seen FROM artifacts WHERE id = ?",
            params![DOC_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(seen_after, Some(5));
}

#[test]
fn service_with_events_lifecycle_versions_and_retries() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    let html_src = r##"<!doctype html><html><head><script type="application/json" data-kettu-params>{"accent":{"type":"color","label":"Accent","value":"#2563eb"}}</script></head><body><p>Hello</p></body></html>"##;
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Initial",
        "sess-1",
        Some("document"),
        &[("document.md", b"# V1")],
        1,
        None,
        Some(1),
        None,
    );
    add_version(
        &conn,
        profile,
        DOC_ID,
        2,
        Some("document"),
        &[("document.md", b"# V2")],
        1,
        None,
        None,
    );
    seed_artifact(
        &conn,
        profile,
        WEB_ID,
        "/repo/proj",
        "Web",
        "sess-1",
        None,
        &[("index.html", html_src.as_bytes())],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];

    // Rename changing title emits `changed`; repeating same title emits nothing.
    let (_, ev) = service_with_events(
        profile,
        &json!({ "action": "rename", "id": DOC_ID, "title": "Updated" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev, vec![json!({ "event": "changed" })]);

    let (_, ev_noop) = service_with_events(
        profile,
        &json!({ "action": "rename", "id": DOC_ID, "title": "  Updated  " }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert!(ev_noop.is_empty());

    // restoreVersion commits v3 and emits `changed` + `version`; stale retry fails with conflict.
    let (res_rv, ev_rv) = service_with_events(
        profile,
        &json!({ "action": "restoreVersion", "id": DOC_ID, "version": 1, "baseVersion": 2 }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(res_rv["version"], 3);
    assert_eq!(
        ev_rv,
        vec![
            json!({ "event": "changed" }),
            json!({ "event": "version", "id": DOC_ID, "version": 3 }),
        ]
    );
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "restoreVersion", "id": DOC_ID, "version": 1, "baseVersion": 2 }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );

    // writeContent commits v4 and emits `changed` + `version`; stale retry fails with conflict.
    let (res_wc, ev_wc) = service_with_events(
        profile,
        &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 3, "text": "# V4" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(res_wc["version"], 4);
    assert_eq!(
        ev_wc,
        vec![
            json!({ "event": "changed" }),
            json!({ "event": "version", "id": DOC_ID, "version": 4 }),
        ]
    );
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 3, "text": "# Dup" }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );

    // editElement commits v2 and emits `changed` + `version`.
    let (insp, _) = service_with_events(
        profile,
        &json!({ "action": "inspectHtml", "id": WEB_ID, "version": 1, "path": "index.html" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let p_offset = insp["inspection"]["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "p")
        .unwrap()["offset"]
        .as_i64()
        .unwrap();
    let (res_ee, ev_ee) = service_with_events(
        profile,
        &json!({
            "action": "editElement",
            "id": WEB_ID,
            "baseVersion": 1,
            "path": "index.html",
            "offset": p_offset,
            "text": "World"
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(res_ee["version"], 2);
    assert_eq!(
        ev_ee,
        vec![
            json!({ "event": "changed" }),
            json!({ "event": "version", "id": WEB_ID, "version": 2 }),
        ]
    );

    // setParams commits v3 and emits `changed` + `version`; stale retry fails with conflict.
    let (res_sp, ev_sp) = service_with_events(
        profile,
        &json!({
            "action": "setParams",
            "id": WEB_ID,
            "baseVersion": 2,
            "path": "index.html",
            "values": { "accent": "#10b981" }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(res_sp["version"], 3);
    assert_eq!(
        ev_sp,
        vec![
            json!({ "event": "changed" }),
            json!({ "event": "version", "id": WEB_ID, "version": 3 }),
        ]
    );
    assert_eq!(
        service_with_events(
            profile,
            &json!({
                "action": "setParams",
                "id": WEB_ID,
                "baseVersion": 2,
                "path": "index.html",
                "values": { "accent": "#000000" }
            }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );

    // trash -> retry conflict -> restore -> retry conflict -> trash -> erase -> retry not_found.
    let (_, ev_trash) = service_with_events(
        profile,
        &json!({ "action": "trash", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev_trash, vec![json!({ "event": "changed" })]);
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "trash", "id": DOC_ID }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );

    let (_, ev_restore) = service_with_events(
        profile,
        &json!({ "action": "restore", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev_restore, vec![json!({ "event": "changed" })]);
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "restore", "id": DOC_ID }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );

    service_with_events(
        profile,
        &json!({ "action": "trash", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let (_, ev_erase) = service_with_events(
        profile,
        &json!({ "action": "erase", "id": DOC_ID, "confirm": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev_erase, vec![json!({ "event": "changed" })]);
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "erase", "id": DOC_ID, "confirm": true }),
            None,
            &projects,
            &[],
        ),
        Err("not_found")
    );
}

#[test]
fn service_with_events_comments_consents_and_stop_sync() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Doc",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Intro\n\nBody text.")],
        1,
        None,
        Some(1),
        None,
    );
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'files', 1700000000000)",
        params![DOC_ID],
    )
    .unwrap();
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];
    let expected_comment_ev = vec![json!({ "event": "comments", "id": DOC_ID })];

    let (c, ev) = service_with_events(
        profile,
        &json!({
            "action": "comment",
            "id": DOC_ID,
            "body": "Note 1",
            "anchor": { "offset": 0, "tag": "h1", "text": "Intro" }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let tid = c["thread"]["id"].as_str().unwrap().to_owned();
    assert_eq!(ev, expected_comment_ev);

    let (_, ev) = service_with_events(
        profile,
        &json!({ "action": "reply", "id": DOC_ID, "threadId": tid, "body": "Note 2" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev, expected_comment_ev);

    let (_, ev) = service_with_events(
        profile,
        &json!({
            "action": "markSent",
            "id": DOC_ID,
            "threadIds": [tid],
            "sessionId": "sess-1",
            "sentComments": [{ "threadId": tid, "comments": [{ "n": 0 }] }]
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev, expected_comment_ev);

    let (_, ev) = service_with_events(
        profile,
        &json!({ "action": "resolve", "id": DOC_ID, "threadId": tid, "resolved": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev, expected_comment_ev);

    let (_, ev) = service_with_events(
        profile,
        &json!({
            "action": "repin",
            "id": DOC_ID,
            "threadId": tid,
            "anchor": { "offset": 9, "tag": "p", "text": "Body text." }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev, expected_comment_ev);

    let (_, ev) = service_with_events(
        profile,
        &json!({ "action": "deleteCommentMessage", "id": DOC_ID, "threadId": tid, "commentN": 1 }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev, expected_comment_ev);
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "deleteCommentMessage", "id": DOC_ID, "threadId": tid, "commentN": 1 }),
            None,
            &projects,
            &[],
        ),
        Err("not_found")
    );

    let (_, ev) = service_with_events(
        profile,
        &json!({ "action": "deleteComment", "id": DOC_ID, "threadId": tid }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev, expected_comment_ev);
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "deleteComment", "id": DOC_ID, "threadId": tid }),
            None,
            &projects,
            &[],
        ),
        Err("not_found")
    );

    // revokeConsent emits `consentsChanged` only when a row was actually deleted.
    let (_, ev_revoke) = service_with_events(
        profile,
        &json!({ "action": "revokeConsent", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev_revoke, vec![json!({ "event": "consentsChanged" })]);
    let (_, ev_revoke_retry) = service_with_events(
        profile,
        &json!({ "action": "revokeConsent", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert!(ev_revoke_retry.is_empty());

    // stopSync emits `changed` (not `syncStopped`), and retrying returns conflict.
    fs::write(
        profile.join("state").join("artifact-project-files.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "synced": { DOC_ID: { "path": "docs/spec.md", "at": 1700000000000i64 } }
        }))
        .unwrap(),
    )
    .unwrap();
    let (_, ev_stop) = service_with_events(
        profile,
        &json!({ "action": "stopSync", "id": DOC_ID, "version": 1, "projectFile": "docs/spec.md" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ev_stop, vec![json!({ "event": "changed" })]);
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "stopSync", "id": DOC_ID, "version": 1, "projectFile": "docs/spec.md" }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );
}

#[test]
fn service_with_events_pre_commit_delegation_security_and_no_secret_leak() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    write_account(profile, "acct-secret-owner");

    seed_artifact(
        &conn,
        profile,
        DIAGRAM_ID,
        "/repo/proj",
        "Flow",
        "sess-1",
        Some("diagram"),
        &[(
            "diagram.json",
            br#"{"pages":[{"id":"p1","name":"V1","nodes":[],"edges":[]}]}"#,
        )],
        1,
        None,
        Some(1),
        Some("acct-secret-owner"),
    );
    add_version(
        &conn,
        profile,
        DIAGRAM_ID,
        2,
        Some("diagram"),
        &[(
            "diagram.json",
            br#"{"pages":[{"id":"p1","name":"V2","nodes":[],"edges":[]}]}"#,
        )],
        1,
        None,
        None,
    );
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Node Anchored",
        "sess-1",
        Some("document"),
        &[("document.md", b"# V1")],
        1,
        None,
        Some(1),
        Some("acct-secret-owner"),
    );
    conn.execute(
        "INSERT INTO artifact_threads (artifact_id, id, anchor, created_at) VALUES (?, ?, ?, 1700000000000)",
        params![
            DOC_ID,
            "thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
            r#"{"version":1,"path":"document.md","page":null,"offset":null,"tag":null,"text":"n1","missing":false,"nodes":["n1"]}"#
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO artifact_comments (artifact_id, thread_id, n, person, session_id, body, created_at)
         VALUES (?, ?, 0, 'owner', NULL, 'Comment on node', 1700000000000)",
        params![DOC_ID, "thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3"],
    )
    .unwrap();
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];

    // 1. restoreVersion on a diagram delegates BEFORE writing (head must stay at 2).
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "restoreVersion", "id": DIAGRAM_ID, "version": 1, "baseVersion": 2 }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let diagram_head: i64 = conn
        .query_row(
            "SELECT head FROM artifacts WHERE id = ?",
            params![DIAGRAM_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(diagram_head, 2);

    // 2. writeContent on an artifact with node-anchored comments delegates BEFORE writing (head stays 1).
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": "# V2" }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    let doc_head: i64 = conn
        .query_row(
            "SELECT head FROM artifacts WHERE id = ?",
            params![DOC_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(doc_head, 1);
    drop(conn);

    // 3. Responses and events must never leak account tokens, emails, or account IDs.
    let (listed, ev_list) =
        service_with_events(profile, &json!({ "action": "list" }), None, &projects, &[]).unwrap();
    let (renamed, ev_ren) = service_with_events(
        profile,
        &json!({ "action": "rename", "id": DOC_ID, "title": "Safe Title" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let wire_dump = serde_json::to_string(&json!([listed, ev_list, renamed, ev_ren])).unwrap();
    assert!(!wire_dump.contains("tok_test"));
    assert!(!wire_dump.contains("user@example.com"));
    assert!(!wire_dump.contains("acct-secret-owner"));

    // 4. Non-regular published-artifacts.json (directory) fails closed with needs_host.
    fs::create_dir(profile.join("published-artifacts.json")).unwrap();
    assert_eq!(
        service_with_events(profile, &json!({ "action": "list" }), None, &projects, &[]),
        Err("needs_host")
    );
    fs::remove_dir(profile.join("published-artifacts.json")).unwrap();

    // 5. Non-empty hot rollback journal fails closed with needs_host before writes.
    fs::write(profile.join("state").join("threads.db-journal"), b"hot").unwrap();
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "rename", "id": DOC_ID, "title": "Blocked" }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
    fs::remove_file(profile.join("state").join("threads.db-journal")).unwrap();

    // 6. Stray WAL sidecar without threads.db fails closed on revokeConsent.
    let stray_dir = tempdir().unwrap();
    fs::create_dir_all(stray_dir.path().join("state")).unwrap();
    fs::write(
        stray_dir.path().join("state").join("threads.db-wal"),
        b"wal",
    )
    .unwrap();
    assert_eq!(
        service_with_events(
            stray_dir.path(),
            &json!({ "action": "revokeConsent", "id": DOC_ID }),
            None,
            &projects,
            &[],
        ),
        Err("needs_host")
    );
}

#[test]
fn cloud_disabled_hides_account_artifacts_and_blocks_mutations() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    write_account(profile, "acct-a");
    write_sessions(profile);
    fs::write(
        profile.join("settings.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "cloud": { "enabled": false },
            "onboarding": { "done": true, "step": "agents" }
        }))
        .unwrap(),
    )
    .unwrap();

    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Unowned Local",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Local")],
        1,
        None,
        Some(1),
        None,
    );
    seed_artifact(
        &conn,
        profile,
        OWN_ACCT_ID,
        "/repo/proj",
        "Account A Private",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Secret A")],
        1,
        None,
        Some(1),
        Some("acct-a"),
    );
    seed_artifact(
        &conn,
        profile,
        TRASH_ID,
        "/repo/proj",
        "Account A Trashed",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Trashed A")],
        1,
        Some(1700000200000),
        Some(1),
        Some("acct-a"),
    );
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'files', 1700000000000)",
        params![DOC_ID],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'files', 1700000000000)",
        params![OWN_ACCT_ID],
    )
    .unwrap();
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];
    let sessions = vec![("sess-1".to_owned(), "s1".to_owned())];

    // List, hidden, and consents must behave as signed out (account_id = None).
    let list = service(
        profile,
        &json!({ "action": "list" }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    let item_ids: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(item_ids, vec![DOC_ID]);
    assert!(list["deleted"].as_array().unwrap().is_empty());
    let hidden_in_list: Vec<&str> = list["hiddenIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(hidden_in_list.len(), 2);
    assert!(hidden_in_list.contains(&OWN_ACCT_ID));
    assert!(hidden_in_list.contains(&TRASH_ID));
    assert_eq!(list["hiddenCount"], 2);

    let hidden = service(
        profile,
        &json!({ "action": "hidden" }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    let hidden_ids: Vec<&str> = hidden["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(hidden["count"], 2);
    assert!(hidden_ids.contains(&OWN_ACCT_ID));
    assert!(hidden_ids.contains(&TRASH_ID));

    let consents = service(
        profile,
        &json!({ "action": "consents" }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    let consent_ids: Vec<&str> = consents["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["artifactId"].as_str().unwrap())
        .collect();
    assert_eq!(consent_ids, vec![DOC_ID]);

    // Every direct read or mutation targeting acct-a artifacts must return not_found.
    for req in [
        json!({ "action": "read", "id": OWN_ACCT_ID }),
        json!({ "action": "rename", "id": OWN_ACCT_ID, "title": "Hijacked" }),
        json!({ "action": "trash", "id": OWN_ACCT_ID }),
        json!({ "action": "erase", "id": OWN_ACCT_ID, "confirm": true }),
        json!({ "action": "writeContent", "id": OWN_ACCT_ID, "baseVersion": 1, "text": "# Pwned" }),
        json!({ "action": "comment", "id": OWN_ACCT_ID, "body": "Probe" }),
        json!({ "action": "comments", "id": OWN_ACCT_ID }),
        json!({ "action": "revokeConsent", "id": OWN_ACCT_ID }),
        json!({ "action": "restore", "id": TRASH_ID }),
        json!({ "action": "erase", "id": TRASH_ID, "confirm": true }),
    ] {
        assert_eq!(
            service(profile, &req, None, &projects, &sessions),
            Err("not_found"),
            "expected not_found for {req}"
        );
    }

    // Verify no SQLite rows or consents were altered by rejected operations.
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let (title, head, deleted_at): (String, i64, Option<i64>) = conn
        .query_row(
            "SELECT title, head, deleted_at FROM artifacts WHERE id = ?",
            params![OWN_ACCT_ID],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(title, "Account A Private");
    assert_eq!(head, 1);
    assert_eq!(deleted_at, None);
    let consent_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifact_consents WHERE artifact_id = ?",
            params![OWN_ACCT_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(consent_count, 1);
    let trash_deleted_at: Option<i64> = conn
        .query_row(
            "SELECT deleted_at FROM artifacts WHERE id = ?",
            params![TRASH_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(trash_deleted_at, Some(1700000200000));
    drop(conn);

    // UTF-8 BOM-prefixed settings.json with cloud.enabled = false still isolates cleanly.
    let mut bom_json = vec![0xef, 0xbb, 0xbf];
    bom_json.extend_from_slice(br#"{"version":1,"cloud":{"enabled":false}}"#);
    fs::write(profile.join("settings.json"), bom_json).unwrap();
    assert_eq!(
        service(
            profile,
            &json!({ "action": "read", "id": OWN_ACCT_ID }),
            None,
            &projects,
            &sessions,
        ),
        Err("not_found")
    );

    // Matching Node's LiveSettings.cloud(), cloud.enabled = true exposes acct-a even
    // while onboarding is still unfinished.
    fs::write(
        profile.join("settings.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "cloud": { "enabled": true },
            "onboarding": { "done": false, "step": "welcome" }
        }))
        .unwrap(),
    )
    .unwrap();
    let list_on = service(
        profile,
        &json!({ "action": "list" }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    let on_ids: Vec<&str> = list_on["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert!(on_ids.contains(&DOC_ID));
    assert!(on_ids.contains(&OWN_ACCT_ID));
    assert_eq!(list_on["hiddenCount"], 0);
}

#[test]
fn invalid_or_unread_settings_fails_closed_before_artifact_access() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    write_account(profile, "acct-a");
    seed_artifact(
        &conn,
        profile,
        OWN_ACCT_ID,
        "/repo/proj",
        "Account A Private",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Secret A")],
        1,
        None,
        Some(1),
        Some("acct-a"),
    );
    drop(conn);

    let projects = vec![("/repo/proj".to_owned(), "p1".to_owned())];
    let bad_settings: &[&[u8]] = &[
        br#"{"version":1,"unread":true}"#,
        br#"{"version":2,"cloud":{"enabled":true}}"#,
        br#"{"cloud":{"enabled":false}}"#,
        br#"{"version":1,"cloud":null}"#,
        br#"{"version":1,"cloud":{"enabled":"false"}}"#,
        br#"{"version":1,"general":null}"#,
        br#"{invalid-json"#,
    ];

    for payload in bad_settings {
        fs::write(profile.join("settings.json"), payload).unwrap();
        assert_eq!(
            service(profile, &json!({ "action": "list" }), None, &projects, &[]),
            Err("needs_host")
        );
        assert_eq!(
            service(
                profile,
                &json!({ "action": "erase", "id": OWN_ACCT_ID, "confirm": true }),
                None,
                &projects,
                &[],
            ),
            Err("needs_host")
        );
    }

    // Artifact must remain untouched after every fail-closed rejection.
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifacts WHERE id = ?",
            params![OWN_ACCT_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(exists, 1);
}
