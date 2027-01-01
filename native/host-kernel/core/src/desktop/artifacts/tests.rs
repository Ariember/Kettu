use std::fs;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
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
  CREATE TABLE artifact_data (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    collection  TEXT NOT NULL,
    doc_id      TEXT NOT NULL,
    json        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    version     INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, collection, doc_id)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE artifact_data_totals (
    artifact_id TEXT PRIMARY KEY REFERENCES artifacts (id) ON DELETE CASCADE,
    bytes       INTEGER NOT NULL,
    seq         INTEGER NOT NULL
  ) STRICT;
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

    // Legacy unclaimed Kettu owner in published-artifacts.json enforces ownership natively.
    fs::write(
        profile.join("published-artifacts.json"),
        serde_json::to_vec(&json!({
            "version": 2,
            "published": [{ "target": "kettu", "id": DOC_ID, "accountId": "acct-2" }]
        }))
        .unwrap(),
    )
    .unwrap();
    let after_legacy = service(
        profile,
        &json!({ "action": "list" }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    let after_ids: Vec<&str> = after_legacy["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert!(!after_ids.contains(&DOC_ID));
    assert!(
        after_legacy["hiddenIds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == DOC_ID)
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "read", "id": DOC_ID }),
            None,
            &projects,
            &sessions,
        ),
        Err("not_found")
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

    // Diagram rendering works natively in Rust.
    let diag = service(
        profile,
        &json!({ "action": "read", "id": DIAGRAM_ID }),
        None,
        &projects,
        &sessions,
    )
    .unwrap();
    assert_eq!(diag["detail"]["content"]["kind"], "diagram");
    let diag_pages = diag["detail"]["content"]["pages"].as_array().unwrap();
    assert_eq!(diag_pages.len(), 1);
    assert!(
        diag_pages[0]["light"]
            .as_str()
            .unwrap()
            .starts_with("<svg ")
    );
    assert!(diag_pages[0]["dark"].as_str().unwrap().starts_with("<svg "));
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
    let written_embed = service(
        profile,
        &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": format!("![d](kettu://artifact/{DIAGRAM_ID})") }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(written_embed["version"], 2);
    let written = service(
        profile,
        &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 2, "text": "# Updated\n\nClean text" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(written["version"], 3);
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
    // Active sync allows native writeContent and advances version.
    let synced_write = service(
        profile,
        &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": "# New" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(synced_write["version"], 2);
    // Unauthorized project rejected on stopSync.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "stopSync", "id": DOC_ID, "version": 2, "projectFile": "docs/spec.md" }),
            None,
            &[],
            &[],
        ),
        Err("project_unavailable")
    );
    let stopped = service(
        profile,
        &json!({ "action": "stopSync", "id": DOC_ID, "version": 2, "projectFile": "docs/spec.md" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(stopped["stoppedPath"], "docs/spec.md");
    assert!(stopped["items"][0]["projectFile"].is_null());
}

#[test]
fn validation_and_schema_guards_before_writes() {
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

    // Office conversion uses the same project capability as local files.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "officeSummary", "projectPath": "/repo/proj", "path": "a.docx" }),
            None,
            &projects,
            &[],
        ),
        Err("project_unavailable")
    );
    let docx = service(
        profile,
        &json!({ "action": "export", "id": DOC_ID, "version": 1, "format": "docx" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    check_office_package(&docx, "word/document.xml");
    let frame = service(
        profile,
        &json!({ "action": "openFrame", "id": DOC_ID, "theme": "dark", "locale": "en" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(frame["action"], "openFrame");
    assert_eq!(frame["kind"], "document");
    assert_eq!(frame["bridgeToken"].as_str().unwrap().len(), 64);
    assert!(
        frame["document"]
            .as_str()
            .unwrap()
            .contains("Content-Security-Policy")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "openOfficeFile", "projectPath": "/repo/proj", "path": "a.docx", "sync": false }),
            None,
            &projects,
            &[],
        ),
        Err("project_unavailable")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "saveToProject", "id": DOC_ID, "version": 1, "path": "docs/a.md" }),
            None,
            &projects,
            &[],
        ),
        Err("project_unavailable")
    );
    // Schema mismatch fails closed with request_failed.
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    conn.execute_batch("PRAGMA user_version = 19;").unwrap();
    drop(conn);
    assert_eq!(
        service(profile, &json!({ "action": "list" }), None, &projects, &[]),
        Err("request_failed")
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

    // `sample` consent lists and revokes natively without sidecar fallback.
    let listed_consents = service(
        profile,
        &json!({ "action": "consents" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(listed_consents["rows"].as_array().unwrap().len(), 2);
    let revoked_doc = service(
        profile,
        &json!({ "action": "revokeConsent", "id": DOC_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(revoked_doc["rows"].as_array().unwrap().len(), 1);
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifact_consents WHERE artifact_id = ?",
            params![DOC_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
    drop(conn);

    // Non-empty running-sessions.json does not block native local artifact reads.
    fs::write(
        profile.join("state").join("running-sessions.json"),
        serde_json::to_vec(&json!({ "version": 1, "sessions": ["sess-1"] })).unwrap(),
    )
    .unwrap();
    let listed_while_running =
        service(profile, &json!({ "action": "list" }), None, &projects, &[]).unwrap();
    assert_eq!(listed_while_running["action"], "list");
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

    // 1. restoreVersion on a diagram succeeds natively and advances head to 3.
    let (restored_diag, restored_ev) = service_with_events(
        profile,
        &json!({ "action": "restoreVersion", "id": DIAGRAM_ID, "version": 1, "baseVersion": 2 }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(restored_diag["version"], 3);
    assert_eq!(restored_diag["detail"]["content"]["kind"], "diagram");
    assert_eq!(
        restored_ev,
        vec![
            json!({ "event": "changed" }),
            json!({ "event": "version", "id": DIAGRAM_ID, "version": 3 }),
        ]
    );
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    let diagram_head: i64 = conn
        .query_row(
            "SELECT head FROM artifacts WHERE id = ?",
            params![DIAGRAM_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(diagram_head, 3);

    // 2. writeContent on an artifact with node-anchored comments succeeds and re-anchors threads.
    let (written_doc, _) = service_with_events(
        profile,
        &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": "# V2" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(written_doc["version"], 2);
    let doc_head: i64 = conn
        .query_row(
            "SELECT head FROM artifacts WHERE id = ?",
            params![DOC_ID],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(doc_head, 2);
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

    // 4. Non-regular published-artifacts.json (directory) fails closed with request_failed.
    fs::create_dir(profile.join("published-artifacts.json")).unwrap();
    assert_eq!(
        service_with_events(profile, &json!({ "action": "list" }), None, &projects, &[]),
        Err("request_failed")
    );
    fs::remove_dir(profile.join("published-artifacts.json")).unwrap();

    // 5. Non-empty hot rollback journal fails closed with request_failed before writes.
    fs::write(profile.join("state").join("threads.db-journal"), b"hot").unwrap();
    assert_eq!(
        service_with_events(
            profile,
            &json!({ "action": "rename", "id": DOC_ID, "title": "Blocked" }),
            None,
            &projects,
            &[],
        ),
        Err("request_failed")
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
        Err("request_failed")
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
            Err("request_failed")
        );
        assert_eq!(
            service(
                profile,
                &json!({ "action": "erase", "id": OWN_ACCT_ID, "confirm": true }),
                None,
                &projects,
                &[],
            ),
            Err("request_failed")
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

fn check_office_package(response: &serde_json::Value, entry: &str) {
    assert_eq!(response["status"], "ready");
    let bytes = STANDARD
        .decode(response["base64"].as_str().unwrap())
        .unwrap();
    let mut package = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    assert!(package.by_name("[Content_Types].xml").unwrap().size() > 0);
    assert!(package.by_name(entry).unwrap().size() > 0);
}

#[test]
fn export_local_text_binary_bundles_pdf_and_delegations() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);

    let png = make_png(12, 8, false);
    let pdf_bytes = b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n%%EOF\n";

    // Single-file HTML web artifact.
    seed_artifact(
        &conn,
        profile,
        WEB_ID,
        "/repo/proj",
        "Report: Q4?",
        "sess-1",
        None,
        &[(
            "index.html",
            b"<!doctype html><html><body><h1>Hello</h1></body></html>",
        )],
        1,
        None,
        Some(1),
        None,
    );
    // Multi-file HTML + binary PNG + binary PDF bundle.
    seed_artifact(
        &conn,
        profile,
        CANVAS_ID,
        "/repo/proj",
        "Bundle App",
        "sess-1",
        None,
        &[
            (
                "index.html",
                b"<!doctype html><html><body>Bundle</body></html>",
            ),
            ("assets/logo.png", &png),
            ("docs/handout.pdf", pdf_bytes),
        ],
        1,
        None,
        Some(1),
        None,
    );
    // Document with no images -> single md export; v2 adds image -> bundle export; v3 adds kettu:// -> operation_restricted.
    seed_artifact(
        &conn,
        profile,
        DOC_ID,
        "/repo/proj",
        "Design Doc",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Design\n\nPlain text.")],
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
            ("document.md", b"# Design\n\n![Chart](images/chart.png)"),
            ("images/chart.png", &png),
        ],
        1,
        None,
        None,
    );
    let diagram_md = format!("# Design\n\n![Flow](kettu://artifact/{DIAGRAM_ID})");
    add_version(
        &conn,
        profile,
        DOC_ID,
        3,
        Some("document"),
        &[("document.md", diagram_md.as_bytes())],
        1,
        None,
        None,
    );
    // Sheet with hidden row, hidden column, formula, and formula-trigger string cell.
    seed_artifact(
        &conn,
        profile,
        SHEET_ID,
        "/repo/proj",
        "Budget",
        "sess-1",
        Some("sheet"),
        &[(
            "workbook.json",
            br#"{"sheets":[{"name":"Q4","cells":{"A1":"Item","B1":"Secret","C1":"Amount","A2":{"v":"=cmd"},"B2":"skip","C2":42,"A3":"HiddenRow","C3":99,"A4":"Total","C4":{"f":"=SUM(C2:C3)","v":141}},"hiddenRows":["3"],"hiddenColumns":["B"]}]}"#,
        )],
        1,
        None,
        Some(1),
        None,
    );
    // Diagram with nodes, lane, edge, color.
    seed_artifact(
        &conn,
        profile,
        DIAGRAM_ID,
        "/repo/proj",
        "Architecture",
        "sess-1",
        Some("diagram"),
        &[(
            "diagram.json",
            br#"{"pages":[{"id":"main","name":"Main Flow","direction":"down","nodes":[{"id":"lane1","shape":"lane","text":"Core"},{"id":"start","shape":"start-end","text":"Start","lane":"lane1","color":"blue"},{"id":"end","shape":"step","text":"Finish","lane":"lane1"}],"edges":[{"from":"start","to":"end","text":"go"}]}]}"#,
        )],
        1,
        None,
        Some(1),
        None,
    );
    // Artifact with disallowed executable file in bundle.
    seed_artifact(
        &conn,
        profile,
        OWN_ACCT_ID,
        "/repo/proj",
        "Unsafe Bundle",
        "sess-1",
        None,
        &[
            ("index.html", b"<html><body>hi</body></html>"),
            ("scripts/run.sh", b"#!/bin/sh\necho hi\n"),
        ],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    // 1. Single-file HTML export.
    let html_exp = service(
        profile,
        &json!({ "action": "export", "id": WEB_ID, "version": 1, "format": "html" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(html_exp["status"], "ready");
    assert_eq!(html_exp["extension"], "html");
    assert_eq!(html_exp["suggestedName"], "Report Q4.html");
    let html_decoded = STANDARD
        .decode(html_exp["base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        html_decoded,
        b"<!doctype html><html><body><h1>Hello</h1></body></html>"
    );

    // 2. Multi-file HTML bundle export preserves binary PNG and binary PDF.
    let bundle_exp = service(
        profile,
        &json!({ "action": "export", "id": CANVAS_ID, "version": 1, "format": "html" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(bundle_exp["status"], "ready_bundle");
    assert_eq!(bundle_exp["suggestedFolder"], "Bundle App");
    let bfiles = bundle_exp["files"].as_array().unwrap();
    assert_eq!(bfiles.len(), 3);
    let pdf_entry = bfiles
        .iter()
        .find(|f| f["path"] == "docs/handout.pdf")
        .unwrap();
    assert_eq!(
        STANDARD
            .decode(pdf_entry["base64"].as_str().unwrap())
            .unwrap(),
        pdf_bytes
    );

    // readFile on stored binary PDF returns application/pdf and exact bytes.
    let read_pdf = service(
        profile,
        &json!({ "action": "readFile", "id": CANVAS_ID, "version": 1, "path": "docs/handout.pdf" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(read_pdf["type"], "application/pdf");
    assert_eq!(
        STANDARD
            .decode(read_pdf["base64"].as_str().unwrap())
            .unwrap(),
        pdf_bytes
    );

    // Disallowed executable extension in bundle is rejected.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": OWN_ACCT_ID, "version": 1, "format": "html" }),
            None,
            &[],
            &[],
        ),
        Err("request_failed")
    );

    // 3. Markdown export: single file v1, binary image bundle v2, kettu:// diagram v3 -> operation_restricted.
    let md_v1 = service(
        profile,
        &json!({ "action": "export", "id": DOC_ID, "version": 1, "format": "md" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(md_v1["status"], "ready");
    assert_eq!(md_v1["suggestedName"], "Design Doc.md");
    assert_eq!(
        STANDARD.decode(md_v1["base64"].as_str().unwrap()).unwrap(),
        b"# Design\n\nPlain text."
    );

    let md_v2 = service(
        profile,
        &json!({ "action": "export", "id": DOC_ID, "version": 2, "format": "md" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(md_v2["status"], "ready_bundle");
    let md_files = md_v2["files"].as_array().unwrap();
    assert_eq!(md_files.len(), 2);
    let img_entry = md_files
        .iter()
        .find(|f| f["path"] == "images/chart.png")
        .unwrap();
    assert_eq!(
        STANDARD
            .decode(img_entry["base64"].as_str().unwrap())
            .unwrap(),
        png
    );

    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": DOC_ID, "version": 3, "format": "md" }),
            None,
            &[],
            &[],
        ),
        Err("operation_restricted")
    );

    // 4. CSV export respects hidden rows/columns and escapes formula-trigger text.
    let csv_exp = service(
        profile,
        &json!({ "action": "export", "id": SHEET_ID, "version": 1, "format": "csv", "sheet": 0 }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(csv_exp["status"], "ready");
    assert_eq!(csv_exp["suggestedName"], "Budget.csv");
    let csv_text = String::from_utf8(
        STANDARD
            .decode(csv_exp["base64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(csv_text, "\u{feff}Item,Amount\r\n'=cmd,42\r\nTotal,141\r\n");

    // Out-of-bounds sheet index and null sheet rejected.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": SHEET_ID, "version": 1, "format": "csv", "sheet": 2 }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": SHEET_ID, "version": 1, "format": "csv", "sheet": null }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );

    // 5. Mermaid export locally; SVG validates page index then delegates; PDF rejected as invalid_request.
    let mmd_exp = service(
        profile,
        &json!({ "action": "export", "id": DIAGRAM_ID, "version": 1, "format": "mmd", "sheet": 0 }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(mmd_exp["status"], "ready");
    let mmd_text = String::from_utf8(
        STANDARD
            .decode(mmd_exp["base64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(mmd_text.contains("flowchart TB"));
    assert!(mmd_text.contains("subgraph lane1[\"Core\"]"));
    assert!(mmd_text.contains("start -->|\"go\"| n_end"));

    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": DIAGRAM_ID, "version": 1, "format": "svg", "sheet": 3 }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );
    let svg_exp = service(
        profile,
        &json!({ "action": "export", "id": DIAGRAM_ID, "version": 1, "format": "svg", "sheet": 0 }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(svg_exp["status"], "ready");
    assert_eq!(svg_exp["extension"], "svg");
    let svg_text = String::from_utf8(
        STANDARD
            .decode(svg_exp["base64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(svg_text.starts_with("<svg "));
    assert!(svg_text.contains("Core"));
    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": DOC_ID, "version": 1, "format": "pdf" }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );
    let xlsx = service(
        profile,
        &json!({ "action": "export", "id": SHEET_ID, "version": 1, "format": "xlsx" }),
        None,
        &[],
        &[],
    )
    .unwrap();
    check_office_package(&xlsx, "xl/worksheets/sheet1.xml");
    assert_eq!(
        service(
            profile,
            &json!({ "action": "export", "id": SHEET_ID, "version": 1, "format": "docx" }),
            None,
            &[],
            &[],
        ),
        Err("operation_restricted")
    );
}

#[test]
fn write_content_slides_sheet_diagram_and_format_guards() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);
    let png = make_png(16, 16, false);

    seed_artifact(
        &conn,
        profile,
        SLIDES_ID,
        "/repo/proj",
        "Deck",
        "sess-1",
        Some("slides"),
        &[
            (
                "slides.json",
                br#"{"title":"Deck","slides":[{"layout":"title","title":"V1"}]}"#,
            ),
            ("images/pic.png", &png),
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
        "Sheet",
        "sess-1",
        Some("sheet"),
        &[(
            "workbook.json",
            br#"{"sheets":[{"name":"Data","cells":{"A1":"X","B1":1}}]}"#,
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
        "Flow",
        "sess-1",
        Some("diagram"),
        &[(
            "diagram.json",
            br#"{"pages":[{"id":"p1","name":"One","nodes":[],"edges":[]}]}"#,
        )],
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
        "Spaced Image Doc",
        "sess-1",
        Some("document"),
        &[("document.md", b"# Init"), ("images/my photo.png", &png)],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    // 1. Slides writeContent validates deck & image references.
    assert_eq!(
        service(
            profile,
            &json!({
                "action": "writeContent",
                "id": SLIDES_ID,
                "baseVersion": 1,
                "text": r#"{"slides":[{"layout":"image","image":"images/missing.png","alt":"Missing"}]}"#
            }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );
    let (slides_v2, ev_s) = service_with_events(
        profile,
        &json!({
            "action": "writeContent",
            "id": SLIDES_ID,
            "baseVersion": 1,
            "text": r#"{"title":"Deck","aspect":"16:9","slides":[{"layout":"title","title":"V2"},{"layout":"image","image":"images/pic.png","alt":"Chart"}]}"#
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(slides_v2["version"], 2);
    assert_eq!(slides_v2["detail"]["content"]["totalSlides"], 2);
    assert_eq!(
        ev_s,
        vec![
            json!({ "event": "changed" }),
            json!({ "event": "version", "id": SLIDES_ID, "version": 2 }),
        ]
    );

    // 2. Sheet writeContent rejects overlapping merges, accepts valid workbook update.
    assert_eq!(
        service(
            profile,
            &json!({
                "action": "writeContent",
                "id": SHEET_ID,
                "baseVersion": 1,
                "text": r#"{"sheets":[{"name":"Data","cells":{"A1":1},"merges":["A1:B2","B2:C3"]}]}"#
            }),
            None,
            &[],
            &[],
        ),
        Err("invalid_request")
    );
    let (sheet_v2, ev_sh) = service_with_events(
        profile,
        &json!({
            "action": "writeContent",
            "id": SHEET_ID,
            "baseVersion": 1,
            "text": r#"{"sheets":[{"name":"Data","cells":{"A1":"X","B1":2,"B2":{"f":"=B1*10","v":20}}}]}"#
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(sheet_v2["version"], 2);
    assert_eq!(
        sheet_v2["detail"]["content"]["sheets"][0]["rows"][1][1],
        "20"
    );
    assert_eq!(
        ev_sh,
        vec![
            json!({ "event": "changed" }),
            json!({ "event": "version", "id": SHEET_ID, "version": 2 }),
        ]
    );

    // 3. Diagram writeContent rejects bad JSON with invalid_entry even on stale baseVersion, and delegates valid JSON.
    assert_eq!(
        service(
            profile,
            &json!({ "action": "writeContent", "id": DIAGRAM_ID, "baseVersion": 99, "text": "{}" }),
            None,
            &[],
            &[],
        ),
        Err("invalid_entry")
    );
    let diag_v2 = service(
        profile,
        &json!({
            "action": "writeContent",
            "id": DIAGRAM_ID,
            "baseVersion": 1,
            "text": r#"{"pages":[{"id":"p1","name":"Updated","nodes":[],"edges":[]}]}"#
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(diag_v2["version"], 2);
    assert_eq!(diag_v2["detail"]["content"]["kind"], "diagram");

    // 4. Angle-bracketed image path with space works in document writeContent.
    let doc_v2 = service(
        profile,
        &json!({
            "action": "writeContent",
            "id": DOC_ID,
            "baseVersion": 1,
            "text": "# Init\n\n![Photo](<images/my photo.png>)"
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(doc_v2["version"], 2);

    // 5. Unknown future format version fails with operation_restricted before writing.
    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    conn.execute(
        "UPDATE artifact_types SET format = 2 WHERE artifact_id = ? AND n = 2",
        params![DOC_ID],
    )
    .unwrap();
    drop(conn);
    assert_eq!(
        service(
            profile,
            &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 2, "text": "# V3" }),
            None,
            &[],
            &[],
        ),
        Err("operation_restricted")
    );
}

#[test]
fn save_to_project_markdown_binary_images_and_sync_lifecycle() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project_dir = dir.path().join("repo");
    fs::create_dir_all(&project_dir).unwrap();
    let proj_str = project_dir.to_string_lossy().to_string();

    let conn = init_db(&profile);
    let png = make_png(10, 10, false);
    let md_src = "# Spec\n\n![Arch](images/arch.png)\n\n```md\n![Example](images/arch.png)\n```\n";
    seed_artifact(
        &conn,
        &profile,
        DOC_ID,
        &proj_str,
        "Spec",
        "sess-1",
        Some("document"),
        &[
            ("document.md", md_src.as_bytes()),
            ("images/arch.png", &png),
        ],
        1,
        None,
        Some(1),
        None,
    );
    let kettu_md = format!("# Embedded\n\n![Diag](kettu://artifact/{DIAGRAM_ID})");
    seed_artifact(
        &conn,
        &profile,
        OWN_ACCT_ID,
        &proj_str,
        "Embedded",
        "sess-1",
        Some("document"),
        &[("document.md", kettu_md.as_bytes())],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    // Unauthorized project refused before touching disk.
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "saveToProject", "id": DOC_ID, "version": 1, "path": "docs/spec.md", "sync": true }),
            None,
            &[],
            &[],
        ),
        Err("project_unavailable")
    );

    // Embedded kettu:// diagram rejects saveToProject before writing anything.
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "saveToProject", "id": OWN_ACCT_ID, "version": 1, "path": "docs/emb.md", "sync": false }),
            None,
            &projects,
            &[],
        ),
        Err("operation_restricted")
    );
    assert!(!project_dir.join("docs").join("emb.md").exists());

    // Save document with binary image and sync enabled.
    let (saved, ev) = service_with_events(
        &profile,
        &json!({
            "action": "saveToProject",
            "id": DOC_ID,
            "version": 1,
            "path": "docs/spec.md",
            "sync": true,
            "replace": false
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(saved["action"], "saveToProject");
    assert_eq!(saved["path"], "docs/spec.md");
    assert_eq!(saved["sync"], true);
    assert_eq!(ev, vec![json!({ "event": "changed" })]);
    let saved_item = saved["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == DOC_ID)
        .unwrap();
    assert_eq!(saved_item["projectFile"], "docs/spec.md");

    // Verify saved Markdown rewrote inline image path but preserved fenced code block.
    let on_disk_md = fs::read_to_string(project_dir.join("docs").join("spec.md")).unwrap();
    assert!(on_disk_md.contains("![Arch](images/spec/arch.png)"));
    assert!(on_disk_md.contains("```md\n![Example](images/arch.png)\n```"));
    // Verify binary PNG image bytes were copied faithfully.
    let on_disk_png = fs::read(
        project_dir
            .join("docs")
            .join("images")
            .join("spec")
            .join("arch.png"),
    )
    .unwrap();
    assert_eq!(on_disk_png, png);

    // Non-replace save over existing file returns conflict.
    assert_eq!(
        service(
            &profile,
            &json!({
                "action": "saveToProject",
                "id": DOC_ID,
                "version": 1,
                "path": "docs/spec.md",
                "sync": false,
                "replace": false
            }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );

    // Active sync writes new version and syncs updated Markdown to disk natively.
    let synced_v2 = service(
        &profile,
        &json!({ "action": "writeContent", "id": DOC_ID, "baseVersion": 1, "text": "# Changed" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(synced_v2["version"], 2);
    assert_eq!(
        fs::read_to_string(project_dir.join("docs").join("spec.md")).unwrap(),
        "# Changed"
    );

    // stopSync stops sync cleanly.
    let stopped = service(
        &profile,
        &json!({ "action": "stopSync", "id": DOC_ID, "version": 2, "projectFile": "docs/spec.md" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(stopped["stoppedPath"], "docs/spec.md");
}

#[test]
fn import_local_html_csv_multifile_binary_and_canvas_folders() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project_dir = dir.path().join("proj");
    let inputs_dir = dir.path().join("inputs");
    fs::create_dir_all(&project_dir).unwrap();
    fs::create_dir_all(&inputs_dir).unwrap();
    let proj_str = project_dir.to_string_lossy().to_string();

    let conn = init_db(&profile);
    drop(conn);
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    // 1. Single HTML file import (no project -> isolated scratch folder).
    let html_file = inputs_dir.join("landing.html");
    fs::write(
        &html_file,
        b"<!doctype html><html><head><title>Landing &amp; Co</title></head><body><h1>Hi</h1></body></html>",
    )
    .unwrap();
    let (imp_html, ev_html) = service_with_events(
        &profile,
        &json!({ "action": "import", "path": html_file.to_string_lossy() }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(imp_html["status"], "imported");
    assert_eq!(ev_html, vec![json!({ "event": "changed" })]);
    let html_id = imp_html["id"].as_str().unwrap().to_owned();
    let read_html = service(
        &profile,
        &json!({ "action": "read", "id": html_id }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(read_html["detail"]["title"], "Landing & Co");
    assert_eq!(read_html["detail"]["summary"]["scratch"], true);

    // 2. Single CSV file import into project -> typed sheet artifact.
    let csv_file = inputs_dir.join("metrics.csv");
    fs::write(&csv_file, b"Name,Score\nAlice,95\nBob,88\n").unwrap();
    let (imp_csv, _) = service_with_events(
        &profile,
        &json!({ "action": "import", "path": csv_file.to_string_lossy(), "project": proj_str }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(imp_csv["status"], "imported");
    let csv_id = imp_csv["id"].as_str().unwrap().to_owned();
    let read_csv = service(
        &profile,
        &json!({ "action": "read", "id": csv_id }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(read_csv["detail"]["summary"]["kind"], "sheet");
    assert_eq!(
        read_csv["detail"]["content"]["sheets"][0]["rows"][1],
        json!(["Alice", "95"])
    );

    // 3. Multi-file folder import with binary PNG & binary PDF preserved across readFile & export.
    let bundle_dir = inputs_dir.join("site-bundle");
    fs::create_dir_all(bundle_dir.join("docs")).unwrap();
    let png = make_png(6, 6, false);
    let pdf = b"%PDF-1.7\n%%EOF\n";
    fs::write(
        bundle_dir.join("index.html"),
        b"<!doctype html><html><body>Bundle</body></html>",
    )
    .unwrap();
    fs::write(bundle_dir.join("logo.png"), &png).unwrap();
    fs::write(bundle_dir.join("docs").join("spec.pdf"), pdf).unwrap();
    let (imp_bundle, _) = service_with_events(
        &profile,
        &json!({ "action": "import", "path": bundle_dir.to_string_lossy(), "project": proj_str }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(imp_bundle["status"], "imported");
    let bundle_id = imp_bundle["id"].as_str().unwrap().to_owned();
    let rf_pdf = service(
        &profile,
        &json!({ "action": "readFile", "id": bundle_id, "version": 1, "path": "docs/spec.pdf" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(rf_pdf["type"], "application/pdf");
    assert_eq!(
        STANDARD.decode(rf_pdf["base64"].as_str().unwrap()).unwrap(),
        pdf
    );

    // 4. Canvas folder import strips generated kettu-canvas-overview index.html.
    let canvas_dir = inputs_dir.join("my-canvas");
    fs::create_dir_all(&canvas_dir).unwrap();
    fs::write(
        canvas_dir.join("index.html"),
        b"<!doctype html><html><head><meta name=\"generator\" content=\"kettu-canvas-overview\"><title>My Canvas</title></head><body></body></html>",
    )
    .unwrap();
    fs::write(
        canvas_dir.join("canvas.json"),
        br#"{"format":1,"canvases":[{"id":"c1","name":"Main"}],"pages":[{"id":"p1","canvas":"c1","name":"Home","file":"home.html","x":0,"y":0,"width":1280,"height":800}]}"#,
    )
    .unwrap();
    fs::write(
        canvas_dir.join("home.html"),
        b"<!doctype html><html><body>Home</body></html>",
    )
    .unwrap();
    let (imp_canvas, _) = service_with_events(
        &profile,
        &json!({ "action": "import", "path": canvas_dir.to_string_lossy(), "project": proj_str }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(imp_canvas["status"], "imported");
    let canvas_id = imp_canvas["id"].as_str().unwrap().to_owned();
    let read_canvas = service(
        &profile,
        &json!({ "action": "read", "id": canvas_id }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(read_canvas["detail"]["summary"]["kind"], "canvas");
    assert_eq!(read_canvas["detail"]["title"], "My Canvas");
    assert!(
        !read_canvas["detail"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "index.html")
    );

    // Invalid input must leave the library unchanged.
    let empty_dir = inputs_dir.join("empty-dir");
    fs::create_dir_all(&empty_dir).unwrap();
    let (fail_no_idx, ev_fail) = service_with_events(
        &profile,
        &json!({ "action": "import", "path": empty_dir.to_string_lossy() }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(fail_no_idx["status"], "failed");
    assert_eq!(fail_no_idx["reason"], "no_index");
    assert!(ev_fail.is_empty());

    let bad_utf8 = inputs_dir.join("bad.html");
    fs::write(&bad_utf8, &[0xff, 0xfe, 0x00]).unwrap();
    let fail_utf8 = service(
        &profile,
        &json!({ "action": "import", "path": bad_utf8.to_string_lossy() }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(fail_utf8["status"], "failed");
    assert_eq!(fail_utf8["reason"], "not_utf8");

    let xlsx_file = inputs_dir.join("book.xlsx");
    fs::write(&xlsx_file, b"PK\x03\x04fake").unwrap();
    let unreadable = service(
        &profile,
        &json!({ "action": "import", "path": xlsx_file.to_string_lossy(), "project": proj_str }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(
        unreadable,
        json!({"action":"import","status":"failed","reason":"unreadable"})
    );

    let ghost_proj = dir.path().join("ghost-proj").to_string_lossy().to_string();
    let projects_with_ghost = vec![(ghost_proj.clone(), "p2".to_owned())];
    let fail_unavail = service(
        &profile,
        &json!({ "action": "import", "path": html_file.to_string_lossy(), "project": ghost_proj }),
        None,
        &projects_with_ghost,
        &[],
    )
    .unwrap();
    assert_eq!(fail_unavail["status"], "failed");
    assert_eq!(fail_unavail["reason"], "unavailable");
}

#[test]
fn office_csv_summary_open_save_back_and_conflict_guards() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project_dir = dir.path().join("proj");
    fs::create_dir_all(project_dir.join("data")).unwrap();
    let proj_str = project_dir.to_string_lossy().to_string();

    let conn = init_db(&profile);
    drop(conn);

    let csv_path = project_dir.join("data").join("sales.csv");
    fs::write(
        &csv_path,
        "\"Region\",Amount\n\"North\",100\n\"South\",200\n",
    )
    .unwrap();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    // 1. officeSummary on CSV works locally.
    let summary = service(
        &profile,
        &json!({ "action": "officeSummary", "projectPath": proj_str, "path": "data/sales.csv" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(summary["action"], "officeSummary");
    assert_eq!(summary["summary"]["format"], "csv");
    assert_eq!(summary["summary"]["rows"], 3);
    assert_eq!(summary["summary"]["columns"], 2);

    // 2. openOfficeFile imports CSV as sheet and links office file with sync: true.
    let (opened, ev_open) = service_with_events(
        &profile,
        &json!({ "action": "openOfficeFile", "projectPath": proj_str, "path": "data/sales.csv", "sync": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(opened["action"], "openOfficeFile");
    assert_eq!(ev_open, vec![json!({ "event": "changed" })]);
    let sheet_id = opened["id"].as_str().unwrap().to_owned();
    assert_eq!(opened["items"][0]["officeFile"]["format"], "csv");
    assert_eq!(opened["items"][0]["officeFile"]["sync"], true);

    // 3. stopSync turns off CSV office sync while keeping the link.
    let stopped = service(
        &profile,
        &json!({ "action": "stopSync", "id": sheet_id }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(stopped["stoppedPath"], "data/sales.csv");
    assert_eq!(stopped["items"][0]["officeFile"]["sync"], false);

    // 4. Edit sheet via writeContent -> v2, then saveBack preserves unchanged quotes & LF endings!
    service(
        &profile,
        &json!({
            "action": "writeContent",
            "id": sheet_id,
            "baseVersion": 1,
            "text": r#"{"sheets":[{"name":"sales","cells":{"A1":"Region","B1":"Amount","A2":"North","B2":150,"A3":"South","B3":200}}]}"#
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    let (saved_back, ev_sb) = service_with_events(
        &profile,
        &json!({ "action": "saveBack", "id": sheet_id, "version": 2, "sync": false, "ask": false }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(saved_back["action"], "saveBack");
    assert_eq!(saved_back["path"], "data/sales.csv");
    assert_eq!(saved_back["items"][0]["officeFile"]["ask"], false);
    assert_eq!(ev_sb, vec![json!({ "event": "changed" })]);
    let updated_csv = fs::read_to_string(&csv_path).unwrap();
    assert_eq!(
        updated_csv,
        "\"Region\",Amount\n\"North\",150\n\"South\",200\n"
    );

    // 5. External modification causes conflict on saveBack(replace=false), succeeds with replace=true.
    fs::write(
        &csv_path,
        "\"Region\",Amount\n\"North\",999\n\"South\",200\n\"East\",300\n",
    )
    .unwrap();
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "saveBack", "id": sheet_id, "version": 2, "replace": false }),
            None,
            &projects,
            &[],
        ),
        Err("conflict")
    );
    let replaced = service(
        &profile,
        &json!({ "action": "saveBack", "id": sheet_id, "version": 2, "replace": true }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(replaced["path"], "data/sales.csv");
    let after_replace = fs::read_to_string(&csv_path).unwrap();
    assert!(after_replace.contains("\"North\",150"));
    assert!(!after_replace.contains("East"));
}

#[test]
fn open_frame_serves_static_and_safe_interactive_html_and_delegates_browser() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let conn = init_db(profile);

    seed_artifact(
        &conn,
        profile,
        WEB_ID,
        "/repo/proj",
        "Static Card",
        "sess-1",
        None,
        &[(
            "index.html",
            b"<!doctype html><html><body><h1>Static</h1><p>Fast path</p></body></html>",
        )],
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
        "Interactive Counter",
        "sess-1",
        None,
        &[(
            "index.html",
            b"<!doctype html><html><body><button id=\"b\">+1</button><script>const el = document.getElementById('b'); el.addEventListener('click', () => { el.textContent = '2'; });</script></body></html>",
        )],
        1,
        None,
        Some(1),
        None,
    );
    seed_artifact(
        &conn,
        profile,
        OTHER_ACCT_ID,
        "/repo/proj",
        "Browser App",
        "sess-1",
        None,
        &[(
            "index.html",
            b"<!doctype html><html><body><script>fetch('/api')</script></body></html>",
        )],
        1,
        None,
        Some(1),
        None,
    );
    drop(conn);

    // 1. Static single-file HTML fast path.
    let static_frame = service(
        profile,
        &json!({
            "action": "openFrame",
            "id": WEB_ID,
            "inline": true,
            "preferStatic": true,
            "theme": "light",
            "locale": "en"
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(static_frame["action"], "openFrame");
    assert_eq!(static_frame["path"], "index.html");
    assert!(
        static_frame["staticHtml"]
            .as_str()
            .unwrap()
            .contains("Fast path")
    );
    assert!(static_frame.get("hasScript").is_none());

    // 2. Safe inline interactive HTML fast path.
    let interactive_frame = service(
        profile,
        &json!({
            "action": "openFrame",
            "id": OWN_ACCT_ID,
            "inline": true,
            "preferStatic": true,
            "theme": "dark",
            "locale": "zh"
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(interactive_frame["action"], "openFrame");
    assert_eq!(interactive_frame["hasScript"], true);

    // 3. Browser API (`fetch`) returns full sandboxed shell frame document natively.
    let fetch_frame = service(
        profile,
        &json!({
            "action": "openFrame",
            "id": OTHER_ACCT_ID,
            "inline": true,
            "preferStatic": true,
            "theme": "light",
            "locale": "en"
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(fetch_frame["action"], "openFrame");
    assert!(fetch_frame["staticHtml"].is_null());
    assert_eq!(fetch_frame["bridgeToken"].as_str().unwrap().len(), 64);

    // 4. Non-preferStatic or strict capability returns full sandboxed shell frame document natively.
    let full_frame = service(
        profile,
        &json!({
            "action": "openFrame",
            "id": WEB_ID,
            "inline": true,
            "preferStatic": false,
            "theme": "light",
            "locale": "en"
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(full_frame["action"], "openFrame");
    assert_eq!(full_frame["strict"], false);
    assert!(
        full_frame["document"]
            .as_str()
            .unwrap()
            .contains("kaf-frame")
    );

    let conn = Connection::open(profile.join("state").join("threads.db")).unwrap();
    conn.execute(
        "UPDATE artifact_runtime SET capabilities = '[\"files\"]' WHERE artifact_id = ? AND n = 1",
        params![WEB_ID],
    )
    .unwrap();
    drop(conn);
    let strict_frame = service(
        profile,
        &json!({
            "action": "openFrame",
            "id": WEB_ID,
            "inline": true,
            "preferStatic": true,
            "theme": "light",
            "locale": "en"
        }),
        None,
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(strict_frame["action"], "openFrame");
    assert_eq!(strict_frame["strict"], true);
    assert!(strict_frame["staticHtml"].is_null());
}

#[test]
fn validates_canvas_client_and_runtime_stream_before_dispatch() {
    let mut canvas = json!({
        "action": "canvasOps", "id": CANVAS_ID, "ops": [{}], "clientSeq": 1, "client": "local"
    });
    let mut runtime = json!({
        "action": "runtime", "artifactId": WEB_ID, "stream": "local",
        "message": {"v": 1, "id": "a", "kind": "cancel"}
    });
    for (request, key) in [(&mut canvas, "client"), (&mut runtime, "stream")] {
        assert!(super::parse::parse_request(request, &[]).is_ok());
        for invalid in [json!(null), json!(""), json!("bad\nkey"), json!(42)] {
            request[key] = invalid;
            assert_eq!(
                super::parse::parse_request(request, &[]).unwrap_err(),
                "invalid_request"
            );
        }
    }
}

#[test]
fn native_canvas_convert_ops_capture_runtime_consent_and_custom_scratch_import() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let project = dir.path().join("repo");
    let custom_scratch = dir.path().join("custom-scratch");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&custom_scratch).unwrap();
    fs::write(project.join("hello.txt"), "world").unwrap();
    let proj_str = project.to_string_lossy().to_string();
    let projects = vec![(proj_str.clone(), "p1".to_owned())];

    let conn = init_db(&profile);
    let legacy_html = "<!doctype html><html><head><title>Deck</title></head><body><div data-page=\"Home\" data-page-size=\"800x600\"><h1>A</h1></div><div data-page=\"Details\"><h1>B</h1></div></body></html>";
    seed_artifact(
        &conn,
        &profile,
        CANVAS_ID,
        &proj_str,
        "Legacy Canvas",
        "sess-1",
        None,
        &[("index.html", legacy_html.as_bytes())],
        2,
        None,
        Some(1),
        None,
    );
    seed_artifact(
        &conn,
        &profile,
        WEB_ID,
        &proj_str,
        "Runtime App",
        "sess-1",
        None,
        &[("index.html", b"<!doctype html><body><p>App</p></body>")],
        1,
        None,
        Some(1),
        None,
    );
    conn.execute(
        "UPDATE artifact_runtime SET capabilities = '[\"db\",\"files\",\"sample\"]' WHERE artifact_id = ? AND n = 1",
        params![WEB_ID],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'files', 100)",
        params![WEB_ID],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO artifact_consents (artifact_id, capability, granted_at) VALUES (?, 'sample', 100)",
        params![WEB_ID],
    )
    .unwrap();
    drop(conn);

    // 1. canvasConvert splits legacy multi-page index.html into canvas.json + per-page HTML.
    let (converted, conv_ev) = service_with_events(
        &profile,
        &json!({ "action": "canvasConvert", "id": CANVAS_ID }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(converted["action"], "canvasConvert");
    assert_eq!(converted["version"], 2);
    assert_eq!(converted["from"], 1);
    assert_eq!(converted["detail"]["content"]["kind"], "canvas");
    assert_eq!(
        converted["detail"]["content"]["pages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(conv_ev.len(), 2);

    // 2. canvasOps adds a sticky note and persists a new canvas version.
    let (ops_res, ops_ev) = service_with_events(
        &profile,
        &json!({
            "action": "canvasOps",
            "id": CANVAS_ID,
            "client": "gpui-1",
            "clientSeq": 1,
            "ops": [{
                "op": "add",
                "object": {
                    "type": "note",
                    "id": "note-1",
                    "kind": "sticky",
                    "x": 20,
                    "y": 30,
                    "width": 200,
                    "text": "Review layout"
                }
            }]
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(ops_res["action"], "canvasOps");
    assert_eq!(ops_res["seq"], 2);
    assert_eq!(ops_res["overview"]["notes"].as_array().unwrap().len(), 1);
    assert_eq!(ops_ev.len(), 2);

    // 3. prepareCapture builds an offline CSP-guarded capture document with thread versionInfo.
    let cap = service(
        &profile,
        &json!({
            "action": "prepareCapture",
            "id": WEB_ID,
            "thread": true,
            "version": 1,
            "theme": "dark",
            "locale": "en",
            "width": 640,
            "height": 480
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(cap["action"], "prepareCapture");
    assert_eq!(cap["width"], 640);
    assert_eq!(cap["versionInfo"]["version"], 1);
    assert!(
        cap["document"]
            .as_str()
            .unwrap()
            .contains("Content-Security-Policy")
    );

    // 4. runtime db set/get/list/delete and consented files read work natively; sample reports unsupported.
    let set_res = service(
        &profile,
        &json!({
            "action": "runtime",
            "artifactId": WEB_ID,
            "message": {
                "v": 1, "id": "r1", "kind": "call", "cap": "db", "op": "set",
                "args": { "collection": "items", "id": "a", "value": { "count": 1 } }
            }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(set_res["answer"]["ok"], true, "{}", set_res["answer"]);
    assert_eq!(set_res["answer"]["value"]["version"], 1);

    let get_res = service(
        &profile,
        &json!({
            "action": "runtime",
            "artifactId": WEB_ID,
            "message": {
                "v": 1, "id": "r2", "kind": "call", "cap": "db", "op": "get",
                "args": { "collection": "items", "id": "a" }
            }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(get_res["answer"]["value"]["value"]["count"], 1);

    let file_res = service(
        &profile,
        &json!({
            "action": "runtime",
            "artifactId": WEB_ID,
            "message": {
                "v": 1, "id": "r3", "kind": "call", "cap": "files", "op": "read",
                "args": { "path": "hello.txt" }
            }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(file_res["answer"]["ok"], true);
    assert_eq!(file_res["answer"]["value"]["text"], "world");

    let sample_res = service(
        &profile,
        &json!({
            "action": "runtime",
            "artifactId": WEB_ID,
            "message": { "v": 1, "id": "r4", "kind": "use", "cap": "sample" }
        }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(sample_res["answer"]["ok"], true);
    assert!(sample_res["answer"]["value"].is_null());

    // 5. Unknown consent requestId returns domain not_found.
    assert_eq!(
        service(
            &profile,
            &json!({ "action": "consent", "requestId": "missing-req", "allow": true }),
            None,
            &projects,
            &[],
        ),
        Err("not_found")
    );

    // 6. Custom scratchRoot settings resolve sampling agent name and support scratch imports.
    fs::write(
        profile.join("settings.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "general": {
                "defaultAgent": "codex",
                "scratchRoot": custom_scratch.to_string_lossy(),
                "scratchSessionSubdirs": true
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let consents = service(
        &profile,
        &json!({ "action": "consents" }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(consents["rows"][0]["agent"], "Codex");

    let import_html = dir.path().join("page.html");
    fs::write(
        &import_html,
        "<!doctype html><title>Custom Scratch</title><p>Hi</p>",
    )
    .unwrap();
    let imported = service(
        &profile,
        &json!({ "action": "import", "path": import_html.to_string_lossy(), "project": null }),
        None,
        &projects,
        &[],
    )
    .unwrap();
    assert_eq!(imported["status"], "imported");

    // 7. Active project-move marker fails closed with conflict.
    fs::write(
        profile.join("state").join("project-move-request.json"),
        b"{}",
    )
    .unwrap();
    assert_eq!(
        service(&profile, &json!({ "action": "list" }), None, &projects, &[]),
        Err("conflict")
    );
}
