use super::super::super::{Local, ProfileLock, Resume, Target, Workspace, resolve_profile};
use super::*;
use kettu_host_core::desktop::board::{self, MIN_LOG_BYTES};
use std::fs;
use std::io::{self, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

struct LiveBoardFixture {
    local: Local,
    live: LiveRegistry,
    resume: Resume,
    workspace: Workspace,
    responses: async_channel::Sender<super::super::super::Event>,
    path: PathBuf,
    _lock: ProfileLock,
    _parent: tempfile::TempDir,
}

impl LiveBoardFixture {
    fn new(sessions: Value) -> Self {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("repo");
        fs::create_dir_all(project.join(".git")).unwrap();
        let path = resolve_profile(Some(parent.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        fs::create_dir_all(path.join("state")).unwrap();
        fs::write(
            path.join("state/projects.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "projects": [{
                    "path": project,
                    "name": "Kettu",
                    "addedAt": 100,
                    "lastOpenedAt": 100
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            path.join("state/sessions.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "sessions": sessions
            }))
            .unwrap(),
        )
        .unwrap();
        let local = Local::load(Target::Live { zh: false }, &path).unwrap();
        let (responses, _events) = async_channel::unbounded();
        let mut resume = Resume::new(None);
        resume
            .projects
            .push((project.to_string_lossy().into_owned(), "p1".into()));
        for entry in sessions.as_array().into_iter().flatten() {
            if let Some(id) = entry["id"].as_str() {
                resume.sessions.push((id.to_owned(), format!("h-{id}")));
            }
        }
        let workspace = Workspace::new(&responses, Workspace::terminals(&responses));
        Self {
            local,
            live: LiveRegistry::default(),
            resume,
            workspace,
            responses,
            path,
            _lock: lock,
            _parent: parent,
        }
    }

    fn bind_row(&mut self, row_id: usize, session_id: &str) {
        self.resume.rows.insert(
            row_id.to_string(),
            json!({ "op": "open", "id": row_id, "epoch": 1, "session": session_id }),
        );
    }

    fn call_board(&mut self, row_id: usize, data: Value) -> ResultOf<Value> {
        self.local.board_service(
            &self.path,
            &mut self.resume,
            row_id,
            &data,
            &mut self.workspace,
            &self.responses,
        )
    }
}

fn spec_for_broker_helper(helper_name: &str) -> OwnedCommandSpec {
    OwnedCommandSpec::new(
        std::env::current_exe().expect("current test executable"),
        vec![
            "--exact".to_owned(),
            format!("host::transport::broker::board::live::tests::{helper_name}"),
            "--ignored".to_owned(),
            "--nocapture".to_owned(),
        ],
        std::env::temp_dir(),
    )
}

#[test]
fn agy_live_observation_integrates_with_board_list_output_and_safe_stop_boundaries() {
    let secret = "sk-live-secret-token-1234567890abcdef";
    let home = tempfile::tempdir().unwrap();
    let acp_sid = "acp-agy-1";
    let safe_log = board::agy_task_log_file_from_task_id(
        "acp-agy-1/task-77",
        acp_sid,
        home.path(),
        "antigravity-cli",
    )
    .unwrap();
    fs::create_dir_all(safe_log.parent().unwrap()).unwrap();
    fs::write(
        &safe_log,
        format!("boot\n\x1b[31merr\x1b[0m API_KEY={secret}\nready\n"),
    )
    .unwrap();
    let log_url = format!(
        "file:///{}",
        safe_log
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );

    let mut fx = LiveBoardFixture::new(json!([{
        "id": "sess-agy",
        "projectPath": "",
        "origin": "user",
        "parentId": null,
        "archivedAt": null,
        "agentId": "antigravity",
        "acpSessionId": acp_sid
    }]));
    fx.live.set_home_override(home.path().to_path_buf());
    fx.bind_row(0, "sess-agy");

    fx.live.on_turn_started(
        &mut fx.local.board,
        "sess-agy",
        "antigravity",
        Some(acp_sid),
        1_000,
    );
    assert!(
        fx.live.observe_runtime_event(
            &mut fx.local.board,
            "sess-agy",
            "antigravity",
            &RuntimeEvent::Tool {
                id: "call-bg".to_owned(),
                title: "Run command".to_owned(),
                body: json!({
                    "CommandLine": format!("pnpm dev --token {secret}"),
                    "toolSummary": "Dev server",
                    "IsDaemon": true
                })
                .to_string(),
                status: "in_progress".to_owned(),
            },
            1_100,
        )
    );
    assert!(fx.live.observe_runtime_event(
        &mut fx.local.board,
        "sess-agy",
        "antigravity",
        &RuntimeEvent::Tool {
            id: "call-bg".to_owned(),
            title: "Run command".to_owned(),
            body: format!(
                "Command is running as a background task.\ntask id: {acp_sid}/task-77\nTask logs are available at: {log_url}"
            ),
            status: "in_progress".to_owned(),
        },
        1_200,
    ));

    // Board list shows sanitized metadata and never leaks raw log paths or secrets.
    let list = fx.call_board(0, json!({"action": "list"})).unwrap();
    assert_eq!(list["totalTasks"], 1);
    assert_eq!(list["tasks"][0]["id"], "call-bg");
    assert_eq!(list["tasks"][0]["title"], "Dev server");
    assert_eq!(list["tasks"][0]["status"], "running");
    assert_eq!(list["tasks"][0]["stopCapability"], "process_tree");
    assert_eq!(list["tasks"][0]["outputReadable"], true);
    assert!(!list.to_string().contains(secret));
    assert!(list["tasks"][0].get("logPath").is_none());

    // Board output reads confined agy log file and strips ANSI + redacts secrets.
    let out = fx
        .call_board(
            0,
            json!({"action": "output", "taskId": "call-bg", "maxBytes": MIN_LOG_BYTES}),
        )
        .unwrap();
    let text = out["output"].as_str().unwrap();
    assert!(text.contains("ready"));
    assert!(text.contains("API_KEY=[REDACTED]"));
    assert!(!text.contains(secret));
    assert!(!text.contains('\x1b'));

    // Observed ACP agy command is NOT a broker-owned OS handle: request_stop returns None
    // and board_service refuses arbitrary process killing (returns operation_restricted).
    assert!(
        fx.live
            .request_stop(&mut fx.local.board, "sess-agy", "call-bg", 1_300)
            .is_none()
    );
    assert_eq!(
        fx.call_board(0, json!({"action": "stop", "taskId": "call-bg"})),
        Err("operation_restricted")
    );

    // ACP session_message completion settles task cleanly via update_task_status.
    assert!(fx.live.observe_acp_update(
        &mut fx.local.board,
        "sess-agy",
        "antigravity",
        &json!({
            "sessionUpdate": "session_message",
            "messageId": "msg-done",
            "content": [{
                "type": "text",
                "text": "Task id \"acp-agy-1/task-77\" finished with result:\nCommand exited with code 0.\n"
            }]
        }),
        true,
        1_400,
    ));
    let after = fx.call_board(0, json!({"action": "list"})).unwrap();
    assert_eq!(after["tasks"][0]["status"], "completed");
    assert_eq!(after["tasks"][0]["stopCapability"], "none");
}

#[test]
fn rejects_unconfined_raw_log_paths_and_persisted_pids() {
    let home = tempfile::tempdir().unwrap();
    let outside = home.path().join("outside-secret.log");
    fs::write(&outside, "TOP_SECRET_DATA").unwrap();
    let outside_url = format!(
        "file:///{}",
        outside
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );

    let mut fx = LiveBoardFixture::new(json!([{
        "id": "sess-sec",
        "projectPath": "",
        "origin": "user",
        "parentId": null,
        "archivedAt": null,
        "agentId": "antigravity",
        "acpSessionId": "acp-sec"
    }]));
    fx.live.set_home_override(home.path().to_path_buf());
    fx.bind_row(0, "sess-sec");

    fx.live.on_turn_started(
        &mut fx.local.board,
        "sess-sec",
        "antigravity",
        Some("acp-sec"),
        1_000,
    );
    let _ = fx.live.observe_runtime_event(
        &mut fx.local.board,
        "sess-sec",
        "antigravity",
        &RuntimeEvent::Tool {
            id: "call-evil".to_owned(),
            title: "Run command".to_owned(),
            body: json!({
                "CommandLine": "echo hi",
                "IsDaemon": true,
                "pid": 99999
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        1_100,
    );
    let _ = fx.live.observe_runtime_event(
        &mut fx.local.board,
        "sess-sec",
        "antigravity",
        &RuntimeEvent::Tool {
            id: "call-evil".to_owned(),
            title: "Run command".to_owned(),
            body: format!("Log: {outside_url}"),
            status: "in_progress".to_owned(),
        },
        1_200,
    );

    // Output must NOT read the unconfined outside file.
    let out = fx
        .call_board(0, json!({"action": "output", "taskId": "call-evil"}))
        .unwrap();
    assert!(!out["output"].as_str().unwrap().contains("TOP_SECRET_DATA"));

    // Stop must NOT trust any pid field or kill arbitrary processes.
    assert!(
        fx.live
            .request_stop(&mut fx.local.board, "sess-sec", "call-evil", 1_300)
            .is_none()
    );
    assert_eq!(
        fx.call_board(0, json!({"action": "stop", "taskId": "call-evil"})),
        Err("operation_restricted")
    );
}

#[test]
fn broker_owned_process_streams_output_and_stops_cleanly_through_board_service() {
    let mut fx = LiveBoardFixture::new(json!([{
        "id": "sess-owned",
        "projectPath": "",
        "origin": "user",
        "parentId": null,
        "archivedAt": null,
        "agentId": "codex",
        "acpSessionId": ""
    }]));
    fx.bind_row(0, "sess-owned");

    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    fx.live
        .spawn_owned_process(
            &mut fx.local.board,
            "sess-owned",
            "owned-1".to_owned(),
            "Local preview server".to_owned(),
            "shell",
            "preview-helper".to_owned(),
            true,
            None,
            spec_for_broker_helper("helper_broker_stream_and_sleep"),
            2_000,
            Some(Arc::new(move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .expect("spawn broker-owned task");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        fx.live
            .sync_session(&mut fx.local.board, "sess-owned", 2_100);
        let out = fx
            .call_board(0, json!({"action": "output", "taskId": "owned-1"}))
            .unwrap();
        if out["output"].as_str().unwrap().contains("BROKER_LIVE_OK") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for owned output"
        );
        thread::sleep(Duration::from_millis(20));
    }

    // Stop via LiveRegistry::request_stop immediately terminates and updates board::State.
    let stop_res = fx
        .live
        .request_stop(&mut fx.local.board, "sess-owned", "owned-1", 2_500);
    assert_eq!(stop_res, Some(Ok(())));

    let list = fx.call_board(0, json!({"action": "list"})).unwrap();
    assert_eq!(list["tasks"][0]["status"], "stopped");
    assert_eq!(list["tasks"][0]["stopCapability"], "none");

    // Second stop is rejected with conflict.
    assert_eq!(
        fx.call_board(0, json!({"action": "stop", "taskId": "owned-1"})),
        Err("conflict")
    );
    assert!(wakes.load(Ordering::Relaxed) > 0);

    // Also verify stopping purely through board_service's CancelFlag path works.
    fx.live
        .spawn_owned_process(
            &mut fx.local.board,
            "sess-owned",
            "owned-2".to_owned(),
            "CancelFlag worker".to_owned(),
            "shell",
            "preview-helper-2".to_owned(),
            false,
            None,
            spec_for_broker_helper("helper_broker_stream_and_sleep"),
            3_000,
            None,
        )
        .expect("spawn second broker-owned task");
    let stop_reply = fx
        .call_board(0, json!({"action": "stop", "taskId": "owned-2"}))
        .unwrap();
    assert_eq!(stop_reply["action"], "stop");
    assert_eq!(stop_reply["taskId"], "owned-2");
    assert_eq!(stop_reply["requested"], true);

    let cancel_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        fx.live
            .sync_session(&mut fx.local.board, "sess-owned", 3_200);
        let list = fx.call_board(0, json!({"action": "list"})).unwrap();
        let entry = list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "owned-2")
            .unwrap();
        if entry["status"] == "stopped" {
            break;
        }
        assert!(
            Instant::now() < cancel_deadline,
            "timed out waiting for CancelFlag stop to settle"
        );
        thread::sleep(Duration::from_millis(20));
    }
    fx.live.shutdown(&mut fx.local.board);
}

#[test]
fn sweep_all_expires_timers_and_turn_end_cleans_up_non_daemon_tasks() {
    let mut state = State::default();
    let mut live = LiveRegistry::default();
    live.on_turn_started(&mut state, "s1", "antigravity", Some("acp-1"), 1_000);
    live.observe_runtime_event(
        &mut state,
        "s1",
        "antigravity",
        &RuntimeEvent::Tool {
            id: "t-timer".to_owned(),
            title: "Run schedule".to_owned(),
            body: json!({
                "DurationSeconds": 10,
                "Prompt": "Wait 10s"
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        1_000,
    );
    assert_eq!(live.next_deadline_ms(), Some(11_000));
    assert!(!live.sweep_all(&mut state, 10_999));
    assert!(live.sweep_all(&mut state, 11_000));
    assert_eq!(live.next_deadline_ms(), None);

    // Turning off the turn clears non-daemon schedule cleanly.
    live.on_turn_ended(&mut state, "s1", false, 12_000);
    live.clear_session(&mut state, "s1");
}

#[test]
fn board_service_stops_local_live_owned_process_and_reconciles_exits() {
    let mut fx = LiveBoardFixture::new(json!([{
        "id": "sess-direct",
        "projectPath": "",
        "origin": "user",
        "parentId": null,
        "archivedAt": null,
        "agentId": "codex",
        "acpSessionId": ""
    }]));
    fx.bind_row(0, "sess-direct");

    fx.local
        .board_live
        .spawn_owned_process(
            &mut fx.local.board,
            "sess-direct",
            "direct-1".to_owned(),
            "Direct worker".to_owned(),
            "shell",
            "preview-helper".to_owned(),
            true,
            None,
            spec_for_broker_helper("helper_broker_stream_and_sleep"),
            4_000,
            None,
        )
        .expect("spawn direct owned task");

    let stop_reply = fx
        .call_board(0, json!({"action": "stop", "taskId": "direct-1"}))
        .unwrap();
    assert_eq!(stop_reply["action"], "stop");
    assert_eq!(stop_reply["taskId"], "direct-1");
    assert_eq!(stop_reply["capability"], "process_tree");
    assert_eq!(stop_reply["requested"], true);

    // board_service used board_live.request_stop so status settled immediately.
    let list = fx.call_board(0, json!({"action": "list"})).unwrap();
    assert_eq!(list["tasks"][0]["status"], "stopped");
    assert_eq!(list["tasks"][0]["stopCapability"], "none");
    assert_eq!(
        fx.call_board(0, json!({"action": "stop", "taskId": "direct-1"})),
        Err("conflict")
    );

    // Naturally exited owned task returns conflict instead of faking stop.
    fx.local
        .board_live
        .spawn_owned_process(
            &mut fx.local.board,
            "sess-direct",
            "direct-done".to_owned(),
            "Short worker".to_owned(),
            "shell",
            "exit-helper".to_owned(),
            false,
            None,
            spec_for_broker_helper("helper_broker_exit_ok"),
            4_500,
            None,
        )
        .expect("spawn short owned task");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(entry) = fx.local.board_live.sessions.get("sess-direct")
            && let Some(managed) = entry.owned.get("direct-done")
            && !managed.process.is_running()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for short helper exit"
        );
        thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(
        fx.call_board(0, json!({"action": "stop", "taskId": "direct-done"})),
        Err("conflict")
    );
    fx.local.board_live.shutdown(&mut fx.local.board);
}

#[test]
fn agy_output_returns_empty_slice_before_log_exists_and_stop_reconciles_transcript_exit() {
    let home = tempfile::tempdir().unwrap();
    let acp_sid = "acp-empty-1";
    let mut fx = LiveBoardFixture::new(json!([{
        "id": "sess-agy-empty",
        "projectPath": "",
        "origin": "user",
        "parentId": null,
        "archivedAt": null,
        "agentId": "antigravity",
        "acpSessionId": acp_sid
    }]));
    fx.local
        .board_live
        .set_home_override(home.path().to_path_buf());
    fx.bind_row(0, "sess-agy-empty");

    fx.local.board_live.on_turn_started(
        &mut fx.local.board,
        "sess-agy-empty",
        "antigravity",
        Some(acp_sid),
        1_000,
    );
    let _ = fx.local.board_live.observe_runtime_event(
        &mut fx.local.board,
        "sess-agy-empty",
        "antigravity",
        &RuntimeEvent::Tool {
            id: "call-silent".to_owned(),
            title: "Run command".to_owned(),
            body: json!({
                "CommandLine": "sleep 60",
                "toolSummary": "Silent daemon",
                "IsDaemon": true
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        1_100,
    );

    // Before task-*.log exists and with no stdout yet, output returns an empty slice.
    let out = fx
        .call_board(0, json!({"action": "output", "taskId": "call-silent"}))
        .unwrap();
    assert_eq!(out["output"], "");
    assert_eq!(out["startOffset"], 0);
    assert_eq!(out["totalBytes"], 0);
    assert_eq!(out["hasEarlier"], false);

    // When transcript.jsonl records completion, stop reconciles immediately and returns conflict.
    let transcript = home
        .path()
        .join(".gemini/antigravity-cli/brain")
        .join(acp_sid)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let safe_log = board::agy_task_log_file_from_task_id(
        "acp-empty-1/task-33",
        acp_sid,
        home.path(),
        "antigravity-cli",
    )
    .unwrap();
    let log_url = format!(
        "file:///{}",
        safe_log
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    fs::write(
        &transcript,
        format!(
            "{}\n{}\n",
            json!({
                "content": format!("Task Description: sleep 60\ntask id: acp-empty-1/task-33\nTask logs are available at: {log_url}")
            }),
            json!({
                "content": "Task id \"acp-empty-1/task-33\" finished with result:\nCommand exited with code 0.\n"
            }),
        ),
    )
    .unwrap();

    assert_eq!(
        fx.call_board(0, json!({"action": "stop", "taskId": "call-silent"})),
        Err("conflict")
    );
    let list = fx.call_board(0, json!({"action": "list"})).unwrap();
    assert_eq!(list["tasks"][0]["status"], "completed");
}

#[test]
#[ignore]
fn helper_broker_stream_and_sleep() {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "BROKER_LIVE_OK");
    let _ = out.flush();
    thread::sleep(Duration::from_secs(30));
}

#[test]
#[ignore]
fn helper_broker_exit_ok() {}
