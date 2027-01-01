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
    // and board_service refuses arbitrary process killing (returns needs_host).
    assert!(
        fx.live
            .request_stop(&mut fx.local.board, "sess-agy", "call-bg", 1_300)
            .is_none()
    );
    assert_eq!(
        fx.call_board(0, json!({"action": "stop", "taskId": "call-bg"})),
        Err("needs_host")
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
        Err("needs_host")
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
#[ignore]
fn helper_broker_stream_and_sleep() {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "BROKER_LIVE_OK");
    let _ = out.flush();
    thread::sleep(Duration::from_secs(30));
}
