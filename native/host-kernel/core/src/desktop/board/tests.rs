use super::*;
use crate::desktop::history::message_anchor;
use std::collections::HashSet;

const SECRET: &str = "sk-live-secret-token-1234567890abcdef";

#[test]
fn parses_and_validates_all_board_requests_strictly() {
    assert_eq!(
        parse_request(&json!({"action": "list"})),
        Ok(BoardRequest::List)
    );
    assert_eq!(
        parse_request(&json!({"action": "list", "extraField": true})),
        Err("unexpected_field")
    );
    assert_eq!(
        parse_request(&json!({"action": "unknownOp"})),
        Err("unsupported_op")
    );
    assert_eq!(parse_request(&json!(null)), Err("invalid_request"));

    assert_eq!(
        parse_request(&json!({
            "action": "output",
            "taskId": "bg-1",
            "beforeOffset": 128,
            "maxBytes": 4096
        })),
        Ok(BoardRequest::Output {
            task_id: "bg-1".into(),
            before_offset: Some(128),
            max_bytes: 4096,
        })
    );
    assert_eq!(
        parse_request(&json!({"action": "output", "taskId": "   "})),
        Err("invalid_entry")
    );
    assert_eq!(
        parse_request(&json!({"action": "output", "taskId": "bad\x07id"})),
        Err("invalid_entry")
    );
    assert_eq!(
        parse_request(&json!({"action": "output", "taskId": "bg-1", "beforeOffset": 0})),
        Err("invalid_request")
    );
    assert_eq!(
        parse_request(&json!({"action": "output", "taskId": "bg-1", "maxBytes": 512})),
        Err("invalid_request")
    );

    assert_eq!(
        parse_request(&json!({"action": "stop", "taskId": "bg-1"})),
        Ok(BoardRequest::Stop {
            task_id: "bg-1".into()
        })
    );
    assert_eq!(
        parse_request(&json!({"action": "stop", "taskId": "bg-1", "confirmed": true})),
        Ok(BoardRequest::Stop {
            task_id: "bg-1".into()
        })
    );
    assert_eq!(
        parse_request(&json!({"action": "stop", "taskId": "bg-1", "confirmed": false})),
        Err("operation_restricted")
    );

    let many_urls: Vec<String> = (1..=65)
        .map(|i| format!("https://github.com/Fox/Kettu/issues/{i}"))
        .collect();
    assert_eq!(
        parse_request(&json!({"action": "githubSync", "urls": many_urls})),
        Err("invalid_request")
    );

    let dedup = parse_request(&json!({
        "action": "githubSync",
        "urls": [
            " https://github.com/Fox/Kettu/pull/42 ",
            "https://github.com/Fox/Kettu/pull/42",
            "https://github.com/Fox/Kettu/issues/9"
        ],
        "fresh": true
    }))
    .unwrap();
    let BoardRequest::GitHubSync { urls, fresh } = dedup else {
        panic!("expected githubSync");
    };
    assert!(fresh);
    assert_eq!(urls.len(), 2);
    assert_eq!(urls[0].kind, GitHubRefKind::Pull);
    assert_eq!(urls[1].kind, GitHubRefKind::Issues);
}

#[test]
fn sanitizes_ansi_control_chars_and_masks_credentials() {
    let raw = format!(
        "\x1b[31mError\x1b[0m API_KEY={SECRET}\r\nAuthorization: Bearer supersecrettokenvalue\n--token {SECRET}\nhttps://user:pass123@example.com/hook\nline ok\x07\n"
    );
    let out = sanitize_board_text(&raw, true, MAX_OUTPUT_CHARS);
    assert!(!out.contains(SECRET));
    assert!(!out.contains("supersecrettokenvalue"));
    assert!(!out.contains("pass123"));
    assert!(!out.contains('\x1b'));
    assert!(!out.contains('\x07'));
    assert!(out.contains("API_KEY=[REDACTED]"));
    assert!(out.contains("Authorization: Bearer [REDACTED]"));
    assert!(out.contains("--token [REDACTED]"));
    assert!(out.contains("https://user:[REDACTED]@example.com/hook"));

    let zh_marker = with_truncated_marker("", "zh-CN");
    assert!(zh_marker.starts_with('\u{2026}'));
    assert!(zh_marker.contains("\u{66f4}\u{65e9}\u{8f93}\u{51fa}"));

    let en_marker = with_truncated_marker("tail line", "en");
    assert!(en_marker.starts_with("\u{2026} (earlier output truncated; cannot load further)\n"));
    assert!(en_marker.ends_with("tail line"));
}

#[test]
fn projects_background_tasks_with_sorting_anchors_and_permissions() {
    let tasks = vec![
        json!({
            "id": "bg-ended",
            "kind": "shell",
            "title": "Build app",
            "command": format!("pnpm build --token {SECRET}"),
            "status": "completed",
            "startedAt": 1000,
            "endedAt": 2000,
            "summary": "Finished (exit code 0)",
            "entryId": "entry-1",
            "stopCapability": "native",
            "outputReadable": true,
        }),
        json!({
            "id": "bg-running",
            "kind": "monitor",
            "title": "\x1b[32mWatch tests\x1b[0m",
            "command": "https://user:pass123@example.com/hook",
            "status": "running",
            "startedAt": 3000,
            "endedAt": null,
            "summary": null,
            "entryId": "entry-2",
            "stopCapability": "process_tree",
            "outputReadable": true,
            "daemon": true,
        }),
        json!({
            "id": "bg-sched",
            "kind": "other",
            "title": "Nightly check",
            "status": "running",
            "startedAt": 2500,
            "endedAt": null,
            "summary": null,
            "stopCapability": "ask_agent",
            "outputReadable": true,
            "schedule": { "mode": "cron", "cron": "0 * * * *" },
        }),
        json!({
            "id": "bg-nostop",
            "kind": "shell",
            "title": "Locked command",
            "status": "running",
            "startedAt": 2200,
            "endedAt": null,
            "summary": null,
            "entryId": "entry-3",
            "stopCapability": "none",
            "outputReadable": false,
        }),
    ];

    let list = project_background_tasks("session-1", &tasks, false, false);
    assert_eq!(list["action"], "list");
    assert_eq!(list["totalTasks"], 4);
    assert_eq!(list["truncated"], false);
    let arr = list["tasks"].as_array().unwrap();
    let ids: Vec<&str> = arr.iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["bg-running", "bg-sched", "bg-nostop", "bg-ended"]);
    assert_eq!(arr[0]["title"], "Watch tests");
    assert_eq!(
        arr[0]["command"],
        "https://user:[REDACTED]@example.com/hook"
    );
    assert_eq!(
        arr[0]["entryAnchor"],
        message_anchor("session-1", "entry-2")
    );
    assert_eq!(arr[0]["stopCapability"], "process_tree");
    assert_eq!(arr[0]["outputReadable"], true);
    assert_eq!(arr[0]["daemon"], true);
    assert_eq!(arr[1]["kind"], "cron");
    assert_eq!(arr[1]["outputReadable"], false);
    assert_eq!(arr[3]["stopCapability"], "none");
    assert!(!list.to_string().contains(SECRET));
    assert!(!list.to_string().contains("pass123"));

    // Read-only bot_work or archived disables stopCapability while keeping outputReadable.
    let ro = project_background_tasks("session-1", &tasks, true, false);
    assert_eq!(ro["tasks"][0]["stopCapability"], "none");
    assert_eq!(ro["tasks"][0]["outputReadable"], true);

    // Runaway task counts stay bounded to MAX_TASKS (256).
    let runaway: Vec<Value> = (0..260)
        .map(|i| {
            json!({
                "id": format!("bg-{i}"),
                "kind": "shell",
                "title": format!("Task {i}"),
                "status": "completed",
                "startedAt": 1000 + i,
                "endedAt": 2000 + i,
                "summary": null,
                "stopCapability": "none",
                "outputReadable": false,
            })
        })
        .collect();
    let bounded = project_background_tasks("session-1", &runaway, false, false);
    assert_eq!(bounded["totalTasks"], 260);
    assert_eq!(bounded["tasks"].as_array().unwrap().len(), MAX_TASKS);
    assert_eq!(bounded["truncated"], true);
}

#[test]
fn verifies_subagent_ownership_across_nested_chains_and_cycles() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("state")).unwrap();
    fs::write(
        dir.path().join("state/sessions.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "sessions": [
                {"id": "session-1", "parentId": null, "archivedAt": null},
                {"id": "child-1", "parentId": "session-1", "archivedAt": null},
                {"id": "grandchild-1", "parentId": "child-1", "archivedAt": null},
                {"id": "archived-child", "parentId": "session-1", "archivedAt": 1234},
                {"id": "cycle-a", "parentId": "cycle-b", "archivedAt": null},
                {"id": "cycle-b", "parentId": "cycle-a", "archivedAt": null},
                {"id": "foreign-1", "parentId": "other-root", "archivedAt": null},
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    assert_eq!(
        verify_subagent_ownership(dir.path(), "session-1", "child-1"),
        Ok(true)
    );
    assert_eq!(
        verify_subagent_ownership(dir.path(), "session-1", "grandchild-1"),
        Ok(true)
    );
    assert_eq!(
        verify_subagent_ownership(dir.path(), "session-1", "session-1"),
        Ok(false)
    );
    assert_eq!(
        verify_subagent_ownership(dir.path(), "session-1", "archived-child"),
        Ok(false)
    );
    assert_eq!(
        verify_subagent_ownership(dir.path(), "session-1", "cycle-a"),
        Ok(false)
    );
    assert_eq!(
        verify_subagent_ownership(dir.path(), "session-1", "foreign-1"),
        Ok(false)
    );
}

#[test]
fn slices_file_and_memory_logs_with_utf8_alignment_and_safe_path_confinement() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let log_file =
        agy_task_log_file_from_task_id("conv/task-88", "sess-1", home, "antigravity-cli")
            .expect("safe log path");
    fs::create_dir_all(log_file.parent().unwrap()).unwrap();
    let payload = format!("{}{}", "a".repeat(1200), "\u{4e2d}\u{6587}tail\n");
    fs::write(&log_file, payload.as_bytes()).unwrap();

    let tail = read_file_log_slice(&log_file, None, MIN_LOG_BYTES).unwrap();
    assert!(tail.has_earlier);
    assert!(tail.start_offset > 0);
    assert_eq!(tail.end_offset, payload.len() as u64);
    assert!(tail.output.ends_with("\u{4e2d}\u{6587}tail\n"));

    let earlier = read_file_log_slice(&log_file, Some(tail.start_offset), MIN_LOG_BYTES).unwrap();
    assert_eq!(earlier.start_offset, 0);
    assert_eq!(earlier.end_offset, tail.start_offset);
    assert!(!earlier.has_earlier);

    // Path traversal outside tasks dir is rejected.
    let bad = log_file.parent().unwrap().join("../secret.log");
    assert!(resolve_safe_agy_task_log_file(&bad, "sess-1", home, "antigravity-cli").is_none());
    assert!(
        agy_task_log_file_from_task_id("../escape", "sess-1", home, "antigravity-cli").is_none()
    );
}

#[test]
fn maps_github_refs_checks_autofix_eligibility_and_persists_watches() {
    let pr = github::map_pull_request_json(&json!({
        "url": "https://github.com/Fox/Kettu/pull/42",
        "number": 42,
        "title": "Fix terminal parity",
        "state": "OPEN",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": "feat/term",
        "baseRefName": "main",
        "headRefOid": "deadbeef",
        "reviewDecision": "",
        "mergeStateStatus": "CLEAN",
        "statusCheckRollup": [
            {"status": "COMPLETED", "conclusion": "SUCCESS", "name": "lint"},
            {"status": "COMPLETED", "conclusion": "FAILURE", "name": "test"}
        ],
        "additions": 120,
        "deletions": 30,
        "updatedAt": "2026-01-01T00:00:00Z"
    }))
    .unwrap();
    assert!(is_auto_fix_eligible(&pr));
    let wire_pr = project_pull_request_ref(&pr.url, &pr);
    assert_eq!(wire_pr["kind"], "pull");
    assert_eq!(wire_pr["checksState"], "failing");
    assert_eq!(wire_pr["checksPassed"], 1);
    assert_eq!(wire_pr["checksFailed"], 1);
    assert_eq!(wire_pr["autoFixEligible"], true);

    let mut cross_pr = pr.clone();
    cross_pr.cross_repository = true;
    assert!(!is_auto_fix_eligible(&cross_pr));

    assert_eq!(
        github::parse_github_remote_owner_repo("git@github.com:Fox/Kettu.git"),
        Some(("Fox".into(), "Kettu".into()))
    );
    assert_eq!(
        github::parse_github_remote_owner_repo("https://github.com/Fox/Kettu.git"),
        Some(("Fox".into(), "Kettu".into()))
    );

    let profile = tempfile::tempdir().unwrap();
    let enabled =
        autofix::toggle_watch(profile.path(), "/workspace/demo", &pr, true, 5000).unwrap();
    assert_eq!(enabled.phase, "watching");

    let urls = HashSet::from([pr.url.clone()]);
    let snap = autofix::snapshot_for_project(profile.path(), "/workspace/demo", &urls).unwrap();
    assert_eq!(snap.len(), 1);
    assert_eq!(snap[0].phase, "watching");

    let retried = autofix::retry_watch(profile.path(), &pr.url, 6000).unwrap();
    assert_eq!(retried.phase, "watching");
    assert_eq!(retried.summary.as_deref(), Some("Retrying AutoFix watch"));

    let disabled =
        autofix::toggle_watch(profile.path(), "/workspace/demo", &pr, false, 7000).unwrap();
    assert_eq!(disabled.phase, "idle");
    assert_eq!(
        autofix::retry_watch(profile.path(), &pr.url, 8000),
        Err("invalid_request")
    );
    assert_eq!(
        autofix::retry_watch(
            profile.path(),
            "https://github.com/Fox/Kettu/pull/999",
            8000
        ),
        Err("not_found")
    );
}

#[test]
fn builds_sanitized_default_cancel_prompts() {
    let with_cmd = default_cancel_task_prompt(&json!({
        "id": "sched-1",
        "title": "\x1b[32mPoll CI\x1b[0m",
        "command": format!("cron --token {SECRET}")
    }));
    assert_eq!(
        with_cmd,
        "Please cancel the scheduled background task \"Poll CI\" (cron --token [REDACTED])."
    );
    assert!(!with_cmd.contains(SECRET));
    assert!(!with_cmd.contains('\x1b'));

    let same_cmd = default_cancel_task_prompt(&json!({
        "id": "sched-2",
        "title": "Poll CI",
        "command": "Poll CI"
    }));
    assert_eq!(
        same_cmd,
        "Please cancel the scheduled background task \"Poll CI\"."
    );
}

#[test]
fn autofix_handles_disable_existing_journal_recovery_and_schema_guards() {
    let pr = github::map_pull_request_json(&json!({
        "url": "https://github.com/Fox/Kettu/pull/55",
        "number": 55,
        "title": "Autofix DB checks",
        "state": "OPEN",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": "feat/db",
        "baseRefName": "main",
        "headRefOid": "cafebabe",
        "reviewDecision": "CHANGES_REQUESTED",
        "mergeStateStatus": "CLEAN",
        "statusCheckRollup": [],
        "additions": 5,
        "deletions": 1,
        "updatedAt": "2026-01-02T00:00:00Z"
    }))
    .unwrap();

    let profile = tempfile::tempdir().unwrap();
    assert_eq!(
        autofix::disable_existing_watch(profile.path(), &pr.url, 1000),
        Ok(None)
    );
    autofix::toggle_watch(profile.path(), "/workspace/demo", &pr, true, 2000).unwrap();

    // Non-file sidecar (directory) is denied with operation_restricted.
    let journal_path = profile.path().join("state/threads.db-journal");
    fs::create_dir(&journal_path).unwrap();
    assert_eq!(
        autofix::disable_existing_watch(profile.path(), &pr.url, 3000),
        Err("operation_restricted")
    );
    fs::remove_dir(&journal_path).unwrap();

    // Zeroed rollback journal header recovers cleanly on read-write open.
    fs::write(&journal_path, vec![0u8; 512]).unwrap();
    let disabled = autofix::disable_existing_watch(profile.path(), &pr.url, 4000)
        .unwrap()
        .expect("existing watch");
    assert_eq!(disabled.phase, "idle");
    assert_eq!(disabled.summary, None);
    assert_eq!(disabled.project_path, "/workspace/demo");

    // Legacy schema without autofix_watches fails closed with request_failed.
    let legacy = tempfile::tempdir().unwrap();
    fs::create_dir_all(legacy.path().join("state")).unwrap();
    let conn = rusqlite::Connection::open(legacy.path().join("state/threads.db")).unwrap();
    conn.execute_batch(
        "PRAGMA user_version = 15; CREATE TABLE threads (session_id TEXT PRIMARY KEY);",
    )
    .unwrap();
    drop(conn);
    assert_eq!(autofix::get_watch(legacy.path(), &pr.url), Ok(None));
    assert_eq!(
        autofix::toggle_watch(legacy.path(), "/workspace/demo", &pr, true, 5000),
        Err("request_failed")
    );

    // Future schema version fails closed with request_failed.
    let future = tempfile::tempdir().unwrap();
    fs::create_dir_all(future.path().join("state")).unwrap();
    let conn = rusqlite::Connection::open(future.path().join("state/threads.db")).unwrap();
    conn.execute_batch("PRAGMA user_version = 99;").unwrap();
    drop(conn);
    assert_eq!(
        autofix::toggle_watch(future.path(), "/workspace/demo", &pr, true, 6000),
        Err("request_failed")
    );
}
