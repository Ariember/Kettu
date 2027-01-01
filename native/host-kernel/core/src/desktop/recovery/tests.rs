use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::fs_safe::{
    ERR_CONFLICT, ERR_HOST_START_FAILED, ERR_INVALID_REQUEST, remove_file_checked,
    write_state_file_checked,
};
use super::process::{
    ProcessProbe, START_SLACK_MS, filetime_ticks_to_epoch_ms, is_dead_unix_state,
    linux_start_time_ms, parse_linux_btime, parse_linux_proc_stat, probe_os_process,
};
use super::{recover, recover_with};

const NOW_MS: i64 = 1_764_200_000_000;

fn make_profile(root: &Path) -> PathBuf {
    let profile = root.join("Oinas");
    fs::create_dir_all(profile.join("state")).unwrap();
    profile
}

fn write_json(path: &Path, val: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_vec_pretty(val).unwrap()).unwrap();
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn session_record(id: &str, origin: &str, agent_id: &str, project_path: &str) -> Value {
    json!({
        "id": id,
        "agentId": agent_id,
        "acpSessionId": format!("acp-{id}"),
        "projectPath": project_path,
        "title": format!("Session {id}"),
        "createdAt": 1_764_100_000_000u64,
        "updatedAt": 1_764_100_000_000u64,
        "lastViewedAt": 1_764_100_000_000u64,
        "parentId": Value::Null,
        "origin": origin,
        "description": Value::Null,
        "branch": Value::Null,
    })
}

fn session_by_id<'a>(sessions_doc: &'a Value, id: &str) -> Option<&'a Value> {
    sessions_doc["sessions"]
        .as_array()?
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
}

fn dead_probe(_pid: u32) -> ProcessProbe {
    ProcessProbe::Gone
}

#[test]
fn missing_and_empty_profiles_are_noops() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("Oinas");
    assert_eq!(
        recover_with(&missing, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );
    assert!(!missing.exists());

    fs::create_dir_all(&missing).unwrap();
    assert_eq!(
        recover_with(&missing, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );
    assert!(!missing.join("state").exists());
}

#[test]
fn rejects_invalid_timestamps_and_unsafe_profiles() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());

    assert_eq!(
        recover_with(&profile, -1, None, 999, &dead_probe),
        Err(ERR_INVALID_REQUEST)
    );
    assert_eq!(
        recover_with(&profile, i64::MAX, None, 999, &dead_probe),
        Err(ERR_INVALID_REQUEST)
    );

    // Relative, empty, parent traversal, root, file-as-profile, reserved names.
    assert_eq!(
        recover_with(Path::new(""), NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    assert_eq!(
        recover_with(Path::new("Oinas"), NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    assert_eq!(
        recover_with(
            &tmp.path().join("a").join("..").join("Oinas"),
            NOW_MS,
            None,
            999,
            &dead_probe
        ),
        Err(ERR_HOST_START_FAILED)
    );
    let root_path = if cfg!(windows) {
        Path::new("C:\\")
    } else {
        Path::new("/")
    };
    assert_eq!(
        recover_with(root_path, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );

    let file_as_profile = tmp.path().join("not-a-dir");
    fs::write(&file_as_profile, b"x").unwrap();
    assert_eq!(
        recover_with(&file_as_profile, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );

    let reserved_kettu = tmp.path().join("Kettu");
    fs::create_dir_all(&reserved_kettu).unwrap();
    assert_eq!(
        recover_with(&reserved_kettu, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    let reserved_kettu_dev = tmp.path().join("Kettu Dev");
    fs::create_dir_all(&reserved_kettu_dev).unwrap();
    assert_eq!(
        recover_with(&reserved_kettu_dev, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );

    // Explicit KETTU_USER_DATA containment rejection.
    let electron_root = tmp.path().join("electron-data");
    let inside_electron = electron_root.join("Oinas");
    fs::create_dir_all(&inside_electron).unwrap();
    assert_eq!(
        recover_with(
            &inside_electron,
            NOW_MS,
            Some(&electron_root),
            999,
            &dead_probe
        ),
        Err(ERR_HOST_START_FAILED)
    );

    // state as a regular file instead of directory.
    let bad_state = tmp.path().join("bad-state-profile");
    fs::create_dir_all(&bad_state).unwrap();
    fs::write(bad_state.join("state"), b"not a dir").unwrap();
    assert_eq!(
        recover_with(&bad_state, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );

    // Windows device namespace path rejection.
    #[cfg(windows)]
    {
        assert_eq!(
            recover_with(
                Path::new(r"\\.\PhysicalDrive0"),
                NOW_MS,
                None,
                999,
                &dead_probe
            ),
            Err(ERR_HOST_START_FAILED)
        );
    }

    // Unix symlink rejection on profile root and state files.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_profile = tmp.path().join("sym-oinas");
        symlink(&profile, &sym_profile).unwrap();
        assert_eq!(
            recover_with(&sym_profile, NOW_MS, None, 999, &dead_probe),
            Err(ERR_HOST_START_FAILED)
        );

        let external_file = tmp.path().join("outside.json");
        fs::write(&external_file, b"{}").unwrap();
        let sym_running = profile.join("state").join("running-sessions.json");
        symlink(&external_file, &sym_running).unwrap();
        assert_eq!(
            recover_with(&profile, NOW_MS, None, 999, &dead_probe),
            Err(ERR_HOST_START_FAILED)
        );
        fs::remove_file(&sym_running).unwrap();
    }
}

#[test]
fn crash_recovery_marks_only_recoverable_non_archived_sessions_and_preserves_unknown_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let active_repo = tmp.path().join("repo-active");
    let archived_repo = tmp.path().join("repo-archived");

    write_json(
        &profile.join("state/projects.json"),
        &json!({
            "version": 1,
            "projects": [
                { "path": active_repo.to_string_lossy(), "name": "active", "addedAt": 1, "lastOpenedAt": 1 },
                { "path": archived_repo.to_string_lossy(), "name": "archived", "addedAt": 1, "lastOpenedAt": 1, "archivedAt": 500 }
            ]
        }),
    );

    let mut user_ok = session_record("user-ok", "user", "codex", &active_repo.to_string_lossy());
    user_ok["customUntouchedField"] = json!("preserve-me");

    let mut user_archived = session_record(
        "user-archived",
        "user",
        "codex",
        &active_repo.to_string_lossy(),
    );
    user_archived["archivedAt"] = json!(1_764_150_000_000u64);

    let mut child_of_archived = session_record(
        "child-of-archived",
        "user",
        "codex",
        &active_repo.to_string_lossy(),
    );
    child_of_archived["parentId"] = json!("user-archived");

    let in_archived_project = session_record(
        "in-archived-project",
        "user",
        "codex",
        &archived_repo.to_string_lossy(),
    );

    let mut scratch_in_archived_project = session_record(
        "scratch-ok",
        "user",
        "codex",
        &archived_repo.to_string_lossy(),
    );
    scratch_in_archived_project["scratch"] = json!(true);

    let bot_main = session_record(
        "bot-main",
        "bot_main",
        "claude-code",
        &active_repo.to_string_lossy(),
    );
    let bot_work = session_record(
        "bot-work",
        "bot_work",
        "claude-code",
        &active_repo.to_string_lossy(),
    );
    let external_agent = session_record(
        "ext-agent",
        "bot_main",
        "external~muse-0123456789ab",
        &active_repo.to_string_lossy(),
    );
    let routine = session_record(
        "routine-1",
        "routine",
        "codex",
        &active_repo.to_string_lossy(),
    );
    let task = session_record("task-1", "task", "codex", &active_repo.to_string_lossy());
    let subagent = session_record("sub-1", "subagent", "codex", &active_repo.to_string_lossy());
    let mut disguised_task = session_record(
        "disguised-task",
        "user",
        "codex",
        &active_repo.to_string_lossy(),
    );
    disguised_task["task"] = json!({"taskId": "t1", "stepId": "s1", "roundId": "r1"});

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "emptySessionsRemovedAt": 12345,
            "sessions": [
                user_ok,
                user_archived,
                child_of_archived,
                in_archived_project,
                scratch_in_archived_project,
                bot_main,
                bot_work,
                external_agent,
                routine,
                task,
                subagent,
                disguised_task
            ]
        }),
    );

    write_json(
        &profile.join("state/running-sessions.json"),
        &json!({
            "version": 1,
            "updatedAt": 1_764_199_000_000u64,
            "gracefulShutdown": false,
            "sessions": [
                { "sessionId": "user-ok", "startedAt": 100, "waitingForUser": false, "waitingBackground": true, "scheduled": true },
                { "sessionId": "user-archived", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "child-of-archived", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "in-archived-project", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "scratch-ok", "startedAt": 100, "waitingForUser": true, "waitingBackground": true },
                { "sessionId": "bot-main", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "bot-work", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "ext-agent", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "routine-1", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "task-1", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "sub-1", "startedAt": 100, "waitingForUser": false },
                { "sessionId": "disguised-task", "startedAt": 100, "waitingForUser": false }
            ]
        }),
    );

    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );

    let sessions = read_json(&profile.join("state/sessions.json"));
    assert_eq!(sessions["emptySessionsRemovedAt"], 12345);
    assert_eq!(sessions["sessions"].as_array().unwrap().len(), 12);

    let s_user = session_by_id(&sessions, "user-ok").unwrap();
    assert_eq!(s_user["customUntouchedField"], "preserve-me");
    assert_eq!(
        s_user["interrupted"],
        json!({
            "at": 1_764_199_000_000u64,
            "reason": "crash",
            "waitingBackground": true,
            "scheduled": true
        })
    );

    // waitingForUser suppresses waitingBackground matching TS.
    let s_scratch = session_by_id(&sessions, "scratch-ok").unwrap();
    assert_eq!(
        s_scratch["interrupted"],
        json!({
            "at": 1_764_199_000_000u64,
            "reason": "crash",
            "waitingForUser": true
        })
    );

    assert_eq!(
        session_by_id(&sessions, "bot-main").unwrap()["interrupted"]["reason"],
        "crash"
    );
    assert_eq!(
        session_by_id(&sessions, "bot-work").unwrap()["interrupted"]["reason"],
        "crash"
    );

    for skipped in [
        "user-archived",
        "child-of-archived",
        "in-archived-project",
        "ext-agent",
        "routine-1",
        "task-1",
        "sub-1",
        "disguised-task",
    ] {
        assert!(
            session_by_id(&sessions, skipped)
                .unwrap()
                .get("interrupted")
                .is_none(),
            "expected {skipped} not to be marked interrupted"
        );
    }

    let running = read_json(&profile.join("state/running-sessions.json"));
    assert_eq!(
        running,
        json!({
            "version": 1,
            "updatedAt": NOW_MS as u64,
            "gracefulShutdown": false,
            "sessions": []
        })
    );

    // Second invocation is an idempotent no-op.
    assert_eq!(
        recover_with(&profile, NOW_MS + 5_000, None, 999, &dead_probe),
        Ok(())
    );
    let running_after = read_json(&profile.join("state/running-sessions.json"));
    assert_eq!(running_after["updatedAt"], NOW_MS as u64);
}

#[test]
fn update_resume_upgrades_graceful_shutdown_and_clears_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let repo = tmp.path().join("repo");

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [
                session_record("s1", "user", "codex", &repo.to_string_lossy()),
                session_record("s2", "bot_work", "claude-code", &repo.to_string_lossy()),
                session_record("s3", "user", "codex", &repo.to_string_lossy())
            ]
        }),
    );

    write_json(
        &profile.join("state/running-sessions.json"),
        &json!({
            "version": 1,
            "updatedAt": (NOW_MS - 10_000) as u64,
            "gracefulShutdown": true,
            "sessions": [
                { "sessionId": "s1", "startedAt": 1, "waitingForUser": false, "waitingBackground": true },
                { "sessionId": "s2", "startedAt": 1, "waitingForUser": false }
            ]
        }),
    );

    write_json(
        &profile.join("update-resume.json"),
        &json!({
            "version": 1,
            "createdAt": (NOW_MS - 5_000) as u64,
            "fromVersion": "0.1.99",
            "sessions": [
                { "sessionId": "s1", "waitingForUser": true, "scheduled": true },
                { "sessionId": "s3", "waitingForUser": false, "waitingBackground": true }
            ]
        }),
    );

    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );

    assert!(!profile.join("update-resume.json").exists());
    let sessions = read_json(&profile.join("state/sessions.json"));
    assert_eq!(
        session_by_id(&sessions, "s1").unwrap()["interrupted"],
        json!({
            "at": (NOW_MS - 5_000) as u64,
            "reason": "update",
            "waitingForUser": true,
            "scheduled": true,
            "fromVersion": "0.1.99"
        })
    );
    // Graceful shutdown session s2 was upgraded to update reason with fromVersion.
    assert_eq!(
        session_by_id(&sessions, "s2").unwrap()["interrupted"],
        json!({
            "at": (NOW_MS - 5_000) as u64,
            "reason": "update",
            "fromVersion": "0.1.99"
        })
    );
    assert_eq!(
        session_by_id(&sessions, "s3").unwrap()["interrupted"],
        json!({
            "at": (NOW_MS - 5_000) as u64,
            "reason": "update",
            "waitingBackground": true,
            "fromVersion": "0.1.99"
        })
    );
}

#[test]
fn stale_update_resume_is_ignored_and_removed_without_marking_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let repo = tmp.path().join("repo");

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [session_record("s1", "user", "codex", &repo.to_string_lossy())]
        }),
    );
    // Older than 30 minutes.
    write_json(
        &profile.join("update-resume.json"),
        &json!({
            "version": 1,
            "createdAt": (NOW_MS - 31 * 60 * 1_000) as u64,
            "fromVersion": "0.1.90",
            "sessions": [{ "sessionId": "s1", "waitingForUser": false }]
        }),
    );

    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );
    assert!(!profile.join("update-resume.json").exists());
    let sessions = read_json(&profile.join("state/sessions.json"));
    assert!(
        session_by_id(&sessions, "s1")
            .unwrap()
            .get("interrupted")
            .is_none()
    );

    // Far in the future (> 60s skew) is also treated as stale.
    write_json(
        &profile.join("update-resume.json"),
        &json!({
            "version": 1,
            "createdAt": (NOW_MS + 120_000) as u64,
            "fromVersion": "0.1.90",
            "sessions": [{ "sessionId": "s1", "waitingForUser": false }]
        }),
    );
    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );
    assert!(!profile.join("update-resume.json").exists());
    let sessions2 = read_json(&profile.join("state/sessions.json"));
    assert!(
        session_by_id(&sessions2, "s1")
            .unwrap()
            .get("interrupted")
            .is_none()
    );
}

#[test]
fn full_index_keeps_the_only_copy_of_a_starting_turn_for_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let sessions = profile.join("state/sessions.json");
    let running = profile.join("state/running-sessions.json");
    let update = profile.join("update-resume.json");
    let mut rows: Vec<_> = (0..20_000)
        .map(|i| json!({"id":format!("old-{i}")}))
        .collect();
    write_json(&sessions, &json!({"version":1,"sessions":rows}));
    write_json(
        &running,
        &json!({
            "version":1,"updatedAt":NOW_MS,"sessions":[{
                "sessionId":"new","waitingForUser":false,
                "starting":session_record("new", "user", "codex", &tmp.path().to_string_lossy()),
                "message":{"entryId":"u:1","item":{"id":"q:1","at":1,
                    "content":[{"type":"text","text":"unsent first prompt"}]}}
            }]
        }),
    );
    write_json(
        &update,
        &json!({"version":1,"createdAt":NOW_MS,"fromVersion":"1.0","sessions":[]}),
    );
    let files = [&sessions, &running, &update];
    let original = files.map(|path| fs::read(path).unwrap());
    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    assert_eq!(files.map(|path| fs::read(path).unwrap()), original);

    rows.pop();
    write_json(&sessions, &json!({"version":1,"sessions":rows}));
    recover_with(&profile, NOW_MS, None, 999, &dead_probe).unwrap();
    let restored = read_json(&sessions);
    assert_eq!(restored["sessions"].as_array().unwrap().len(), 20_000);
    let row = session_by_id(&restored, "new").unwrap();
    assert_eq!(row["queue"][0]["content"][0]["text"], "unsent first prompt");
    assert_eq!(read_json(&running)["sessions"], json!([]));
    assert!(!update.exists());
}

#[test]
fn too_many_running_sessions_cannot_consume_a_partial_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let running = profile.join("state/running-sessions.json");
    let rows: Vec<_> = (0..201)
        .map(|i| {
            json!({
                "sessionId":format!("s-{i}"),"waitingForUser":false
            })
        })
        .collect();
    write_json(
        &running,
        &json!({"version":1,"updatedAt":NOW_MS,"sessions":rows}),
    );
    let original = fs::read(&running).unwrap();
    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    assert_eq!(fs::read(&running).unwrap(), original);
}

#[test]
fn restores_held_messages_took_unread_giving_resume_batch_and_starting_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let repo = tmp.path().join("repo").to_string_lossy().into_owned();

    let mut s_unsent = session_record("s-unsent", "user", "codex", &repo);
    s_unsent["queue"] = json!([
        { "id": "q-took", "at": 1, "content": [{ "type": "text", "text": "taken" }] },
        { "id": "q-keep", "at": 2, "content": [{ "type": "text", "text": "keep" }] }
    ]);
    s_unsent["pendingInterSession"] = json!([
        { "id": "urgent-1", "at": 1, "now": true, "content": [{ "type": "text", "text": "urgent" }] },
        { "id": "normal-1", "at": 2, "content": [{ "type": "text", "text": "normal" }] }
    ]);

    let s_giving = session_record("s-giving", "user", "codex", &repo);
    let s_resume = session_record("s-resume", "user", "codex", &repo);
    let s_batch = session_record("s-batch", "user", "codex", &repo);
    // Routine is non-recoverable for `interrupted`, yet held messages are still restored.
    let s_routine = session_record("s-routine", "routine", "codex", &repo);

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [s_unsent, s_giving, s_resume, s_batch, s_routine]
        }),
    );

    let starting_rec = session_record("s-starting", "user", "codex", &repo);
    write_json(
        &profile.join("state/running-sessions.json"),
        &json!({
            "version": 1,
            "updatedAt": (NOW_MS - 1_000) as u64,
            "gracefulShutdown": false,
            "sessions": [
                {
                    "sessionId": "s-unsent",
                    "startedAt": 1,
                    "waitingForUser": false,
                    "channelMessage": "ch-42",
                    "took": ["q-took"],
                    "unread": [
                        {
                            "entryId": "u:steer",
                            "item": { "id": "steer-1", "at": 5, "content": [{ "type": "text", "text": "steered" }] }
                        }
                    ],
                    "message": {
                        "entryId": "u:10",
                        "item": { "id": "m-10", "at": 10, "content": [{ "type": "text", "text": "unsent user msg" }] }
                    }
                },
                {
                    "sessionId": "s-giving",
                    "startedAt": 1,
                    "waitingForUser": false,
                    "message": {
                        "entryId": "u:20",
                        "giving": true,
                        "item": {
                            "id": "m-20",
                            "at": 20,
                            "content": [{ "type": "text", "text": "maybe sent" }],
                            "from": { "sessionId": "caller", "title": "Caller" }
                        }
                    }
                },
                {
                    "sessionId": "s-resume",
                    "startedAt": 1,
                    "waitingForUser": false,
                    "message": {
                        "entryId": "u:30",
                        "giving": true,
                        "item": {
                            "id": "m-30",
                            "at": 30,
                            "content": [
                                { "type": "text", "text": "resume banner" },
                                { "type": "text", "text": "unsure note" },
                                { "type": "text", "text": "original payload" }
                            ],
                            "from": { "sessionId": "", "title": "", "event": { "kind": "resumed", "reason": "crash" } }
                        }
                    }
                },
                {
                    "sessionId": "s-batch",
                    "startedAt": 1,
                    "waitingForUser": false,
                    "message": {
                        "entryId": "u:40",
                        "item": { "id": "m-40", "at": 40, "content": [{ "type": "text", "text": "merged" }] },
                        "batch": [
                            { "entryId": "u:41", "item": { "id": "b1", "at": 41, "content": [{ "type": "text", "text": "r1" }] } },
                            { "entryId": "u:42", "item": { "id": "b2", "at": 42, "content": [{ "type": "text", "text": "r2" }] } }
                        ]
                    }
                },
                {
                    "sessionId": "s-routine",
                    "startedAt": 1,
                    "waitingForUser": false,
                    "message": {
                        "entryId": "u:50",
                        "item": { "id": "m-50", "at": 50, "content": [{ "type": "text", "text": "routine prompt" }] }
                    }
                },
                {
                    "sessionId": "s-starting",
                    "startedAt": 1,
                    "waitingForUser": false,
                    "starting": starting_rec,
                    "message": {
                        "entryId": "u:60",
                        "item": { "id": "m-60", "at": 60, "content": [{ "type": "text", "text": "first prompt" }] }
                    }
                }
            ]
        }),
    );

    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );
    let sessions = read_json(&profile.join("state/sessions.json"));

    let u = session_by_id(&sessions, "s-unsent").unwrap();
    assert_eq!(u["channelMessage"], "ch-42");
    let queue = u["queue"].as_array().unwrap();
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0]["id"], "m-10");
    assert_eq!(queue[0]["unsentEntry"], "u:10");
    assert_eq!(queue[1]["id"], "q-keep");

    // backInLine places steered item after `now: true` and before normal items.
    let pending = u["pendingInterSession"].as_array().unwrap();
    assert_eq!(pending.len(), 3);
    assert_eq!(pending[0]["id"], "urgent-1");
    assert_eq!(pending[1]["id"], "steer-1");
    assert_eq!(pending[1]["steeredEntry"], "u:steer");
    assert_eq!(pending[2]["id"], "normal-1");

    let g = session_by_id(&sessions, "s-giving").unwrap();
    assert_eq!(
        g["unsureMessage"],
        json!([{ "type": "text", "text": "maybe sent" }])
    );
    assert_eq!(g["unsureFrom"]["sessionId"], "caller");
    assert!(g.get("queue").is_none());

    let r = session_by_id(&sessions, "s-resume").unwrap();
    assert_eq!(
        r["unsureMessage"],
        json!([{ "type": "text", "text": "original payload" }])
    );

    let b = session_by_id(&sessions, "s-batch").unwrap();
    let b_pending = b["pendingInterSession"].as_array().unwrap();
    assert_eq!(b_pending.len(), 2);
    assert_eq!(b_pending[0]["id"], "b1");
    assert_eq!(b_pending[0]["unsentEntry"], "u:41");
    assert_eq!(b_pending[1]["id"], "b2");
    assert_eq!(b_pending[1]["unsentEntry"], "u:42");
    assert!(b.get("queue").is_none());

    let rt = session_by_id(&sessions, "s-routine").unwrap();
    assert_eq!(rt["queue"][0]["id"], "m-50");
    assert!(rt.get("interrupted").is_none());

    let st = session_by_id(&sessions, "s-starting").unwrap();
    assert_eq!(st["queue"][0]["id"], "m-60");
    assert_eq!(st["interrupted"]["reason"], "crash");
}

#[test]
fn drops_bot_queued_item_missing_grant_level() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let repo = tmp.path().join("repo").to_string_lossy().into_owned();

    write_json(
        &profile.join("state/sessions.json"),
        &json!({
            "version": 1,
            "sessions": [session_record("s1", "user", "codex", &repo)]
        }),
    );
    write_json(
        &profile.join("state/running-sessions.json"),
        &json!({
            "version": 1,
            "updatedAt": (NOW_MS - 100) as u64,
            "gracefulShutdown": false,
            "sessions": [{
                "sessionId": "s1",
                "startedAt": 1,
                "waitingForUser": false,
                "message": {
                    "entryId": "u:1",
                    "item": {
                        "id": "bad-bot-msg",
                        "at": 1,
                        "content": [{ "type": "text", "text": "escalated" }],
                        "from": { "sessionId": "bot", "title": "Bot", "bot": { "id": "b1", "name": "Bot" } }
                    }
                }
            }]
        }),
    );

    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Ok(())
    );
    let sessions = read_json(&profile.join("state/sessions.json"));
    assert!(
        session_by_id(&sessions, "s1")
            .unwrap()
            .get("queue")
            .is_none()
    );
}

#[test]
fn corrupted_files_fail_closed_and_preserve_all_state_for_retry() {
    // 1. Corrupted sessions.json leaves running-sessions.json and update-resume.json intact.
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let corrupt_sessions = b"{ not valid json";
    fs::write(profile.join("state/sessions.json"), corrupt_sessions).unwrap();
    let running_val = json!({
        "version": 1,
        "updatedAt": (NOW_MS - 1_000) as u64,
        "gracefulShutdown": false,
        "sessions": [{ "sessionId": "s1", "startedAt": 1, "waitingForUser": false }]
    });
    write_json(&profile.join("state/running-sessions.json"), &running_val);
    let update_val = json!({
        "version": 1,
        "createdAt": (NOW_MS - 500) as u64,
        "fromVersion": "0.1.99",
        "sessions": [{ "sessionId": "s1", "waitingForUser": false }]
    });
    write_json(&profile.join("update-resume.json"), &update_val);

    assert_eq!(
        recover_with(&profile, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    assert_eq!(
        fs::read(profile.join("state/sessions.json")).unwrap(),
        corrupt_sessions
    );
    assert_eq!(
        read_json(&profile.join("state/running-sessions.json")),
        running_val
    );
    assert_eq!(read_json(&profile.join("update-resume.json")), update_val);

    // 2. Unsupported update-resume.json version is rejected and preserved.
    let tmp2 = tempfile::tempdir().unwrap();
    let profile2 = make_profile(tmp2.path());
    let v2 =
        json!({ "version": 2, "createdAt": NOW_MS as u64, "fromVersion": "0.2.0", "sessions": [] });
    write_json(&profile2.join("update-resume.json"), &v2);
    assert_eq!(
        recover_with(&profile2, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    assert_eq!(read_json(&profile2.join("update-resume.json")), v2);

    // 3. Corrupted agent-processes.json is rejected and preserved.
    let tmp3 = tempfile::tempdir().unwrap();
    let profile3 = make_profile(tmp3.path());
    let bad_procs = b"{\"version\":99,\"processes\":[]}";
    fs::write(profile3.join("state/agent-processes.json"), bad_procs).unwrap();
    assert_eq!(
        recover_with(&profile3, NOW_MS, None, 999, &dead_probe),
        Err(ERR_HOST_START_FAILED)
    );
    assert_eq!(
        fs::read(profile3.join("state/agent-processes.json")).unwrap(),
        bad_procs
    );
}

#[test]
fn cas_integrity_checks_reject_concurrent_modifications() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    let path = profile.join("state/sessions.json");
    fs::write(&path, b"{\"version\":1,\"sessions\":[]}").unwrap();

    assert_eq!(
        write_state_file_checked(
            &profile,
            "sessions.json",
            Some(b"stale-bytes"),
            b"{\"version\":1,\"sessions\":[]}",
            1024
        ),
        Err(ERR_CONFLICT)
    );

    let update_path = profile.join("update-resume.json");
    fs::write(&update_path, b"{\"version\":1}").unwrap();
    assert_eq!(
        remove_file_checked(&profile, &["update-resume.json"], b"different", 1024),
        Err(ERR_CONFLICT)
    );
    assert!(update_path.exists());
}

#[test]
fn agent_processes_prunes_only_stale_and_preserves_active_or_unverifiable() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());

    write_json(
        &profile.join("state/agent-processes.json"),
        &json!({
            "version": 1,
            "processes": [
                { "pid": 1, "startedAt": 1_000 },
                { "pid": 100, "startedAt": 10_000, "seenAt": 12_000 },
                { "pid": 200, "startedAt": 20_000, "seenAt": 21_000 },
                { "pid": 300, "startedAt": 30_000, "seenAt": 31_000, "pgid": 300 },
                { "pid": 400, "startedAt": 40_000 },
                { "pid": 500, "startedAt": 50_000 },
                { "pid": 999, "startedAt": 99_000 }
            ]
        }),
    );

    let probe = |pid: u32| -> ProcessProbe {
        match pid {
            // Exited process -> stale (pruned).
            100 => ProcessProbe::Gone,
            // Reused PID (start time moved beyond START_SLACK_MS) -> stale (pruned).
            200 => ProcessProbe::Alive {
                started_at_ms: 20_000 + START_SLACK_MS + 1,
            },
            // Active process within START_SLACK_MS -> preserved.
            300 => ProcessProbe::Alive {
                started_at_ms: 30_000 + START_SLACK_MS,
            },
            // Alive but unreadable start time -> preserved for retry.
            400 => ProcessProbe::AliveUnknownStart,
            // Transient probe error -> preserved for retry.
            500 => ProcessProbe::Unknown,
            _ => ProcessProbe::Gone,
        }
    };

    // current_pid = 999 is also pruned even if listed.
    assert_eq!(recover_with(&profile, NOW_MS, None, 999, &probe), Ok(()));

    let after = read_json(&profile.join("state/agent-processes.json"));
    assert_eq!(
        after,
        json!({
            "version": 1,
            "processes": [
                { "pid": 300, "startedAt": 30_000, "seenAt": 31_000, "pgid": 300 },
                { "pid": 400, "startedAt": 40_000 },
                { "pid": 500, "startedAt": 50_000 }
            ]
        })
    );
}

#[test]
fn real_os_probe_reports_current_process_alive_and_invalid_pids_gone() {
    assert_eq!(probe_os_process(0), ProcessProbe::Gone);
    assert_eq!(probe_os_process(1), ProcessProbe::Gone);

    let self_pid = std::process::id();
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    match probe_os_process(self_pid) {
        ProcessProbe::Alive { started_at_ms } => {
            // Must be after 2020-01-01T00:00:00Z.
            assert!(started_at_ms > 1_577_836_800_000);
        }
        other => panic!("expected current process to be Alive with start time, got {other:?}"),
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    assert_ne!(probe_os_process(self_pid), ProcessProbe::Gone);

    // Exercise public recover() entrypoint on a clean empty profile.
    let tmp = tempfile::tempdir().unwrap();
    let profile = make_profile(tmp.path());
    assert_eq!(recover(&profile, NOW_MS), Ok(()));
}

#[test]
fn platform_time_and_proc_parsers_match_expected_values() {
    // 1970-01-01T00:00:00Z in Win32 FILETIME 100ns ticks is 116_444_736_000_000_000.
    assert_eq!(filetime_ticks_to_epoch_ms(0), 0);
    assert_eq!(filetime_ticks_to_epoch_ms(116_444_736_000_000_000), 0);
    assert_eq!(filetime_ticks_to_epoch_ms(116_444_736_010_000_000), 1_000);

    assert!(is_dead_unix_state("Z"));
    assert!(is_dead_unix_state("x"));
    assert!(!is_dead_unix_state("S"));
    assert!(!is_dead_unix_state("R"));

    assert_eq!(
        parse_linux_btime("cpu 0 0\nbtime 1700000000\n"),
        Some(1_700_000_000)
    );
    assert_eq!(parse_linux_btime("cpu 0 0\n"), None);

    let sample =
        "4242 (my (agent) bin) S 1 4242 4242 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 12345 0 0";
    assert_eq!(
        parse_linux_proc_stat(sample, 4242),
        Some(("S".to_owned(), Some(12345)))
    );
    assert_eq!(parse_linux_proc_stat(sample, 9999), None);
    assert_eq!(
        linux_start_time_ms(1_700_000_000, 250, 100),
        1_700_000_002_500
    );
}
