use super::*;

struct Profile {
    dir: tempfile::TempDir,
    manager: Management,
    projects: Vec<(String, String)>,
    sessions: Vec<(String, String)>,
}

impl Profile {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let state = profile.join("state");
        let folder = profile.join("project");
        fs::create_dir(&state).unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(state.join("projects.json"), json!({"version":1, "preserved":42,
            "projects":[{"name":"project","path":folder,"addedAt":1,"lastOpenedAt":1,"scripts":[{"name":"local"}]}]}).to_string()).unwrap();
        let rows: Vec<_> = ["antigravity", "codex"]
            .iter()
            .map(|agent| {
                json!({
                    "id":agent, "agentId":agent, "projectPath":folder, "acpSessionId":"upstream",
                    "title":"original","origin":"user","description":null,"parentId":null,
                    "branch":null,"createdAt":1,"updatedAt":3,"lastViewedAt":3,
                    "privateField":{"keep":true}
                })
            })
            .collect();
        fs::write(
            state.join("sessions.json"),
            json!({"version":1,"sessions":rows}).to_string(),
        )
        .unwrap();
        Self {
            dir,
            manager: Management::default(),
            projects: vec![(folder.to_str().unwrap().into(), "p".into())],
            sessions: vec![
                ("antigravity".into(), "a".into()),
                ("codex".into(), "b".into()),
            ],
        }
    }

    fn project(&mut self, request: Value) -> ResultOf<Value> {
        self.manager
            .projects(self.dir.path(), &request, &self.projects, 100)
    }

    fn session(&mut self, request: Value) -> ResultOf<Value> {
        self.manager.sessions(
            self.dir.path(),
            &request,
            &self.projects,
            &self.sessions,
            200,
        )
    }
}

#[test]
fn project_metadata_survives_restart_without_disclosing_commands() {
    let mut p = Profile::new();
    let group = p
        .project(json!({"action":"createGroup","name":" Group ","handle":"p"}))
        .unwrap();
    assert_eq!(group["group"]["name"], "Group");
    assert_eq!(group["projects"][0]["groupId"], group["group"]["id"]);
    assert!(group["projects"][0].get("scripts").is_none());
    let pinned = p
        .project(json!({"action":"pin","handle":"p","pinned":true}))
        .unwrap();
    assert_eq!(pinned["project"]["handle"], "p");
    assert_eq!(pinned["project"]["pinnedAt"], 100);
    let renamed = p
        .project(json!({"action":"update","handle":"p","name":" New name "}))
        .unwrap();
    assert_eq!(renamed["project"]["name"], "New name");
    let sorted = p
        .project(
            json!({"action":"setSessionSort","target":"project","sort":"custom",
        "order":["codex","antigravity","codex"],"handle":"p"}),
        )
        .unwrap();
    assert_eq!(
        sorted["projects"][0]["sessionOrder"],
        json!(["codex", "antigravity"])
    );
    let saved = Index::projects(p.dir.path()).unwrap().value;
    assert_eq!(saved["preserved"], 42);
    assert_eq!(saved["projects"][0]["scripts"][0]["name"], "local");
    let catalog = catalog(p.dir.path()).unwrap();
    assert_eq!(catalog["projects"][0]["name"], "New name");
    assert_eq!(catalog["projects"][0]["pinnedAt"], 100);
    let dissolved = p
        .project(json!({"action":"deleteGroup","id":group["group"]["id"]}))
        .unwrap();
    assert_eq!(dissolved["groups"], json!([]));
    assert!(dissolved["projects"][0].get("groupId").is_none());
}

#[test]
fn add_update_and_archive_keep_folder_capabilities_separate() {
    let mut p = Profile::new();
    let folder = p.dir.path().join("second");
    fs::create_dir(&folder).unwrap();
    let opened = p
        .project(json!({"action":"checkOpen","path":folder}))
        .unwrap();
    assert!(opened["lost"].is_null());
    let added = p
        .project(json!({"action":"addProject","path":folder}))
        .unwrap();
    let path = added["project"]["path"].as_str().unwrap().to_owned();
    let handle = added["project"]["handle"].as_str().unwrap().to_owned();
    p.projects.push((path.clone(), handle.clone()));
    let updated = p
        .project(json!({"action":"update","handle":"p","folders":[folder]}))
        .unwrap();
    assert!(
        updated["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["folders"][1] == path)
    );
    let archived = p
        .project(json!({"action":"archive","handle":handle}))
        .unwrap();
    let archive_handle = &archived["archivedProjects"][0]["handle"];
    assert_ne!(archive_handle, &handle);
    p.projects.pop();
    assert_eq!(
        p.project(json!({"action":"touch","handle":archive_handle})),
        Err("project_unavailable")
    );
    let restored = p
        .project(json!({"action":"unarchive","handle":archive_handle}))
        .unwrap();
    assert_eq!(restored["project"]["path"], path);
    assert_ne!(&restored["project"]["handle"], archive_handle);
}

#[test]
fn invalid_requests_and_competing_writes_cannot_replace_a_store() {
    let mut p = Profile::new();
    let path = p.dir.path().to_owned();
    let mut stale = Index::projects(&path).unwrap();
    assert_eq!(
        p.project(json!({"action":"pin","handle":"p","pinned":true,"extra":"x"})),
        Err("unexpected_field")
    );
    assert_eq!(
        p.project(json!({"action":"update","handle":"a","name":"other"})),
        Err("project_unavailable")
    );
    assert_eq!(
        p.project(json!({"action":"move","handle":"p","beforeHandle":"p"})),
        Err(INVALID)
    );
    assert_eq!(
        Index::projects(p.dir.path()).unwrap().original,
        stale.original
    );
    p.project(json!({"action":"touch","handle":"p"})).unwrap();
    stale.value["projects"][0]["name"] = json!("old");
    assert_eq!(stale.save(), Err("conflict"));
    let saved = Index::projects(p.dir.path()).unwrap().value;
    assert_eq!(saved["projects"][0]["lastOpenedAt"], 100);
    assert_eq!(saved["projects"][0]["name"], "project");
}

#[test]
fn worktree_preferences_preserve_unrelated_fields_and_reject_unsafe_copies() {
    let mut p = Profile::new();
    let before = p
        .project(json!({"action":"worktreeSettings","handle":"p"}))
        .unwrap();
    assert_eq!(before["settings"]["waitForSetup"], true);
    assert_eq!(
        p.project(
            json!({"action":"updateWorktreeSettings","handle":"p","changes":{"copy":["../path"]}})
        ),
        Err(INVALID)
    );
    p.project(json!({"action":"updateWorktreeSettings","handle":"p","changes":{"copy":["source"],"waitForSetup":false}})).unwrap();
    p.project(json!({"action":"updateWorktreeSettings","handle":"p","changes":{"defaultWorkspace":"local"}})).unwrap();
    let after = p
        .project(json!({"action":"worktreeSettings","handle":"p"}))
        .unwrap();
    assert_eq!(after["settings"]["copy"], json!(["source"]));
    assert_eq!(after["settings"]["waitForSetup"], false);
    assert_eq!(after["settings"]["defaultWorkspace"], "local");
}

#[test]
fn session_edits_project_real_flags_but_keep_private_fields_on_disk() {
    let mut p = Profile::new();
    let renamed = p
        .session(json!({"action":"rename","handle":"a","title":" A   name "}))
        .unwrap();
    assert_eq!(renamed["session"]["title"], "A name");
    assert!(renamed["session"].get("privateField").is_none());
    let pinned = p
        .session(json!({"action":"pin","handle":"a","scope":"project","pinned":true}))
        .unwrap();
    assert_eq!(pinned["session"]["pinScope"], "project");
    let marked = p
        .session(json!({"action":"markUnread","handle":"a","unread":true}))
        .unwrap();
    assert_eq!(marked["session"]["unread"], true);
    let catalog = catalog(p.dir.path()).unwrap();
    let restarted = catalog["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "antigravity")
        .unwrap();
    assert_eq!(restarted["pinnedAt"], 200);
    assert_eq!(restarted["title"], "A name");
    assert_eq!(restarted["unread"], true);
    let clear = p
        .session(json!({"action":"markUnread","handle":"a","unread":false}))
        .unwrap();
    assert_eq!(clear["session"]["unread"], false);
    let saved = Index::sessions(p.dir.path()).unwrap().value;
    assert_eq!(saved["sessions"][0]["privateField"]["keep"], true);
    assert_eq!(saved["sessions"][0]["lastViewedAt"], 3);
    let reset = p
        .session(json!({"action":"rename","handle":"a","title":null}))
        .unwrap();
    assert_eq!(reset["session"]["title"], "original");
}

#[test]
fn local_lifecycle_preserves_handles_and_handles_codex_natively() {
    let mut p = Profile::new();
    let renamed = p
        .session(json!({"action":"rename","handle":"b","title":"new"}))
        .unwrap();
    assert_eq!(renamed["session"]["title"], "new");
    let archived_b = p.session(json!({"action":"archive","handle":"b"})).unwrap();
    assert_eq!(archived_b["session"]["archivedAt"], 200);
    let restored_b = p.session(json!({"action":"restore","handle":"b"})).unwrap();
    assert_eq!(restored_b["session"]["archivedAt"], Value::Null);
    let before_invalid = Index::sessions(p.dir.path()).unwrap().original;
    assert_eq!(
        p.session(json!({"action":"markUnread","handle":"bogus","unread":true})),
        Err("not_found")
    );
    assert_eq!(
        Index::sessions(p.dir.path()).unwrap().original,
        before_invalid
    );
    assert_eq!(p.session(json!({"action":"list","page":1})), Err(INVALID));
    let archived = p.session(json!({"action":"archive","handle":"a"})).unwrap();
    assert_eq!(archived["session"]["archivedAt"], 200);
    assert_eq!(
        catalog(p.dir.path()).unwrap()["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let list = p.session(json!({"action":"list","page":0})).unwrap();
    assert_eq!(list["sessions"][0]["handle"], "a");
    assert_eq!(list["more"], false);
    let restored = p.session(json!({"action":"restore","handle":"a"})).unwrap();
    assert_eq!(restored["project"]["handle"], "p");
    assert_eq!(restored["projectFailed"], false);
    assert_eq!(restored["session"]["archivedAt"], Value::Null);
    assert_eq!(
        catalog(p.dir.path()).unwrap()["sessions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

fn create_threads_db(
    profile: &Path,
    version: i64,
    threads: &[(&str, &str, &str, i64)],
    entries: &[(&str, i64, i64, &str, &str, Option<&[u8]>)],
) {
    let db_path = profile.join("state").join("threads.db");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(&format!(
        "PRAGMA user_version = {version};
         CREATE TABLE threads (
           session_id TEXT PRIMARY KEY,
           agent_id TEXT NOT NULL,
           acp_session_id TEXT NOT NULL,
           session_json TEXT NOT NULL,
           next_pos INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );
         CREATE TABLE entries (
           session_id TEXT NOT NULL,
           pos INTEGER NOT NULL,
           turn INTEGER NOT NULL,
           kind TEXT NOT NULL,
           json TEXT NOT NULL,
           json_zstd BLOB,
           PRIMARY KEY (session_id, pos)
         );"
    ))
    .unwrap();
    for &(sid, agent, acp, next_pos) in threads {
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
             VALUES (?1, ?2, ?3, '{}', ?4, 10)",
            rusqlite::params![sid, agent, acp, next_pos],
        )
        .unwrap();
    }
    for &(sid, pos, turn, kind, raw, compressed) in entries {
        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, kind, json, json_zstd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![sid, pos, turn, kind, raw, compressed],
        )
        .unwrap();
    }
}

#[test]
fn folder_change_reads_empty_and_completed_result_and_defers_pending_or_unredacted_state() {
    let empty_dir = tempfile::tempdir().unwrap();
    let mut manager = Management::default();
    let empty = manager
        .projects(
            empty_dir.path(),
            &json!({"action":"folderChange"}),
            &[],
            100,
        )
        .unwrap();
    assert_eq!(
        empty,
        json!({
            "action": "folderChange",
            "change": { "current": null, "last": null },
            "renewing": false,
            "slowStart": false,
            "stuck": null,
        })
    );
    assert_eq!(
        manager.projects(
            empty_dir.path(),
            &json!({"action":"folderChange","extra":true}),
            &[],
            100,
        ),
        Err("unexpected_field")
    );

    let mut p = Profile::new();
    let state = p.dir.path().join("state");
    let from = p.dir.path().join("old-proj");
    let to = p.dir.path().join("new-proj");
    fs::write(
        state.join("project-move-result.json"),
        json!({
            "id": "mv-1",
            "from": from,
            "to": to,
            "at": 1_700_000_000_000u64,
            "ok": true,
        })
        .to_string(),
    )
    .unwrap();
    let done = p.project(json!({"action":"folderChange"})).unwrap();
    assert_eq!(
        done,
        json!({
            "action": "folderChange",
            "change": {
                "current": null,
                "last": {
                    "id": "mv-1",
                    "path": from,
                    "to": to,
                    "ok": true,
                },
            },
            "renewing": false,
            "slowStart": false,
            "stuck": null,
        })
    );

    // Non-empty error strings are redacted natively before projection.
    fs::write(
        state.join("project-move-result.json"),
        json!({
            "id": "mv-2",
            "from": from,
            "to": to,
            "at": 1_700_000_000_001u64,
            "ok": false,
            "error": "Failed with Bearer secret_token_12345678",
        })
        .to_string(),
    )
    .unwrap();
    let redacted = p.project(json!({"action":"folderChange"})).unwrap();
    assert_eq!(redacted["change"]["last"]["ok"], false);
    let redacted_msg = redacted["change"]["last"]["error"].as_str().unwrap();
    assert!(!redacted_msg.contains("secret_token_12345678"));

    // Malformed / unknown-field / relative-path result must fail closed with request_failed.
    for bad in [
        json!({"id":"mv-3","from":"relative/path","to":to,"at":1,"ok":true}),
        json!({"id":"mv-3","from":from,"to":to,"at":1,"ok":true,"unknown":1}),
        json!({"id":"   ","from":from,"to":to,"at":1,"ok":true}),
    ] {
        fs::write(state.join("project-move-result.json"), bad.to_string()).unwrap();
        assert_eq!(p.project(json!({"action":"folderChange"})), Err(FAILED));
    }
    fs::remove_file(state.join("project-move-result.json")).unwrap();

    // Pending move request or journal directory returns conflict.
    fs::write(state.join("project-move-request.json"), "{}").unwrap();
    assert_eq!(p.project(json!({"action":"folderChange"})), Err("conflict"));
    fs::remove_file(state.join("project-move-request.json")).unwrap();

    fs::create_dir(state.join("project-move")).unwrap();
    assert_eq!(p.project(json!({"action":"folderChange"})), Err("conflict"));
    fs::remove_dir(state.join("project-move")).unwrap();

    assert_eq!(
        p.project(json!({"action":"folderChange"})).unwrap()["change"]["last"],
        Value::Null
    );
}

#[test]
fn read_control_state_projects_provider_notices_references_and_enforces_handle_auth() {
    let mut p = Profile::new();
    let state = p.dir.path().join("state");
    let folder = p.dir.path().join("project");

    fs::write(
        state.join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [
                {
                    "id": "antigravity",
                    "agentId": "antigravity",
                    "projectPath": folder,
                    "acpSessionId": "upstream",
                    "title": "Main",
                    "origin": "user",
                    "description": null,
                    "parentId": null,
                    "branch": null,
                    "createdAt": 1,
                    "updatedAt": 10,
                    "lastViewedAt": 10,
                    "provider": {
                        "providerId": " openrouter ",
                        "model": " claude-sonnet-4 ",
                        "protocol": "anthropic"
                    },
                    "lastTurn": {
                        "reason": "limit",
                        "endedAt": 5,
                        "continuesAt": 1_800_000_000_000u64
                    },
                    "pullRequests": [
                        "https://github.com/acme/repo/pull/10",
                        "https://github.com/acme/repo/pull/42"
                    ],
                    "dismissedReferences": [
                        "https://github.com/acme/repo/pull/10"
                    ]
                },
                {
                    "id": "sub-1",
                    "agentId": "antigravity",
                    "projectPath": folder,
                    "acpSessionId": "sub-acp",
                    "title": "Worker",
                    "origin": "subagent",
                    "description": "helper",
                    "parentId": "antigravity",
                    "branch": null,
                    "createdAt": 2,
                    "updatedAt": 9,
                    "lastViewedAt": 9,
                    "lastTurn": {
                        "reason": "limit",
                        "endedAt": 8
                    }
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    p.sessions.push(("sub-1".into(), "sub-h".into()));

    let recovered_notice = json!({
        "id": "n-recovered",
        "kind": "notice",
        "cause": "turn_failed",
        "title": "  ",
        "dismissed": false
    })
    .to_string();
    let recovered_zstd = zstd::stream::encode_all(recovered_notice.as_bytes(), 1).unwrap();
    let dismissed_notice = json!({
        "id": "n-dismissed",
        "kind": "notice",
        "cause": "turn_failed",
        "title": "Already dismissed",
        "dismissed": true
    })
    .to_string();
    let trailing_notice = json!({
        "id": "n-trailing",
        "kind": "notice",
        "cause": "turn_failed",
        "title": "Still active failure",
        "dismissed": false
    })
    .to_string();
    let settled_hook = json!({
        "id": "h-1",
        "kind": "project_hooks",
        "decision": "timeout",
        "hooks": [{"event": "PreToolUse", "target": "Bash"}]
    })
    .to_string();

    create_threads_db(
        p.dir.path(),
        20,
        &[("antigravity", "antigravity", "upstream", 6)],
        &[
            ("antigravity", 0, 0, "notice", "", Some(&recovered_zstd)),
            ("antigravity", 1, 0, "notice", &dismissed_notice, None),
            (
                "antigravity",
                2,
                1,
                "user",
                r#"{"id":"u-1","kind":"user"}"#,
                None,
            ),
            ("antigravity", 3, 1, "project_hooks", &settled_hook, None),
            ("antigravity", 4, 1, "notice", &trailing_notice, None),
            (
                "antigravity",
                5,
                1,
                "git",
                r#"{"id":"g-1","kind":"git"}"#,
                None,
            ),
        ],
    );

    // Extra field and unknown/invalid handles fail with exact codes.
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"a","extra":1})),
        Err("unexpected_field")
    );
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":""})),
        Err(INVALID)
    );
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"unknown"})),
        Err("not_found")
    );

    // Custom provider suppresses limitNotice even on `lastTurn.reason == "limit"`, while keeping continueAt.
    let reply = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(
        reply,
        json!({
            "action": "readControlState",
            "state": {
                "handle": "a",
                "restart": null,
                "restartHint": false,
                "mcpChanged": [],
                "projectConfigSkipped": null,
                "provider": {
                    "providerId": "openrouter",
                    "model": "claude-sonnet-4",
                    "protocol": "anthropic"
                },
                "pendingProvider": null,
                "continueAt": 1_800_000_000_000u64,
                "limitNotice": null,
                "pendingHooks": [],
                "notices": [
                    { "entryId": "n-recovered", "title": "Turn failed" }
                ],
                "references": [
                    { "url": "https://github.com/acme/repo/pull/42", "label": "acme/repo#42" }
                ]
            }
        })
    );

    // Active subagent handle is authorized (and never shows a limit notice).
    let sub = p
        .session(json!({"action":"readControlState","handle":"sub-h"}))
        .unwrap();
    assert_eq!(sub["state"]["handle"], "sub-h");
    assert_eq!(sub["state"]["limitNotice"], Value::Null);
}

#[test]
fn read_control_state_defers_on_limits_skipped_config_and_busy_or_corrupt_storage() {
    let mut p = Profile::new();
    let state = p.dir.path().join("state");
    let folder = p.dir.path().join("project");

    // Clean baseline succeeds.
    assert!(
        p.session(json!({"action":"readControlState","handle":"a"}))
            .is_ok()
    );

    // Active reached limit in state/agents.json projects limitNotice natively.
    fs::write(
        state.join("agents.json"),
        json!({
            "version": 1,
            "agents": {
                "antigravity": {
                    "limits": [{
                        "window": "five_hour",
                        "label": "5-hour",
                        "usedPercent": 100,
                        "resetsAt": 999,
                        "state": "reached",
                        "observedAt": 100
                    }]
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let limited = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    // The agent limit state "reached" maps to a stopped notice in the desktop wire contract.
    assert_eq!(limited["state"]["limitNotice"]["kind"], "stopped");
    assert_eq!(limited["state"]["limitNotice"]["agentId"], "antigravity");
    assert_eq!(
        limited["state"]["limitNotice"]["resetsAt"].as_i64(),
        Some(999)
    );
    assert_eq!(limited["state"]["limitNotice"]["canSwitch"], false);
    assert_eq!(limited["state"]["limitNotice"]["window"], "five_hour");

    // When officialDisabled is true in agent-providers.json, official limits are ignored.
    fs::write(
        state.join("agent-providers.json"),
        json!({
            "version": 1,
            "agents": {
                "antigravity": {
                    "bindings": [],
                    "officialDisabled": true
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let unlimited = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(unlimited["state"]["limitNotice"], Value::Null);
    fs::remove_file(state.join("agent-providers.json")).unwrap();
    fs::remove_file(state.join("agents.json")).unwrap();

    // Skipped project MCP config for this folder projects mcpCount natively; unrelated folder stays null.
    let other_folder = p.dir.path().join("unrelated");
    fs::write(
        state.join("project-mcp.json"),
        json!({
            "version": 3,
            "folders": {
                path_key(other_folder.to_str().unwrap(), HOST_IS_WINDOWS): {
                    "servers": { "d1": false }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let unrelated = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(unrelated["state"]["projectConfigSkipped"], Value::Null);

    fs::write(
        state.join("project-mcp.json"),
        json!({
            "version": 3,
            "folders": {
                path_key(folder.to_str().unwrap(), HOST_IS_WINDOWS): {
                    "servers": { "d1": false }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let skipped_mcp = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(
        skipped_mcp["state"]["projectConfigSkipped"],
        json!({"settings": false, "mcpCount": 1, "instructions": false})
    );
    fs::remove_file(state.join("project-mcp.json")).unwrap();

    // Skipped project hooks for this folder projects settings: true natively.
    fs::write(
        state.join("project-hooks.json"),
        json!({
            "version": 2,
            "folders": {
                path_key(folder.to_str().unwrap(), HOST_IS_WINDOWS): {
                    "claude-code": { "decision": "skip", "digest": "abc" }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let skipped_hooks = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(
        skipped_hooks["state"]["projectConfigSkipped"],
        json!({"settings": true, "mcpCount": 0, "instructions": false})
    );
    fs::remove_file(state.join("project-hooks.json")).unwrap();

    // Non-empty running-sessions.json returns session_busy.
    fs::write(
        state.join("running-sessions.json"),
        json!({"version": 1, "sessions": [{"id": "antigravity"}]}).to_string(),
    )
    .unwrap();
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"a"})),
        Err("session_busy")
    );
    fs::remove_file(state.join("running-sessions.json")).unwrap();

    // Quota-limit lastTurn without custom provider projects limitNotice natively.
    let mut sessions_index = Index::sessions(p.dir.path()).unwrap();
    sessions_index.value["sessions"][0]["lastTurn"] =
        json!({"reason": "failed", "failureReason": "usage_limit", "endedAt": 50});
    sessions_index.save().unwrap();
    let quota_ctrl = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(quota_ctrl["state"]["limitNotice"]["kind"], "stopped");

    // Older compatible threads.db schema version (19) reads cleanly; newer (21) fails closed.
    let mut sessions_index = Index::sessions(p.dir.path()).unwrap();
    sessions_index.value["sessions"][0]
        .as_object_mut()
        .unwrap()
        .remove("lastTurn");
    sessions_index.save().unwrap();
    create_threads_db(p.dir.path(), 19, &[], &[]);
    assert!(
        p.session(json!({"action":"readControlState","handle":"a"}))
            .is_ok()
    );
    fs::remove_file(state.join("threads.db")).unwrap();
    create_threads_db(p.dir.path(), 21, &[], &[]);
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"a"})),
        Err(FAILED)
    );
}

#[test]
fn archive_and_restore_invalidate_stale_handles_and_reject_mismatched_operations() {
    let mut p = Profile::new();
    let second = p.dir.path().join("second");
    fs::create_dir(&second).unwrap();
    let added = p
        .project(json!({"action":"addProject","path":second}))
        .unwrap();
    let path = added["project"]["path"].as_str().unwrap().to_owned();
    let active_handle = added["project"]["handle"].as_str().unwrap().to_owned();
    p.projects.push((path.clone(), active_handle.clone()));

    // Unarchiving an active project handle is rejected locally without waking Node.
    assert_eq!(
        p.project(json!({"action":"unarchive","handle":active_handle})),
        Err("project_unavailable")
    );
    // Group/sort operations with unknown handles consistently return project_unavailable.
    assert_eq!(
        p.project(json!({"action":"createGroup","name":"G","handle":"bogus"})),
        Err("project_unavailable")
    );
    assert_eq!(
        p.project(
            json!({"action":"setSessionSort","target":"project","handle":"bogus","sort":"name"})
        ),
        Err("project_unavailable")
    );

    // Archive -> old active handle revoked; archive handle cannot run active operations.
    let archived = p
        .project(json!({"action":"archive","handle":active_handle}))
        .unwrap();
    let arch_handle = archived["archivedProjects"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    p.projects.pop();
    assert_eq!(
        p.project(json!({"action":"pin","handle":arch_handle,"pinned":true})),
        Err("project_unavailable")
    );

    // Unarchive invalidates the archived handle; replaying unarchive must not wake Node.
    let restored = p
        .project(json!({"action":"unarchive","handle":arch_handle}))
        .unwrap();
    let new_handle = restored["project"]["handle"].as_str().unwrap().to_owned();
    assert_ne!(new_handle, arch_handle);
    assert_ne!(new_handle, active_handle);
    p.projects.push((path.clone(), new_handle.clone()));
    assert_eq!(
        p.project(json!({"action":"unarchive","handle":arch_handle})),
        Err("project_unavailable")
    );

    // Re-archive then re-open via addProject also invalidates the archived handle.
    let archived2 = p
        .project(json!({"action":"archive","handle":new_handle}))
        .unwrap();
    let arch_handle2 = archived2["archivedProjects"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    p.projects.pop();
    let reopened = p
        .project(json!({"action":"addProject","path":second}))
        .unwrap();
    p.projects.push((
        reopened["project"]["path"].as_str().unwrap().to_owned(),
        reopened["project"]["handle"].as_str().unwrap().to_owned(),
    ));
    assert_eq!(
        p.project(json!({"action":"unarchive","handle":arch_handle2})),
        Err("project_unavailable")
    );

    // Session archive/restore handle transitions:
    // Restoring an active session handle returns conflict locally.
    assert_eq!(
        p.session(json!({"action":"restore","handle":"a"})),
        Err("conflict")
    );
    p.session(json!({"action":"archive","handle":"a"})).unwrap();
    // Simulate broker removing active session handle on archive.
    p.sessions.retain(|(id, _)| id != "antigravity");
    // Archived session handle is restricted for readControlState and conflicted for active edits.
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"a"})),
        Err(RESTRICTED)
    );
    assert_eq!(
        p.session(json!({"action":"rename","handle":"a","title":"nope"})),
        Err("conflict")
    );
    assert_eq!(
        p.session(json!({"action":"markUnread","handle":"a","unread":true})),
        Err("conflict")
    );

    // Restore puts session back; re-restoring active handle conflicts; readControlState works again.
    p.session(json!({"action":"restore","handle":"a"})).unwrap();
    p.sessions.push(("antigravity".into(), "a".into()));
    assert_eq!(
        p.session(json!({"action":"restore","handle":"a"})),
        Err("conflict")
    );
    assert!(
        p.session(json!({"action":"readControlState","handle":"a"}))
            .is_ok()
    );
}

#[test]
fn multi_root_project_and_session_indices_protect_activity_archiving_and_restore() {
    let mut p = Profile::new();
    let state = p.dir.path().join("state");
    let primary = p.dir.path().join("project");
    let extra = p.dir.path().join("extra-root");
    let extra_repo = extra.join("sub-repo");
    fs::create_dir_all(&extra_repo).unwrap();

    // Seed primary project with an extra folder and remembered repositories (relative + absolute).
    fs::write(
        state.join("projects.json"),
        json!({
            "version": 1,
            "projects": [{
                "name": "project",
                "path": primary,
                "folders": [extra],
                "rememberedRepositories": ["local-sub", extra_repo],
                "addedAt": 1,
                "lastOpenedAt": 1
            }]
        })
        .to_string(),
    )
    .unwrap();

    // Seed sessions: one in the extra folder (without projectOwner), a subagent with newer activity,
    // and an archived multi-root session with projectOwner.
    fs::write(
        state.join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [
                {
                    "id": "extra-user",
                    "agentId": "antigravity",
                    "projectPath": extra,
                    "acpSessionId": "acp-1",
                    "title": "Extra work",
                    "origin": "user",
                    "description": null,
                    "parentId": null,
                    "branch": null,
                    "createdAt": 1,
                    "updatedAt": 500,
                    "lastViewedAt": 500
                },
                {
                    "id": "extra-sub",
                    "agentId": "antigravity",
                    "projectPath": extra,
                    "acpSessionId": "acp-2",
                    "title": "Subagent",
                    "origin": "subagent",
                    "description": "helper",
                    "parentId": "extra-user",
                    "branch": null,
                    "createdAt": 2,
                    "updatedAt": 750,
                    "lastViewedAt": 750
                },
                {
                    "id": "multi-archived",
                    "agentId": "antigravity",
                    "projectPath": extra,
                    "projectOwner": primary,
                    "acpSessionId": "acp-3",
                    "title": "Old multi-root",
                    "origin": "user",
                    "description": null,
                    "parentId": null,
                    "branch": null,
                    "createdAt": 1,
                    "updatedAt": 400,
                    "lastViewedAt": 400,
                    "archivedAt": 300
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    p.sessions = vec![("extra-user".into(), "u1".into())];

    // 1. projects.list rolls up extra-folder & subagent activity onto the owning primary project.
    let listed = p.project(json!({"action":"list"})).unwrap();
    assert_eq!(listed["projects"][0]["lastActivityAt"], 750);

    // 2. archiveCheck reports active extra-folder session (even case-varied on Windows).
    let check = p
        .project(json!({"action":"archiveCheck","handle":"p"}))
        .unwrap();
    assert_eq!(check["activeSessions"], 1);
    assert_eq!(check["needsConfirm"], true);

    // 3. Restoring an archived multi-root extra-folder session succeeds natively and resolves primary project.
    let archived_page = p.session(json!({"action":"list","page":0})).unwrap();
    let multi_handle = archived_page["sessions"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    let restored = p
        .session(json!({"action":"restore","handle":multi_handle}))
        .unwrap();
    assert_eq!(restored["project"]["handle"], "p");
    assert_eq!(restored["projectFailed"], false);
    assert_eq!(restored["session"]["archivedAt"], Value::Null);

    // 4. Removing the extra folder via projects.update prunes its absolute rememberedRepository
    //    while keeping relative ones intact.
    p.project(json!({"action":"update","handle":"p","folders":[primary]}))
        .unwrap();
    let saved = Index::projects(p.dir.path()).unwrap().value;
    assert!(saved["projects"][0].get("folders").is_none());
    assert_eq!(
        saved["projects"][0]["rememberedRepositories"],
        json!(["local-sub"])
    );

    // 5. projects.archive cascades archiving active owned sessions natively.
    let archived = p.project(json!({"action":"archive","handle":"p"})).unwrap();
    assert_eq!(archived["archivedPath"], json!(primary));
}

#[test]
fn read_control_state_projects_project_hooks_and_any_head_worktree_and_rejects_corrupt_state() {
    let mut p = Profile::new();
    let state = p.dir.path().join("state");
    let folder = p.dir.path().join("project");

    // 1. Unsettled project_hooks (`decision: null`) in plain JSON projects pendingHooks natively.
    let unsettled_hook = json!({
        "id": "h-pending",
        "kind": "project_hooks",
        "decision": null,
        "hooks": [{"event": "PreToolUse", "target": "Bash"}]
    })
    .to_string();
    create_threads_db(
        p.dir.path(),
        20,
        &[("antigravity", "antigravity", "upstream", 1)],
        &[("antigravity", 0, 0, "project_hooks", &unsettled_hook, None)],
    );
    let plain_hooks = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(
        plain_hooks["state"]["pendingHooks"],
        json!([{"entryId": "h-pending", "harness": "claude-code"}])
    );

    // 2. Unsettled project_hooks stored in zstd column also projects pendingHooks natively.
    let unsettled_zstd = zstd::stream::encode_all(unsettled_hook.as_bytes(), 1).unwrap();
    fs::remove_file(state.join("threads.db")).unwrap();
    create_threads_db(
        p.dir.path(),
        20,
        &[("antigravity", "antigravity", "upstream", 1)],
        &[(
            "antigravity",
            0,
            0,
            "project_hooks",
            "",
            Some(&unsettled_zstd),
        )],
    );
    let zstd_hooks = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(
        zstd_hooks["state"]["pendingHooks"],
        json!([{"entryId": "h-pending", "harness": "claude-code"}])
    );

    // 3. Unrecognized project_hooks decision fails closed with request_failed.
    let bad_hook = json!({
        "id": "h-bad",
        "kind": "project_hooks",
        "decision": "unexpected",
        "hooks": []
    })
    .to_string();
    fs::remove_file(state.join("threads.db")).unwrap();
    create_threads_db(
        p.dir.path(),
        20,
        &[("antigravity", "antigravity", "upstream", 1)],
        &[("antigravity", 0, 0, "project_hooks", &bad_hook, None)],
    );
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"a"})),
        Err(FAILED)
    );

    // 4. Settled project_hooks (`decision: "use"`) succeeds locally with `pendingHooks: []`.
    let settled_hook = json!({
        "id": "h-ok",
        "kind": "project_hooks",
        "decision": "use",
        "hooks": [{"event": "PreToolUse", "target": "Bash"}]
    })
    .to_string();
    fs::remove_file(state.join("threads.db")).unwrap();
    create_threads_db(
        p.dir.path(),
        20,
        &[("antigravity", "antigravity", "upstream", 1)],
        &[("antigravity", 0, 0, "project_hooks", &settled_hook, None)],
    );
    let ok = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(ok["state"]["pendingHooks"], json!([]));

    // 5. Corrupt state/folder-questions.json fails closed with request_failed.
    fs::write(state.join("folder-questions.json"), "{bad").unwrap();
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"a"})),
        Err(FAILED)
    );
    fs::remove_file(state.join("folder-questions.json")).unwrap();

    // 6. Removed-branch worktree with mismatched thread head reads entries via anyHead fallback.
    fs::remove_file(state.join("threads.db")).unwrap();
    create_threads_db(
        p.dir.path(),
        20,
        &[("antigravity", "antigravity", "other-acp", 1)],
        &[("antigravity", 0, 0, "project_hooks", &unsettled_hook, None)],
    );
    let mut sessions_index = Index::sessions(p.dir.path()).unwrap();
    sessions_index.value["sessions"][0]["worktree"] = json!({
        "path": folder.join("wt"),
        "branch": "feat/old",
        "base": "main",
        "removed": "branch"
    });
    sessions_index.save().unwrap();
    let any_head = p
        .session(json!({"action":"readControlState","handle":"a"}))
        .unwrap();
    assert_eq!(
        any_head["state"]["pendingHooks"],
        json!([{"entryId": "h-pending", "harness": "claude-code"}])
    );

    // 7. Subagent under an unlisted routine parent is restricted.
    fs::write(
        state.join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [
                {
                    "id": "routine-1",
                    "agentId": "antigravity",
                    "projectPath": folder,
                    "acpSessionId": "r-acp",
                    "title": "Routine",
                    "origin": "routine",
                    "description": null,
                    "parentId": null,
                    "branch": null,
                    "createdAt": 1,
                    "updatedAt": 5,
                    "lastViewedAt": 5
                },
                {
                    "id": "routine-sub",
                    "agentId": "antigravity",
                    "projectPath": folder,
                    "acpSessionId": "rs-acp",
                    "title": "Sub",
                    "origin": "subagent",
                    "description": "helper",
                    "parentId": "routine-1",
                    "branch": null,
                    "createdAt": 2,
                    "updatedAt": 6,
                    "lastViewedAt": 6
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    p.sessions = vec![("routine-sub".into(), "rs".into())];
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"rs"})),
        Err(RESTRICTED)
    );
}

#[test]
fn archive_purges_drafts_and_rejects_corrupt_or_pending_state_before_writing() {
    let mut p = Profile::new();
    let state = p.dir.path().join("state");
    let drafts_path = p.dir.path().join("composer-drafts.json");
    let original_sessions = Index::sessions(p.dir.path()).unwrap().original;

    // 1. Corrupt draft store fails closed before writing sessions.json.
    fs::write(&drafts_path, "{corrupt").unwrap();
    assert_eq!(
        p.session(json!({"action":"archive","handle":"a"})),
        Err(FAILED)
    );
    assert_eq!(
        Index::sessions(p.dir.path()).unwrap().original,
        original_sessions
    );
    assert!(p.manager.archived_session("a").is_none());

    // 2. Valid drafts store with entries for both sessions.
    fs::write(
        &drafts_path,
        json!({
            "version": 1,
            "sessions": {
                "antigravity": {
                    "draft": "unsent prompt",
                    "stash": [],
                    "updatedAt": 150
                },
                "codex": {
                    "draft": "other draft",
                    "stash": [],
                    "updatedAt": 150
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    // 3. Pending folder question for this session blocks archive with session_busy before writing.
    fs::write(
        state.join("folder-questions.json"),
        json!({
            "version": 1,
            "sessions": {
                "antigravity": {
                    "entryId": "q-1",
                    "folder": "f",
                    "cwd": p.dir.path().join("project"),
                    "servers": [],
                    "settings": null
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        p.session(json!({"action":"archive","handle":"a"})),
        Err("session_busy")
    );
    assert_eq!(
        Index::sessions(p.dir.path()).unwrap().original,
        original_sessions
    );
    fs::remove_file(state.join("folder-questions.json")).unwrap();

    // 4. Pending `project-move-request.json` rejects session and project writes with conflict.
    fs::write(state.join("project-move-request.json"), "{}").unwrap();
    assert_eq!(
        p.session(json!({"action":"archive","handle":"a"})),
        Err("conflict")
    );
    assert_eq!(
        p.project(json!({"action":"archiveCheck","handle":"p"})),
        Err("conflict")
    );
    fs::remove_file(state.join("project-move-request.json")).unwrap();

    // 5. Archiving `antigravity` with `draftedOn` and a draft succeeds locally, clears draftedOn,
    //    and purges its draft while preserving `codex`'s draft.
    let mut with_drafted_on = Index::sessions(p.dir.path()).unwrap();
    with_drafted_on.value["sessions"][0]["draftedOn"] = json!(["local"]);
    with_drafted_on.save().unwrap();
    assert!(p.session(json!({"action":"archive","handle":"a"})).is_ok());
    assert!(Index::sessions(p.dir.path()).unwrap().value["sessions"][0]["draftedOn"].is_null());
    assert!(!crate::desktop::drafts::has_session_draft(p.dir.path(), "antigravity").unwrap());
    assert!(crate::desktop::drafts::has_session_draft(p.dir.path(), "codex").unwrap());

    // 6. `projects.archive` fails closed on corrupt drafts before writing projects.json.
    let mut all_archived = Index::sessions(p.dir.path()).unwrap();
    for row in all_archived.value["sessions"].as_array_mut().unwrap() {
        row["archivedAt"] = json!(200);
    }
    all_archived.save().unwrap();
    let projects_before = Index::projects(p.dir.path()).unwrap().original;
    fs::write(&drafts_path, "{corrupt").unwrap();
    assert_eq!(
        p.project(json!({"action":"archive","handle":"p"})),
        Err(FAILED)
    );
    assert_eq!(
        Index::projects(p.dir.path()).unwrap().original,
        projects_before
    );

    // 7. Restoring a valid drafts store lets `projects.archive` commit and purge `codex`'s draft.
    fs::write(
        &drafts_path,
        json!({
            "version": 1,
            "sessions": {
                "codex": {
                    "draft": "other draft",
                    "stash": [],
                    "updatedAt": 150
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    assert!(p.project(json!({"action":"archive","handle":"p"})).is_ok());
    assert!(!crate::desktop::drafts::has_session_draft(p.dir.path(), "codex").unwrap());
}

#[test]
fn same_process_archive_restore_handles_roundtrip_and_stay_mutually_exclusive() {
    let mut p = Profile::new();

    // 1. Archive in Rust, then simulate broker removing active handle.
    let archived = p.session(json!({"action":"archive","handle":"a"})).unwrap();
    assert_eq!(archived["session"]["archivedAt"], 200);
    p.sessions.retain(|(id, _)| id != "antigravity");
    assert_eq!(p.manager.archived_session("a"), Some("antigravity"));

    // 2. Roundtrip `Management` through JSON (the exact `Resume.archives` handoff to Node).
    let serialized = serde_json::to_value(&p.manager).unwrap();
    assert_eq!(
        serialized["archivedSessions"]["antigravity"],
        json!([200, "a"])
    );
    p.manager = serde_json::from_value(serialized).unwrap();
    assert_eq!(p.manager.archived_session("a"), Some("antigravity"));

    // 3. Listing archived sessions keeps handle "a" and does not leak active handles.
    let page = p.session(json!({"action":"list","page":0})).unwrap();
    assert_eq!(page["sessions"][0]["handle"], "a");
    assert_eq!(
        p.session(json!({"action":"rename","handle":"a","title":"nope"})),
        Err("conflict")
    );
    assert_eq!(
        p.session(json!({"action":"readControlState","handle":"a"})),
        Err(RESTRICTED)
    );

    // 4. Colliding handle on a different active session rejects restore with `conflict`.
    p.sessions.push(("other-active".into(), "a".into()));
    assert_eq!(
        p.session(json!({"action":"restore","handle":"a"})),
        Err("conflict")
    );
    p.sessions.pop();

    // 5. Restore in Rust clears `archived_sessions` and returns handle "a" for broker re-registration.
    let restored = p.session(json!({"action":"restore","handle":"a"})).unwrap();
    assert_eq!(restored["session"]["id"], "antigravity");
    assert_eq!(restored["session"]["handle"], "a");
    assert_eq!(restored["session"]["archivedAt"], Value::Null);
    assert!(p.manager.archived_session("a").is_none());
    assert!(p.manager.is_empty());
    p.sessions.push(("antigravity".into(), "a".into()));

    // 6. Active operations work again with the restored handle; restoring again conflicts.
    assert_eq!(
        p.session(json!({"action":"restore","handle":"a"})),
        Err("conflict")
    );
    assert!(
        p.session(json!({"action":"rename","handle":"a","title":"Back"}))
            .is_ok()
    );
    assert!(
        p.session(json!({"action":"readControlState","handle":"a"}))
            .is_ok()
    );

    // 7. Project unarchive rejects if the same path is still present in active handles.
    let second = p.dir.path().join("second");
    fs::create_dir(&second).unwrap();
    let added = p
        .project(json!({"action":"addProject","path":second}))
        .unwrap();
    let second_path = added["project"]["path"].as_str().unwrap().to_owned();
    let second_handle = added["project"]["handle"].as_str().unwrap().to_owned();
    p.projects
        .push((second_path.clone(), second_handle.clone()));
    let archived_proj = p
        .project(json!({"action":"archive","handle":second_handle}))
        .unwrap();
    let arch_proj_handle = archived_proj["archivedProjects"][0]["handle"]
        .as_str()
        .unwrap()
        .to_owned();
    // Keep active handle to simulate stale/non-exclusive caller state: unarchive must refuse.
    assert_eq!(
        p.project(json!({"action":"unarchive","handle":arch_proj_handle})),
        Err("project_unavailable")
    );
}

#[test]
fn authorization_and_privacy_boundaries_for_links_parents_inspect_and_extra_folders() {
    let mut p = Profile::new();
    let state = p.dir.path().join("state");
    let primary = p.dir.path().join("project");
    let extra = p.dir.path().join("extra");
    fs::create_dir(&extra).unwrap();

    // 1. Opening an existing active project's extra folder without `asNew` resolves the owning project.
    p.project(json!({"action":"update","handle":"p","folders":[extra]}))
        .unwrap();
    let check_open = p
        .project(json!({"action":"checkOpen","path":extra}))
        .unwrap();
    assert_eq!(check_open["lost"], Value::Null);
    let added_extra = p
        .project(json!({"action":"addProject","path":extra}))
        .unwrap();
    assert_eq!(added_extra["project"]["handle"], "p");

    // 2. Parent/child, subagent openLinked, archived child restore, and inspectArchive boundaries.
    fs::write(
        state.join("sessions.json"),
        json!({
            "version": 1,
            "sessions": [
                {
                    "id": "parent-active",
                    "agentId": "antigravity",
                    "projectPath": primary,
                    "acpSessionId": "acp-p",
                    "title": "Parent",
                    "origin": "user",
                    "description": null,
                    "parentId": null,
                    "branch": null,
                    "createdAt": 1,
                    "updatedAt": 10,
                    "lastViewedAt": 10
                },
                {
                    "id": "child-archived",
                    "agentId": "antigravity",
                    "projectPath": primary,
                    "acpSessionId": "acp-c",
                    "title": "Archived child",
                    "origin": "user",
                    "description": null,
                    "parentId": "parent-active",
                    "branch": null,
                    "createdAt": 2,
                    "updatedAt": 9,
                    "lastViewedAt": 9,
                    "archivedAt": 150
                },
                {
                    "id": "sub-active",
                    "agentId": "antigravity",
                    "projectPath": primary,
                    "acpSessionId": "acp-s",
                    "title": "Worker",
                    "origin": "subagent",
                    "description": "helper",
                    "parentId": "parent-active",
                    "branch": null,
                    "createdAt": 3,
                    "updatedAt": 11,
                    "lastViewedAt": 11
                },
                {
                    "id": "parent-archived",
                    "agentId": "antigravity",
                    "projectPath": primary,
                    "acpSessionId": "acp-pa",
                    "title": "Archived parent",
                    "origin": "user",
                    "description": null,
                    "parentId": null,
                    "branch": null,
                    "createdAt": 1,
                    "updatedAt": 5,
                    "lastViewedAt": 5,
                    "archivedAt": 120
                },
                {
                    "id": "nested-archived",
                    "agentId": "antigravity",
                    "projectPath": primary,
                    "acpSessionId": "acp-na",
                    "title": "Nested archived",
                    "origin": "user",
                    "description": null,
                    "parentId": "parent-archived",
                    "branch": null,
                    "createdAt": 2,
                    "updatedAt": 6,
                    "lastViewedAt": 6,
                    "archivedAt": 130
                },
                {
                    "id": "solo-queued",
                    "agentId": "antigravity",
                    "projectPath": primary,
                    "acpSessionId": "acp-q",
                    "title": "Queued",
                    "origin": "user",
                    "description": null,
                    "parentId": null,
                    "branch": null,
                    "createdAt": 1,
                    "updatedAt": 7,
                    "lastViewedAt": 7,
                    "queue": [{"id":"q1","text":"hi"}]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    p.sessions = vec![
        ("parent-active".into(), "hp".into()),
        ("sub-active".into(), "hs".into()),
        ("solo-queued".into(), "hq".into()),
    ];

    // Archived child projected in `sessions.list` must not leak `parentId`.
    let listed = p.session(json!({"action":"list","page":0})).unwrap();
    let child_row = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "child-archived")
        .unwrap();
    assert!(child_row.get("parentId").is_none());

    // `openLinked` on an active linkable subagent succeeds natively.
    let linked = p
        .session(json!({"action":"openLinked","sessionId":"sub-active"}))
        .unwrap();
    assert_eq!(linked["action"], "openLinked");
    assert_eq!(linked["session"]["id"], "sub-active");
    assert_eq!(linked["session"]["handle"], "hs");

    // `inspectArchive` rejects a subagent handle and reports queued work natively.
    assert_eq!(
        p.session(json!({"action":"inspectArchive","handles":["hs"]})),
        Err(RESTRICTED)
    );
    let inspected_q = p
        .session(json!({"action":"inspectArchive","handles":["hq"]}))
        .unwrap();
    assert_eq!(
        inspected_q["runningWork"]["items"],
        json!([{"handle":"hq"}])
    );

    // `restore` for an archived child under an archived parent restores the ancestor chain natively
    // even when threads.db is absent.
    let mut seeded: Value = serde_json::to_value(&p.manager).unwrap();
    seeded["archivedSessions"]["nested-archived"] = json!([130, "h-nested"]);
    p.manager = serde_json::from_value(seeded).unwrap();
    let restored_nested = p
        .session(json!({"action":"restore","handle":"h-nested"}))
        .unwrap();
    assert_eq!(restored_nested["session"]["id"], "nested-archived");
    assert_eq!(restored_nested["session"]["archivedAt"], Value::Null);
    assert_eq!(restored_nested["session"]["parentId"], "parent-archived");
    let after_restore = Index::sessions(p.dir.path()).unwrap().value;
    let parent_row = after_restore["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "parent-archived")
        .unwrap();
    assert!(parent_row.get("archivedAt").is_none());
}
