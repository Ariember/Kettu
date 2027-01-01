use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::sensitive::is_sensitive_text_with_home;
use super::{
    DRAFTS_FILE_NAME, MAX_ITEM_BYTES, MAX_STASH_ITEMS, MAX_STORE_SESSIONS, ReturnedDrafts,
    has_session_draft, purge_drafts_store, purge_session, service,
};

fn settings_snapshot(restore_last_session: bool) -> Value {
    json!({
        "general": {
            "restoreLastSession": restore_last_session
        }
    })
}

fn session_row(
    id: &str,
    agent_id: &str,
    origin: &str,
    parent_id: Option<&str>,
    archived_at: Option<u64>,
) -> Value {
    let mut row = json!({
        "id": id,
        "agentId": agent_id,
        "acpSessionId": format!("acp-{id}"),
        "projectPath": "E:\\workspace\\demo",
        "title": null,
        "createdAt": 1_700_000_000_000u64,
        "updatedAt": 1_700_000_000_100u64,
        "lastViewedAt": null,
        "parentId": parent_id,
        "origin": origin,
        "description": null,
        "branch": null,
    });
    if let Some(at) = archived_at {
        row["archivedAt"] = json!(at);
    }
    row
}

fn write_sessions(profile: &Path, rows: Vec<Value>) {
    let state = profile.join("state");
    fs::create_dir_all(&state).expect("create state dir");
    let body = serde_json::to_string_pretty(&json!({
        "version": 1,
        "sessions": rows,
    }))
    .unwrap();
    fs::write(state.join("sessions.json"), body).expect("write sessions.json");
}

fn standard_profile() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    write_sessions(
        dir.path(),
        vec![
            session_row("sess-alpha", "claude-code", "user", None, None),
            session_row("sess-beta", "codex", "bot_main", None, None),
            session_row(
                "sess-archived",
                "claude-code",
                "user",
                None,
                Some(1_700_000_000_500),
            ),
            session_row(
                "sess-child",
                "claude-code",
                "subagent",
                Some("sess-alpha"),
                None,
            ),
            session_row("sess-fake", "fake-agent", "user", None, None),
            session_row("sess-fake-added", "fake-agent~1", "user", None, None),
            session_row("sess-routine", "codex", "routine", None, None),
            session_row("sess-bot-work", "codex", "bot_work", None, None),
            {
                let mut task = session_row("sess-task-ref", "codex", "user", None, None);
                task["task"] = json!({
                    "taskId": "t1",
                    "stepId": "s1",
                    "roundId": "r1"
                });
                task
            },
            {
                let mut side = session_row("sess-side", "codex", "user", None, None);
                side["side"] = json!({ "of": "sess-alpha" });
                side
            },
        ],
    );
    dir
}

#[test]
fn fresh_profile_without_drafts_file_loads_ts_equivalent_empty_state() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);

    let loaded = service(
        dir.path(),
        &cfg,
        Some("sess-alpha"),
        &json!({ "action": "load" }),
    )
    .expect("fresh load");
    assert_eq!(
        loaded,
        json!({
            "action": "load",
            "enabled": true,
            "draft": null,
            "stash": [],
        })
    );
    assert!(!dir.path().join(DRAFTS_FILE_NAME).exists());
}

#[test]
fn save_load_clear_and_cross_session_isolation() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);
    let store_path = dir.path().join(DRAFTS_FILE_NAME);

    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({
                "action": "save",
                "draft": "Draft for alpha",
                "stash": ["Stashed note 1", "  ", "Stashed note 2"],
            }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "Draft for beta",
                "stash": ["Beta stash"],
            }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );

    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({
            "action": "load",
            "enabled": true,
            "draft": "Draft for alpha",
            "stash": ["Stashed note 1", "Stashed note 2"],
        })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({
            "action": "load",
            "enabled": true,
            "draft": "Draft for beta",
            "stash": ["Beta stash"],
        })
    );

    // clearDraft clears only draft while keeping manual stash; second call returns false.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "clearDraft" })
        )
        .unwrap(),
        json!({ "action": "clearDraft", "cleared": true })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "clearDraft" })
        )
        .unwrap(),
        json!({ "action": "clearDraft", "cleared": false })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({
            "action": "load",
            "enabled": true,
            "draft": null,
            "stash": ["Stashed note 1", "Stashed note 2"],
        })
    );

    // Clearing a session with empty stash removes its entry; when last entry goes, file is deleted.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "", "stash": [] })
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );
    assert!(store_path.exists());
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({ "action": "save", "draft": "only beta", "stash": [] })
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({ "action": "clearDraft" })
        )
        .unwrap(),
        json!({ "action": "clearDraft", "cleared": true })
    );
    assert!(
        !store_path.exists(),
        "empty store should unlink composer-drafts.json"
    );
}

#[test]
fn slash_commands_and_size_caps_match_ts_without_resurrection() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);

    service(
        dir.path(),
        &cfg,
        Some("sess-alpha"),
        &json!({
            "action": "save",
            "draft": "Prior safe draft",
            "stash": [],
        }),
    )
    .unwrap();

    // Slash command clears prior draft (no resurrection) and keeps plain stash.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({
                "action": "save",
                "draft": "  /btw inspect logs",
                "stash": ["/compact", "Plain note"],
            }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "command" })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({
            "action": "load",
            "enabled": true,
            "draft": null,
            "stash": ["Plain note"],
        })
    );

    // >32 KiB item skipped with too_large, safe stash kept.
    let big = "a".repeat(MAX_ITEM_BYTES + 1);
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": big, "stash": ["Fits fine"] }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "too_large" })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({
            "action": "load",
            "enabled": true,
            "draft": null,
            "stash": ["Fits fine"],
        })
    );

    // >50 stash items capped to 50.
    let many: Vec<String> = (0..(MAX_STASH_ITEMS + 3))
        .map(|i| format!("item-{i}"))
        .collect();
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "ok", "stash": many }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "too_large" })
    );
    let loaded = service(
        dir.path(),
        &cfg,
        Some("sess-alpha"),
        &json!({ "action": "load" }),
    )
    .unwrap();
    assert_eq!(loaded["draft"], "ok");
    assert_eq!(loaded["stash"].as_array().unwrap().len(), MAX_STASH_ITEMS);

    // 128 KiB per-session total cap: 5 * 30 KiB keeps 4 (1 draft + 3 stash).
    let chunk = "x".repeat(30 * 1024);
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({
                "action": "save",
                "draft": chunk,
                "stash": [chunk, chunk, chunk, chunk],
            }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "too_large" })
    );
    let loaded_cap = service(
        dir.path(),
        &cfg,
        Some("sess-alpha"),
        &json!({ "action": "load" }),
    )
    .unwrap();
    assert_eq!(loaded_cap["draft"].as_str().unwrap().len(), 30 * 1024);
    assert_eq!(loaded_cap["stash"].as_array().unwrap().len(), 3);

    // Command skip priority beats too_large.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": big, "stash": ["/help", "safe"] }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "command" })
    );
}

#[test]
fn restore_disabled_never_reads_or_writes_disk() {
    let dir = standard_profile();
    let cfg = settings_snapshot(false);
    let store_path = dir.path().join(DRAFTS_FILE_NAME);
    // Even with a corrupt/obstacle entry on disk, restoreLastSession=false does not touch disk.
    fs::create_dir(&store_path).unwrap();

    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({ "action": "load", "enabled": false, "draft": null, "stash": [] })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "Memory only", "stash": ["S"] })
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "disabled" })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "clearDraft" })
        )
        .unwrap(),
        json!({ "action": "clearDraft", "cleared": false })
    );
}

#[test]
fn session_authorization_and_request_validation() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);

    // Unbound / unknown / side session -> session_not_started.
    assert_eq!(
        service(dir.path(), &cfg, None, &json!({ "action": "load" })),
        Err("session_not_started")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-missing"),
            &json!({ "action": "load" })
        ),
        Err("session_not_started")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-side"),
            &json!({ "action": "load" })
        ),
        Err("session_not_started")
    );

    // Archived -> session_closed.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-archived"),
            &json!({ "action": "load" })
        ),
        Err("session_closed")
    );

    // Child, fake-agent, routine, bot_work, task-ref -> operation_restricted.
    for restricted in [
        "sess-child",
        "sess-fake",
        "sess-fake-added",
        "sess-routine",
        "sess-bot-work",
        "sess-task-ref",
    ] {
        assert_eq!(
            service(
                dir.path(),
                &cfg,
                Some(restricted),
                &json!({ "action": "load" })
            ),
            Err("operation_restricted"),
            "session {restricted} should be restricted"
        );
    }

    // Request shape errors.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "delete" })
        ),
        Err("unsupported_op")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load", "extra": 1 })
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "bad\u{0000}nul", "stash": [] })
        ),
        Err("invalid_request")
    );

    // Relative profile path rejected.
    assert_eq!(
        service(
            Path::new("relative/profile"),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        ),
        Err("operation_restricted")
    );

    // Missing restoreLastSession in settings snapshot fails closed.
    assert_eq!(
        service(
            dir.path(),
            &json!({}),
            Some("sess-alpha"),
            &json!({ "action": "load" })
        ),
        Err("request_failed")
    );
}

#[test]
fn rich_drafts_persist_quotes_quoted_stash_and_computer_bindings() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);
    let store_path = dir.path().join(DRAFTS_FILE_NAME);

    // Full rich payload with quotes (including leading slash), quotedStash, and computerBindings.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({
                "action": "save",
                "draft": "Use [@Local] for checks",
                "stash": ["Keep [@Server]"],
                "quotes": [
                    {
                        "id": "q1",
                        "text": "/usr/local/bin/tool --check",
                        "entryId": "entry-42",
                        "start": 0,
                        "end": 27,
                        "turnNumber": 3
                    },
                    {
                        "id": "q1",
                        "text": "duplicate id ignored"
                    }
                ],
                "quotedStash": [
                    {
                        "text": "Compare on [@Worker]",
                        "quotes": [{ "id": "qs1", "text": "quoted snippet" }]
                    }
                ],
                "computerBindings": {
                    "[@Local]": null,
                    "[@Server]": "host-1",
                    "[@Worker]": "host-2",
                    "[@Unused]": "host-3"
                }
            }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );
    assert!(store_path.is_file());
    assert!(has_session_draft(dir.path(), "sess-alpha").unwrap());

    let loaded = service(
        dir.path(),
        &cfg,
        Some("sess-alpha"),
        &json!({ "action": "load" }),
    )
    .unwrap();
    assert_eq!(
        loaded,
        json!({
            "action": "load",
            "enabled": true,
            "draft": "Use [@Local] for checks",
            "stash": ["Keep [@Server]"],
            "quotes": [{
                "id": "q1",
                "text": "/usr/local/bin/tool --check",
                "entryId": "entry-42",
                "start": 0,
                "end": 27,
                "turnNumber": 3
            }],
            "quotedStash": [{
                "text": "Compare on [@Worker]",
                "quotes": [{ "id": "qs1", "text": "quoted snippet" }]
            }],
            "computerBindings": {
                "[@Local]": null,
                "[@Server]": "host-1",
                "[@Worker]": "host-2"
            }
        })
    );

    // clearDraft clears draft + quotes, preserves stash + quotedStash, and prunes bindings.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "clearDraft" })
        )
        .unwrap(),
        json!({ "action": "clearDraft", "cleared": true })
    );
    let after_clear = service(
        dir.path(),
        &cfg,
        Some("sess-alpha"),
        &json!({ "action": "load" }),
    )
    .unwrap();
    assert_eq!(
        after_clear,
        json!({
            "action": "load",
            "enabled": true,
            "draft": null,
            "stash": ["Keep [@Server]"],
            "quotedStash": [{
                "text": "Compare on [@Worker]",
                "quotes": [{ "id": "qs1", "text": "quoted snippet" }]
            }],
            "computerBindings": {
                "[@Server]": "host-1",
                "[@Worker]": "host-2"
            }
        })
    );

    // Quote-only draft is active and cleared cleanly by clearDraft.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "quotes": [{ "id": "q-beta", "text": "keep me" }]
            })
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );
    assert!(has_session_draft(dir.path(), "sess-beta").unwrap());
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({ "action": "clearDraft" })
        )
        .unwrap(),
        json!({ "action": "clearDraft", "cleared": true })
    );
    assert!(!has_session_draft(dir.path(), "sess-beta").unwrap());

    // Invalid quote / computerBindings shapes are rejected with invalid_request.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "hello",
                "stash": [],
                "quotes": [{ "id": "bad id!", "text": "quoted" }]
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "Use [@Local]",
                "stash": [],
                "computerBindings": { "not-a-marker": null }
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "Use [@Local]",
                "stash": [],
                "computerBindings": { "[@Local]": "sk-proj-canarySecretToken998877665544332211" }
            })
        ),
        Err("invalid_request")
    );

    // purge_session removes rich entries cleanly.
    assert!(purge_session(dir.path(), "sess-alpha").unwrap());
    assert!(!store_path.exists());
}

#[test]
fn sensitive_content_is_skipped_without_resurrection_and_never_leaks() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);
    let store_path = dir.path().join(DRAFTS_FILE_NAME);

    let secret_sk = "Use sk-proj-canarySecretToken998877665544332211 now";
    let secret_pem = "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----";
    let secret_bearer = "Authorization: Bearer supersecret1234";
    let secret_kv = "api_key=my_secret_value";
    let secret_url = "https://alice:hunter2@example.com/repo";
    let secret_jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.abcdefghij";

    for secret in [
        secret_sk,
        secret_pem,
        secret_bearer,
        secret_kv,
        secret_url,
        secret_jwt,
    ] {
        // Seed a prior safe draft to verify anti-resurrection when replaced by a sensitive draft.
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "Old safe draft", "stash": [] }),
        )
        .unwrap();

        assert_eq!(
            service(
                dir.path(),
                &cfg,
                Some("sess-alpha"),
                &json!({
                    "action": "save",
                    "draft": secret,
                    "stash": ["Safe kept stash", secret],
                    "computerBindings": { "[@Local]": null }
                })
            )
            .unwrap(),
            json!({ "action": "save", "saved": false, "skipped": "sensitive" }),
            "secret draft/stash must skip with sensitive: {secret}"
        );

        let disk = fs::read_to_string(&store_path).unwrap();
        assert!(
            !disk.contains("Old safe draft"),
            "old draft must not resurrect"
        );
        assert!(
            !disk.contains(secret),
            "secret must never be written to disk"
        );
        let loaded = service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" }),
        )
        .unwrap();
        assert_eq!(
            loaded,
            json!({
                "action": "load",
                "enabled": true,
                "draft": null,
                "stash": ["Safe kept stash"],
            })
        );
    }

    // Sensitive quote in quotedStash drops the whole entry without leaking.
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "quotedStash": [{
                    "text": "safe note",
                    "quotes": [{ "id": "q1", "text": secret_sk }]
                }]
            })
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "sensitive" })
    );
    assert!(!store_path.exists());

    // Home-directory path detection (plain, escaped, forward-slash, percent-encoded).
    assert!(is_sensitive_text_with_home(
        r"Look at C:\Users\Alice\notes.txt",
        Some(r"C:\Users\Alice"),
        true
    ));
    assert!(is_sensitive_text_with_home(
        "Look at c:/users/alice/notes.txt",
        Some(r"C:\Users\Alice"),
        true
    ));
    assert!(is_sensitive_text_with_home(
        "C%3a%5cUsers%5cAlice%5cfile",
        Some(r"C:\Users\Alice"),
        true
    ));
    assert!(is_sensitive_text_with_home(
        "Check /Users/alice/project",
        Some("/Users/alice"),
        false
    ));
    // Ordinary prose stays fast and local.
    assert!(!is_sensitive_text_with_home(
        "TODO: fix the sidebar auth flow and session tabs",
        Some(r"C:\Users\Alice"),
        true
    ));
}

#[test]
fn corrupt_store_obstacles_and_hardlinks_fail_closed_with_request_failed() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);
    let store_path = dir.path().join(DRAFTS_FILE_NAME);

    // Corrupt JSON fails closed without overwriting.
    fs::write(&store_path, "{corrupt json").unwrap();
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        ),
        Err("request_failed")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "hi", "stash": [] })
        ),
        Err("request_failed")
    );
    assert_eq!(fs::read_to_string(&store_path).unwrap(), "{corrupt json");
    fs::remove_file(&store_path).unwrap();

    // Directory obstacle at composer-drafts.json fails closed.
    fs::create_dir(&store_path).unwrap();
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        ),
        Err("request_failed")
    );
    fs::remove_dir(&store_path).unwrap();

    // Hardlink at composer-drafts.json fails closed on both Windows and Unix.
    let linked_target = dir.path().join("linked-target.json");
    let valid_body = serde_json::to_string_pretty(&json!({
        "version": 1,
        "sessions": {
            "sess-alpha": { "draft": "hello", "stash": [], "updatedAt": 1 }
        }
    }))
    .unwrap();
    fs::write(&linked_target, &valid_body).unwrap();
    fs::hard_link(&linked_target, &store_path).unwrap();
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        ),
        Err("request_failed")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "new", "stash": [] })
        ),
        Err("request_failed")
    );
    fs::remove_file(&store_path).unwrap();
    fs::remove_file(&linked_target).unwrap();

    // Directory obstacle at composer-drafts.json.tmp fails closed before writing.
    let tmp_obstacle = PathBuf::from(format!("{}.tmp", store_path.display()));
    fs::create_dir(&tmp_obstacle).unwrap();
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "hi", "stash": [] })
        ),
        Err("request_failed")
    );
    assert!(!store_path.exists());
}

#[test]
fn prunes_oldest_session_past_store_limit_and_purges_archived_session() {
    let dir = TempDir::new().unwrap();
    let mut rows = Vec::new();
    let mut stored_sessions = serde_json::Map::new();
    for i in 0..=MAX_STORE_SESSIONS {
        let id = format!("sess-{i:03}");
        rows.push(session_row(&id, "codex", "user", None, None));
        if i < MAX_STORE_SESSIONS {
            stored_sessions.insert(
                id,
                json!({
                    "draft": format!("draft-{i}"),
                    "stash": [],
                    "updatedAt": (i as u64) + 100
                }),
            );
        }
    }
    write_sessions(dir.path(), rows);
    let store_path = dir.path().join(DRAFTS_FILE_NAME);
    fs::write(
        &store_path,
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "sessions": stored_sessions,
        }))
        .unwrap(),
    )
    .unwrap();

    let cfg = settings_snapshot(true);
    let newest = format!("sess-{MAX_STORE_SESSIONS:03}");
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some(&newest),
            &json!({ "action": "save", "draft": "newest", "stash": [] })
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );

    let disk: Value = serde_json::from_str(&fs::read_to_string(&store_path).unwrap()).unwrap();
    let map = disk["sessions"].as_object().unwrap();
    assert_eq!(map.len(), MAX_STORE_SESSIONS);
    assert!(!map.contains_key("sess-000"), "oldest entry must be pruned");
    assert!(map.contains_key(&newest), "new entry must be kept");

    // purge_session removes only the target session and leaves others intact.
    assert!(has_session_draft(dir.path(), &newest).unwrap());
    assert!(purge_session(dir.path(), &newest).unwrap());
    assert!(!has_session_draft(dir.path(), &newest).unwrap());
    assert!(!purge_session(dir.path(), &newest).unwrap());
    assert!(has_session_draft(dir.path(), "sess-001").unwrap());
}

#[test]
fn runtime_sidecars_carry_and_agent_id_variants() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);

    // Added multi-agent and external agent ids are eligible; unknown/plugin ids are restricted.
    write_sessions(
        dir.path(),
        vec![
            session_row("sess-added", "codex~work", "user", None, None),
            session_row(
                "sess-ext",
                "external~muse-0123456789ab",
                "bot_main",
                None,
                None,
            ),
            session_row("sess-unknown-agent", "not-a-harness", "user", None, None),
            session_row(
                "sess-plugin",
                "plugin~p0123456789ab-demo",
                "user",
                None,
                None,
            ),
            {
                let mut carry = session_row("sess-carry", "codex", "user", None, None);
                carry["carry"] = json!({ "entryId": "entry-1" });
                carry
            },
        ],
    );

    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-added"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({ "action": "load", "enabled": true, "draft": null, "stash": [] })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-ext"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({ "action": "load", "enabled": true, "draft": null, "stash": [] })
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-unknown-agent"),
            &json!({ "action": "load" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-plugin"),
            &json!({ "action": "load" })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-carry"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({ "action": "load", "enabled": true, "draft": null, "stash": [] })
    );

    // Auxiliary runtime files do not block draft access for eligible sessions.
    let running_path = dir.path().join("state").join("running-sessions.json");
    fs::write(&running_path, r#"{"version":1,"sessions":["sess-added"]}"#).unwrap();
    assert!(
        service(
            dir.path(),
            &cfg,
            Some("sess-added"),
            &json!({ "action": "load" })
        )
        .is_ok()
    );
    fs::remove_file(&running_path).unwrap();

    let unreadable_path = dir.path().join("state").join("sessions-unreadable.json");
    fs::write(&unreadable_path, r#"{"version":1,"entries":[]}"#).unwrap();
    assert!(
        service(
            dir.path(),
            &cfg,
            Some("sess-added"),
            &json!({ "action": "load" })
        )
        .is_ok()
    );

    // Corrupt sessions.json fails closed with request_failed.
    fs::write(dir.path().join("state").join("sessions.json"), "{broken").unwrap();
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-added"),
            &json!({ "action": "load" })
        ),
        Err("request_failed")
    );
}

#[test]
fn disk_format_matches_ts_schema_and_utf8_byte_limits() {
    let dir = standard_profile();
    let cfg = settings_snapshot(true);
    let store_path = dir.path().join(DRAFTS_FILE_NAME);

    // Multibyte UTF-8 text within limit persists; exceeding 32 KiB UTF-8 bytes skips with too_large.
    let cjk_ok = "草".repeat(100);
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": cjk_ok, "stash": [] }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );

    let raw = fs::read_to_string(&store_path).unwrap();
    assert!(raw.ends_with('\n'));
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["version"], 1);
    let entry = &parsed["sessions"]["sess-alpha"];
    assert_eq!(entry["draft"], cjk_ok);
    assert_eq!(entry["stash"], json!([]));
    assert!(entry["updatedAt"].as_u64().is_some());

    // 10_923 * 3 bytes = 32_769 > 32_768 (MAX_ITEM_BYTES).
    let cjk_too_big = "草".repeat(10_923);
    assert!(cjk_too_big.len() > MAX_ITEM_BYTES);
    assert_eq!(
        service(
            dir.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": cjk_too_big, "stash": [] }),
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "too_large" })
    );
    assert!(!store_path.exists());
}

#[cfg(windows)]
#[test]
fn windows_junction_reparse_point_fails_closed_with_request_failed() {
    use std::process::Command;

    let real_profile = standard_profile();
    let cfg = settings_snapshot(true);

    // 1. Junction as profile root fails closed without touching real profile.
    let parent = TempDir::new().unwrap();
    let junction_profile = parent.path().join("profile-junction");
    let status = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            junction_profile.to_str().unwrap(),
            real_profile.path().to_str().unwrap(),
        ])
        .status()
        .expect("run mklink /J");
    assert!(status.success(), "mklink /J failed");

    assert_eq!(
        service(
            &junction_profile,
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" }),
        ),
        Err("request_failed")
    );
    assert_eq!(
        service(
            &junction_profile,
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "should not write", "stash": [] }),
        ),
        Err("request_failed")
    );
    assert!(!real_profile.path().join(DRAFTS_FILE_NAME).exists());
    let _ = fs::remove_dir(&junction_profile);

    // 2. Junction at composer-drafts.json fails closed before any write.
    let target_dir = TempDir::new().unwrap();
    let drafts_junction = real_profile.path().join(DRAFTS_FILE_NAME);
    let status = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            drafts_junction.to_str().unwrap(),
            target_dir.path().to_str().unwrap(),
        ])
        .status()
        .expect("run mklink /J for drafts store");
    assert!(status.success());

    assert_eq!(
        service(
            real_profile.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" }),
        ),
        Err("request_failed")
    );
    assert_eq!(
        service(
            real_profile.path(),
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "save", "draft": "should not write", "stash": [] }),
        ),
        Err("request_failed")
    );
    let _ = fs::remove_dir(&drafts_junction);
}

#[test]
fn returned_preview_reads_returned_queue_and_rejects_corrupt_files() {
    let root = TempDir::new().unwrap();
    let dir = root.path();
    let state = dir.join("state");
    fs::create_dir(&state).unwrap();
    let path = state.join("returned.json");
    let q = json!({"action":"returnedPreview","scope":"draft"});
    let mut revision = 0;
    assert_eq!(
        super::returned_preview(dir, None, &q, &mut revision).unwrap()["drafts"],
        json!([])
    );
    assert_eq!(
        super::returned_preview(dir, Some("bound"), &q, &mut revision),
        Err("conflict")
    );
    fs::write(&path, br#"{"version":1,"messages":[]}"#).unwrap();
    assert_eq!(
        super::returned_preview(dir, None, &q, &mut revision).unwrap()["revision"],
        2
    );

    // Non-empty returned.json previews text, unsupported, and sensitive entries natively.
    fs::write(
        &path,
        serde_json::to_vec(&json!({
            "version": 1,
            "messages": [
                {
                    "sessionId": null,
                    "at": 500,
                    "content": [{ "type": "text", "text": "Recover me" }]
                },
                {
                    "sessionId": null,
                    "at": 501,
                    "content": [{ "type": "text", "text": "Authorization: Bearer supersecret1234" }]
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let res = super::returned_preview(dir, None, &q, &mut revision).unwrap();
    assert_eq!(res["revision"], 3);
    assert_eq!(res["drafts"][0]["kind"], "text");
    assert_eq!(res["drafts"][0]["text"], "Recover me");
    assert_eq!(res["drafts"][1]["kind"], "sensitive");
    assert_eq!(res["drafts"][1]["text"], Value::Null);

    // Corrupt or unrecognized returned.json fails closed with request_failed.
    for body in [
        r#"{"version":1,"messages":[{"sessionId":null,"content":"hello"}]}"#,
        r#"{"version":2,"messages":[]}"#,
        "broken",
    ] {
        fs::write(&path, body).unwrap();
        assert_eq!(
            super::returned_preview(dir, None, &q, &mut revision),
            Err("request_failed")
        );
    }
    assert_eq!(revision, 3);
}

#[test]
fn draft_attachments_save_load_clear_purge_and_limits_match_ts() {
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

    let dir = standard_profile();
    let profile = dir.path();
    let cfg = settings_snapshot(true);
    let store_path = profile.join(DRAFTS_FILE_NAME);
    let att_thumb = "data:image/png;base64,iVBORw0KGgo=";

    // Stage 3 real attachments in the profile attachment store so we can verify
    // TTL renewal on save, non-unlinking on clearDraft, and safe cleanup on purge_session.
    let now = 1_700_000_000_000_u64;
    let stage_text = |name: &str, text: &[u8]| -> (String, std::path::PathBuf) {
        let staged = crate::desktop::attachments::handle_stage(
            profile,
            &json!({
                "kind": "copy",
                "name": name,
                "data": BASE64_STANDARD.encode(text),
            }),
            || Err("operation_restricted"),
            now,
        )
        .unwrap();
        let id = staged["id"].as_str().unwrap().to_owned();
        let state_raw: Value = serde_json::from_slice(
            &fs::read(profile.join("state").join("attachments.json")).unwrap(),
        )
        .unwrap();
        let rec = state_raw["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap();
        let hash = rec["hash"].as_str().unwrap();
        let ext = rec["extension"].as_str().unwrap_or(".txt");
        let blob = profile.join("attachments").join(format!("{hash}{ext}"));
        assert!(blob.is_file());
        (id, blob)
    };

    let (att_only_alpha, blob_only_alpha) = stage_text("only-alpha.txt", b"alpha unique body");
    let (att_shared_beta, blob_shared_beta) = stage_text("shared.txt", b"shared draft body");
    let (att_recovery, blob_recovery) = stage_text("recovery.txt", b"owned by recovery");

    // 1. Attachment-only draft saves, renews `heldAt`, and reloads with exact TS wire shape.
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-alpha"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "attachments": [
                    {
                        "id": att_only_alpha,
                        "type": "image",
                        "name": "screenshot.png",
                        "mimeType": "image/png",
                        "size": 4096,
                        "thumb": att_thumb,
                    },
                    {
                        "id": att_only_alpha,
                        "type": "image",
                        "name": "duplicate-ignored.png",
                    },
                    {
                        "id": att_shared_beta,
                        "type": "text",
                        "name": "shared.txt",
                        "mimeType": "text/plain",
                        "size": 17,
                    },
                    {
                        "id": att_recovery,
                        "type": "image",
                        "name": "anim.gif",
                        "mimeType": "image/gif",
                        "size": 512,
                        "animated": true,
                    }
                ]
            })
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );

    let loaded = service(
        profile,
        &cfg,
        Some("sess-alpha"),
        &json!({ "action": "load" }),
    )
    .unwrap();
    assert_eq!(
        loaded,
        json!({
            "action": "load",
            "enabled": true,
            "draft": null,
            "stash": [],
            "attachments": [
                {
                    "id": att_only_alpha,
                    "type": "image",
                    "name": "screenshot.png",
                    "mimeType": "image/png",
                    "size": 4096,
                    "thumb": att_thumb,
                },
                {
                    "id": att_shared_beta,
                    "type": "text",
                    "name": "shared.txt",
                    "mimeType": "text/plain",
                    "size": 17,
                },
                {
                    "id": att_recovery,
                    "type": "image",
                    "name": "anim.gif",
                    "mimeType": "image/gif",
                    "size": 512,
                    "animated": true,
                }
            ]
        })
    );
    // `heldAt` was renewed in `state/attachments.json` without leaking any path into drafts.
    let raw_drafts = fs::read_to_string(&store_path).unwrap();
    assert!(!raw_drafts.contains("attachments/"));
    let att_state: Value =
        serde_json::from_slice(&fs::read(profile.join("state").join("attachments.json")).unwrap())
            .unwrap();
    assert!(
        att_state["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == att_only_alpha)
            .unwrap()
            .get("heldAt")
            .and_then(Value::as_u64)
            .is_some()
    );

    // 2. `clearDraft` clears an attachment-only draft but NEVER unlinks host attachments
    //    (because `clearDraft` runs after turn submission while the sent/queued/recovery turn owns them).
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "clearDraft" })
        )
        .unwrap(),
        json!({ "action": "clearDraft", "cleared": true })
    );
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-alpha"),
            &json!({ "action": "load" })
        )
        .unwrap(),
        json!({ "action": "load", "enabled": true, "draft": null, "stash": [] })
    );
    assert!(blob_only_alpha.is_file());
    assert!(blob_shared_beta.is_file());
    assert!(blob_recovery.is_file());

    // 3. Re-save drafts across `sess-alpha` and `sess-beta`, plus recovery ownership of `att_recovery`.
    service(
        profile,
        &cfg,
        Some("sess-alpha"),
        &json!({
            "action": "save",
            "draft": "alpha draft",
            "stash": [],
            "attachments": [
                { "id": att_only_alpha, "type": "text", "name": "only-alpha.txt" },
                { "id": att_shared_beta, "type": "text", "name": "shared.txt" },
                { "id": att_recovery, "type": "text", "name": "recovery.txt" }
            ]
        }),
    )
    .unwrap();
    service(
        profile,
        &cfg,
        Some("sess-beta"),
        &json!({
            "action": "save",
            "draft": "beta draft",
            "stash": [],
            "attachments": [
                { "id": att_shared_beta, "type": "text", "name": "shared.txt" }
            ]
        }),
    )
    .unwrap();
    fs::write(
        profile.join("state").join("returned.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "messages": [{
                "sessionId": "sess-beta",
                "at": now,
                "content": [{
                    "type": "ref",
                    "ref": {
                        "kind": "attachment",
                        "attachment": { "id": att_recovery, "type": "text", "name": "recovery.txt" }
                    }
                }]
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // `purge_session` removes `sess-alpha`'s unreferenced attachment, while keeping
    // `att_shared_beta` (used by `sess-beta`) and `att_recovery` (owned by `returned.json`).
    assert!(purge_session(profile, "sess-alpha").unwrap());
    assert!(!blob_only_alpha.exists());
    assert!(blob_shared_beta.is_file());
    assert!(blob_recovery.is_file());

    // 4. Validation parity: bad ID, path in name, extra field, > 20 items, oversized thumb omission,
    //    sensitive attachment name skip, and 128 KiB thumb-drop fallback.
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "attachments": [{ "id": "../bad", "type": "file", "name": "x.txt" }]
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "attachments": [{ "id": "att-1", "type": "file", "name": "sub/x.txt" }]
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "attachments": [{ "id": "att-1", "type": "file", "name": "x.txt", "path": "/etc/passwd" }]
            })
        ),
        Err("unexpected_field")
    );
    let too_many: Vec<Value> = (0..21)
        .map(|i| json!({ "id": format!("att-{i}"), "type": "file", "name": format!("f{i}.txt") }))
        .collect();
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-beta"),
            &json!({ "action": "save", "draft": "", "stash": [], "attachments": too_many })
        ),
        Err("text_too_long")
    );

    // Thumb > 16 KiB (still valid <= 256 KiB data URL) is accepted and omitted from stored entry.
    let big_thumb = format!("data:image/png;base64,{}", "A".repeat(17 * 1024));
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "attachments": [{
                    "id": att_shared_beta,
                    "type": "image",
                    "name": "big-thumb.png",
                    "thumb": big_thumb,
                }]
            })
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );
    let reloaded = service(
        profile,
        &cfg,
        Some("sess-beta"),
        &json!({ "action": "load" }),
    )
    .unwrap();
    assert!(reloaded["attachments"][0].get("thumb").is_none());

    // 128 KiB session cap drops attachment thumb first to keep the attachment persisted.
    let medium_thumb = format!("data:image/png;base64,{}", "A".repeat(12 * 1024));
    let near_cap_attachments: Vec<Value> = (0..10)
        .map(|i| {
            json!({
                "id": format!("att-cap-{i}"),
                "type": "image",
                "name": format!("img-{i}.png"),
                "thumb": medium_thumb,
            })
        })
        .collect();
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "x".repeat(20 * 1024),
                "stash": [],
                "attachments": near_cap_attachments,
            })
        )
        .unwrap(),
        json!({ "action": "save", "saved": true })
    );
    let cap_loaded = service(
        profile,
        &cfg,
        Some("sess-beta"),
        &json!({ "action": "load" }),
    )
    .unwrap();
    let cap_atts = cap_loaded["attachments"].as_array().unwrap();
    assert_eq!(cap_atts.len(), 10);
    assert!(cap_atts[0].get("thumb").is_some());
    assert!(cap_atts[9].get("thumb").is_none());

    // Sensitive filename is skipped with `sensitive` and never persisted.
    assert_eq!(
        service(
            profile,
            &cfg,
            Some("sess-beta"),
            &json!({
                "action": "save",
                "draft": "",
                "stash": [],
                "attachments": [{
                    "id": "att-secret",
                    "type": "file",
                    "name": "sk-proj-canarySecretToken998877665544332211.txt",
                }]
            })
        )
        .unwrap(),
        json!({ "action": "save", "saved": false, "skipped": "sensitive" })
    );
    assert!(!store_path.exists());

    // 5. `purge_drafts_store` deletes `composer-drafts.json` and `.tmp` without unlinking host attachments.
    service(
        profile,
        &cfg,
        Some("sess-beta"),
        &json!({
            "action": "save",
            "draft": "keep",
            "stash": [],
            "attachments": [{ "id": att_shared_beta, "type": "text", "name": "shared.txt" }]
        }),
    )
    .unwrap();
    fs::write(profile.join("composer-drafts.json.tmp"), b"stale").unwrap();
    purge_drafts_store(profile).unwrap();
    assert!(!store_path.exists());
    assert!(!profile.join("composer-drafts.json.tmp").exists());
    assert!(blob_shared_beta.is_file());
    assert!(blob_recovery.is_file());
}

#[test]
fn returned_drafts_recovery_protects_attachments_and_dismisses_plain_text() {
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

    let dir = standard_profile();
    let profile = dir.path();
    let now = 1_700_000_000_000_u64;

    let staged = crate::desktop::attachments::handle_stage(
        profile,
        &json!({
            "kind": "copy",
            "name": "keep.txt",
            "data": BASE64_STANDARD.encode(b"recovered payload"),
        }),
        || Err("operation_restricted"),
        now,
    )
    .unwrap();
    let att_id = staged["id"].as_str().unwrap().to_owned();
    let state_raw: Value =
        serde_json::from_slice(&fs::read(profile.join("state").join("attachments.json")).unwrap())
            .unwrap();
    let rec = state_raw["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == att_id)
        .unwrap();
    let blob = profile.join("attachments").join(format!(
        "{}{}",
        rec["hash"].as_str().unwrap(),
        rec["extension"].as_str().unwrap_or(".txt")
    ));
    assert!(blob.is_file());

    let returned_path = profile.join("state").join("returned.json");
    fs::write(
        &returned_path,
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "messages": [
                {
                    "sessionId": "sess-alpha",
                    "at": 1001,
                    "content": [{ "type": "text", "text": "Plain recovered prompt" }]
                },
                {
                    "sessionId": "sess-alpha",
                    "at": 1002,
                    "content": [
                        { "type": "text", "text": "With attachment" },
                        {
                            "type": "ref",
                            "ref": {
                                "kind": "attachment",
                                "attachment": {
                                    "id": att_id,
                                    "type": "text",
                                    "name": "keep.txt",
                                    "uri": "file:///secret/local/path/keep.txt"
                                }
                            }
                        }
                    ]
                },
                {
                    "sessionId": "sess-alpha",
                    "at": 1003,
                    "content": [{ "type": "text", "text": "Authorization: Bearer supersecret1234" }]
                },
                {
                    "sessionId": null,
                    "at": 1004,
                    "content": [{ "type": "text", "text": "Unbound draft recovery" }]
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut recovery = ReturnedDrafts::new();
    let preview = recovery
        .handle(
            profile,
            1,
            Some("sess-alpha"),
            &json!({ "action": "returnedPreview", "scope": "session" }),
        )
        .unwrap();
    assert_eq!(preview["action"], "returnedPreview");
    assert_eq!(preview["scope"], "session");
    assert_eq!(preview["supported"], true);
    assert_eq!(preview["more"], false);
    let revision = preview["revision"].as_u64().unwrap();
    let drafts = preview["drafts"].as_array().unwrap();
    assert_eq!(drafts.len(), 3);
    assert_eq!(drafts[0]["kind"], "text");
    assert_eq!(drafts[0]["text"], "Plain recovered prompt");
    assert_eq!(drafts[1]["kind"], "unsupported");
    assert_eq!(drafts[1]["text"], Value::Null);
    assert_eq!(drafts[2]["kind"], "sensitive");
    assert_eq!(drafts[2]["text"], Value::Null);
    // Ensure no path or secret leaked in the preview payload.
    let preview_str = preview.to_string();
    assert!(!preview_str.contains("/secret/local/path"));
    assert!(!preview_str.contains("supersecret1234"));

    let plain_handle = drafts[0]["handle"].as_str().unwrap().to_owned();
    let att_handle = drafts[1]["handle"].as_str().unwrap().to_owned();
    let secret_handle = drafts[2]["handle"].as_str().unwrap().to_owned();

    // Attachment-bearing and sensitive returned drafts cannot be dismissed.
    assert_eq!(
        recovery.handle(
            profile,
            1,
            Some("sess-alpha"),
            &json!({
                "action": "returnedDismiss",
                "scope": "session",
                "handle": att_handle,
                "at": 1002,
                "revision": revision,
                "confirmed": true,
            }),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        recovery.handle(
            profile,
            1,
            Some("sess-alpha"),
            &json!({
                "action": "returnedDismiss",
                "scope": "session",
                "handle": secret_handle,
                "at": 1003,
                "revision": revision,
                "confirmed": true,
            }),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        recovery.handle(
            profile,
            1,
            Some("sess-alpha"),
            &json!({
                "action": "returnedDismiss",
                "scope": "session",
                "handle": plain_handle,
                "at": 1001,
                "revision": revision,
                "confirmed": false,
            }),
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        recovery.handle(
            profile,
            1,
            Some("sess-alpha"),
            &json!({
                "action": "returnedDismiss",
                "scope": "session",
                "handle": plain_handle,
                "at": 1001,
                "revision": revision + 99,
                "confirmed": true,
            }),
        ),
        Err("conflict")
    );

    // Confirmed dismiss of plain-text entry removes ONLY that entry and preserves attachment + blob.
    let dismissed = recovery
        .handle(
            profile,
            1,
            Some("sess-alpha"),
            &json!({
                "action": "returnedDismiss",
                "scope": "session",
                "handle": plain_handle,
                "at": 1001,
                "revision": revision,
                "confirmed": true,
            }),
        )
        .unwrap();
    assert_eq!(
        dismissed,
        json!({
            "action": "returnedDismiss",
            "scope": "session",
            "handle": plain_handle,
            "at": 1001,
            "dismissed": true,
        })
    );
    assert!(blob.is_file());

    let remaining: Value = serde_json::from_slice(&fs::read(&returned_path).unwrap()).unwrap();
    assert_eq!(remaining["messages"].as_array().unwrap().len(), 3);
    assert_eq!(remaining["messages"][0]["at"], 1002);

    // Draft-scoped preview sees only unbound `sessionId: null` entries and rejects bound sessions.
    assert_eq!(
        recovery.handle(
            profile,
            2,
            Some("sess-alpha"),
            &json!({ "action": "returnedPreview", "scope": "draft" }),
        ),
        Err("conflict")
    );
    let draft_preview = recovery
        .handle(
            profile,
            2,
            None,
            &json!({ "action": "returnedPreview", "scope": "draft" }),
        )
        .unwrap();
    assert_eq!(draft_preview["drafts"].as_array().unwrap().len(), 1);
    assert_eq!(draft_preview["drafts"][0]["text"], "Unbound draft recovery");
}
