use super::*;
use crate::desktop::board::{self, MIN_LOG_BYTES};
use crate::desktop::runtime::Event as RuntimeEvent;
use serde_json::json;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

fn test_cwd() -> PathBuf {
    std::env::temp_dir()
}

fn spec_for_helper(helper_name: &str) -> OwnedCommandSpec {
    OwnedCommandSpec::new(
        std::env::current_exe().expect("current test executable"),
        vec![
            "--exact".to_owned(),
            format!("desktop::board::live::tests::{helper_name}"),
            "--ignored".to_owned(),
            "--nocapture".to_owned(),
        ],
        test_cwd(),
    )
}

#[test]
fn agy_runtime_events_track_background_commands_daemons_and_safe_logs() {
    let home = tempfile::tempdir().unwrap();
    let acp_sid = "conv-live-42";
    let safe_log = board::agy_task_log_file_from_task_id(
        "conv-live-42/task-9",
        acp_sid,
        home.path(),
        "antigravity-cli",
    )
    .expect("safe log path");
    fs::create_dir_all(safe_log.parent().unwrap()).unwrap();
    fs::write(
        &safe_log,
        "line 1\nline 2\nAPI_KEY=sk-secret-1234567890abcdef\n",
    )
    .unwrap();
    let file_url = format!(
        "file:///{}",
        safe_log
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );

    let mut tracker = LiveSessionTracker::new("antigravity", None);
    tracker.set_in_turn(true);

    // 1. Session event binds the live ACP conversation id.
    let _ = tracker.observe_runtime_event(&RuntimeEvent::Session(acp_sid.to_owned()), 1_000);
    assert_eq!(tracker.acp_session_id(), acp_sid);

    // 2. Initial run_command tool_call carries rawInput JSON in Event::Tool.body.
    let delta = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "call-1".to_owned(),
            title: "Run command".to_owned(),
            body: json!({
                "CommandLine": "pnpm dev",
                "toolSummary": "Dev server",
                "IsDaemon": true
            })
            .to_string(),
            status: "pending".to_owned(),
        },
        1_100,
    );
    assert!(delta.board_changed);
    let visible = tracker.visible_tasks();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, "call-1");
    assert_eq!(visible[0].title, "Dev server");
    assert_eq!(visible[0].command, "pnpm dev");
    assert!(visible[0].daemon);
    assert_eq!(visible[0].status, "running");

    // 3. Background handoff tool_call_update supplies task id and file:// log URL.
    let delta = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "call-1".to_owned(),
            title: "Run command".to_owned(),
            body: format!(
                "Command is running as a background task.\ntask id: {acp_sid}/task-9\nTask logs are available at: {file_url}"
            ),
            status: "in_progress".to_owned(),
        },
        1_200,
    );
    assert!(delta.board_changed);
    let rec = tracker.inspect("call-1").expect("tracked call-1");
    assert_eq!(rec.task_id.as_deref(), Some("conv-live-42/task-9"));
    assert_eq!(
        tracker.resolve_safe_log_file(&rec, home.path()),
        Some(safe_log.clone())
    );
    // Projected view never exposes raw log paths or PIDs.
    let view = rec.to_task_view();
    assert!(view.get("logPath").is_none());
    assert!(view.get("pid").is_none());
    assert_eq!(view["stopCapability"], "process_tree");
    assert_eq!(view["outputReadable"], true);

    // 4. Foreground non-daemon command that finishes inside the turn stays off the board.
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "call-fg".to_owned(),
            title: "Run command".to_owned(),
            body: json!({
                "CommandLine": "git status --short",
                "toolSummary": "Git status"
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        1_300,
    );
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "call-fg".to_owned(),
            title: "Run command".to_owned(),
            body: "Command exited with code 0.".to_owned(),
            status: "completed".to_owned(),
        },
        1_400,
    );

    // 5. Aborted turn preserves daemon command and drops finished foreground command.
    assert!(tracker.turn_ended(true, 1_500));
    let after_abort = tracker.visible_tasks();
    assert_eq!(after_abort.len(), 1);
    assert_eq!(after_abort[0].id, "call-1");
    assert!(tracker.inspect("call-fg").is_none());
}

#[test]
fn agy_schedules_timers_crons_wakeups_and_manage_task_reconcile() {
    let mut tracker = LiveSessionTracker::new("antigravity", Some("conv-sched"));
    tracker.set_in_turn(true);

    // 1. One-shot timer armed with immediate `completed` within registration window.
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "sched-timer".to_owned(),
            title: "Run schedule".to_owned(),
            body: json!({
                "DurationSeconds": 30,
                "Prompt": "Check build status",
                "TimerCondition": "worker-1"
            })
            .to_string(),
            status: "pending".to_owned(),
        },
        10_000,
    );
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "sched-timer".to_owned(),
            title: "Run schedule".to_owned(),
            body: "Scheduled timer is running as a background task. task id: conv-sched/task-10"
                .to_owned(),
            status: "completed".to_owned(),
        },
        10_200,
    );
    assert_eq!(tracker.next_deadline_ms(), Some(40_000));
    let timer = tracker.inspect("sched-timer").unwrap();
    assert_eq!(timer.status, "running");
    assert_eq!(timer.stop_capability, "ask_agent");
    assert!(!timer.output_readable);
    assert!(
        tracker
            .cancel_prompt("sched-timer")
            .unwrap()
            .contains("TaskId: conv-sched/task-10")
    );

    // Sender mismatch leaves timer running; matching sender cancels it.
    assert!(!tracker.on_sender_event("other-worker", 15_000));
    assert!(tracker.on_sender_event("worker-1", 16_000));
    let cancelled = tracker.inspect("sched-timer").unwrap();
    assert_eq!(cancelled.status, "stopped");
    assert_eq!(cancelled.summary.as_deref(), Some("Cancelled by message"));

    // 2. Second one-shot timer expires cleanly via sweep().
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "sched-expire".to_owned(),
            title: "Run schedule".to_owned(),
            body: json!({
                "DurationSeconds": 5,
                "Prompt": "Expire soon"
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        20_000,
    );
    assert!(tracker.sweep(24_999).is_empty());
    let expired = tracker.sweep(25_000);
    assert_eq!(
        expired,
        vec![("sched-expire".to_owned(), "completed", "Timer fired")]
    );

    // 3. Daemon cron job carries across turn_ended and settles on manage_task kill.
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "sched-cron".to_owned(),
            title: "Run schedule".to_owned(),
            body: json!({
                "CronExpression": "*/5 * * * *",
                "Prompt": "Poll CI",
                "IsDaemon": true,
                "MaxIterations": 3
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        30_000,
    );
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "sched-cron".to_owned(),
            title: "Run schedule".to_owned(),
            body: "Scheduled cron is running as a background task. task id: conv-sched/task-22"
                .to_owned(),
            status: "completed".to_owned(),
        },
        30_300,
    );
    assert!(tracker.turn_ended(false, 31_000));
    assert_eq!(tracker.inspect("sched-cron").unwrap().status, "running");

    // manage_task kill settles the carried cron job even between turns.
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "manage-1".to_owned(),
            title: "Run manage_task".to_owned(),
            body: json!({
                "Action": "kill",
                "TaskId": "conv-sched/task-22"
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        32_000,
    );
    let kill_delta = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "manage-1".to_owned(),
            title: "Run manage_task".to_owned(),
            body: "Task \"conv-sched/task-22\" cancelled.".to_owned(),
            status: "completed".to_owned(),
        },
        32_100,
    );
    assert!(kill_delta.board_changed);
    assert_eq!(tracker.inspect("sched-cron").unwrap().status, "stopped");
}

#[test]
fn parses_acp_session_message_completions_and_pending_matches() {
    let mut tracker = LiveSessionTracker::new("antigravity", Some("conv-msg"));
    tracker.set_in_turn(true);

    // Start background command without task id yet.
    let _ = tracker.observe_acp_update(
        &json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "cmd-1",
            "name": "run_command",
            "title": "Run command",
            "status": "in_progress",
            "rawInput": { "CommandLine": "cargo build", "toolSummary": "Build workspace" }
        }),
        true,
        1_000,
    );
    assert!(tracker.set_waiting(true, 1_100));

    // Timeout ping must NOT match as terminal completion.
    assert!(
        parse_agy_task_completions("Task id \"conv-msg/task-7\" is still running after 30s.")
            .is_empty()
    );

    // Completion arrives via streamed session_message + chunk before taskId is observed.
    let d1 = tracker.observe_acp_update(
        &json!({
            "sessionUpdate": "session_message",
            "messageId": "m-1",
            "content": [{
                "type": "text",
                "text": "<SYSTEM_MESSAGE>\nTask id \"conv-msg/task-7\" finished with result:\n"
            }]
        }),
        true,
        2_000,
    );
    assert!(d1.unmatched_completion);
    let _ = tracker.observe_acp_update(
        &json!({
            "sessionUpdate": "session_message_chunk",
            "messageId": "m-1",
            "content": {
                "type": "text",
                "text": "Command exited with code 2.\n</SYSTEM_MESSAGE>"
            }
        }),
        true,
        2_100,
    );

    // Later tool update reveals task id -> pending completion settles immediately.
    let d2 = tracker.observe_acp_update(
        &json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "cmd-1",
            "status": "in_progress",
            "rawOutput": { "taskId": "conv-msg/task-7" }
        }),
        true,
        2_200,
    );
    assert!(d2.board_changed);
    let rec = tracker.inspect("cmd-1").unwrap();
    assert_eq!(rec.status, "failed");
    assert_eq!(rec.summary.as_deref(), Some("Command exited with code 2."));
}

#[test]
fn rejects_unsafe_file_urls_and_reconciles_confined_transcript_entries() {
    // Reject remote hosts, traversal, and non-file URLs.
    assert!(extract_agy_task_log_path("Log: file://evil-host/share/task-1.log").is_none());
    assert!(extract_agy_task_log_path("Log: file:///tmp/../etc/passwd").is_none());
    assert!(extract_agy_task_log_path("Log: http://127.0.0.1/task-1.log").is_none());

    let home = tempfile::tempdir().unwrap();
    let acp_sid = "conv-tr-1";
    let safe_log = board::agy_task_log_file_from_task_id(
        "conv-tr-1/task-55",
        acp_sid,
        home.path(),
        "antigravity-cli",
    )
    .unwrap();
    fs::create_dir_all(safe_log.parent().unwrap()).unwrap();
    fs::write(&safe_log, "boot ok\nready\n").unwrap();

    let transcript = home
        .path()
        .join(".gemini")
        .join("antigravity-cli")
        .join("brain")
        .join(acp_sid)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let log_url = format!(
        "file:///{}",
        safe_log
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
    );
    let line1 = json!({
        "content": format!("Task Description: npm run watch\ntask id: conv-tr-1/task-55\nTask logs are available at: {log_url}")
    });
    let line2 = json!({
        "content": "Task id \"conv-tr-1/task-55\" was killed with result:\nCommand was terminated by signal or canceled.\n"
    });
    fs::write(&transcript, format!("{line1}\n{line2}\n")).unwrap();

    let mut tracker = LiveSessionTracker::new("antigravity", Some(acp_sid));
    tracker.set_in_turn(true);
    let _ = tracker.observe_runtime_event(
        &RuntimeEvent::Tool {
            id: "call-tr".to_owned(),
            title: "Run command".to_owned(),
            body: json!({
                "CommandLine": "npm run watch",
                "toolSummary": "Watch",
                "IsDaemon": true
            })
            .to_string(),
            status: "in_progress".to_owned(),
        },
        5_000,
    );

    let delta = tracker.reconcile_transcript_completions(home.path(), 6_000);
    assert!(delta.board_changed);
    let rec = tracker.inspect("call-tr").unwrap();
    assert_eq!(rec.status, "stopped");
    assert_eq!(
        rec.summary.as_deref(),
        Some("Command was terminated by signal or canceled.")
    );
    assert_eq!(
        tracker.resolve_safe_log_file(&rec, home.path()),
        Some(safe_log)
    );
}

#[test]
fn validates_owned_command_specs_strictly() {
    let cwd = test_cwd();
    assert_eq!(
        validate_command_spec(
            &OwnedCommandSpec::new(PathBuf::from("relative/bin"), vec![], cwd.clone()),
            false
        ),
        Err("invalid_request")
    );
    assert_eq!(
        validate_command_spec(
            &OwnedCommandSpec::new(PathBuf::from(r"C:\Tools\script.cmd"), vec![], cwd.clone()),
            true
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        validate_command_spec(
            &OwnedCommandSpec::new(PathBuf::from(r"\\.\pipe\evil"), vec![], cwd.clone()),
            true
        ),
        Err("invalid_request")
    );
    assert!(is_windows_batch_shim_str(r"C:\foo\bar.BAT "));
    assert!(is_windows_device_path_str(
        r"\??\C:\Windows\System32\cmd.exe"
    ));
}

#[test]
fn owned_process_streams_output_and_stops_via_cancel_flag() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let mut spec = spec_for_helper("helper_stream_then_sleep");
    spec.max_output_bytes = 4 * 1024;

    let proc = OwnedProcess::spawn(
        &spec,
        Some(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        })),
    )
    .expect("spawn helper");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !proc.output_snapshot().text.contains("READY_MARKER") {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for helper output"
        );
        thread::sleep(Duration::from_millis(20));
    }

    let slice = proc.slice_log(None, MIN_LOG_BYTES);
    assert!(slice.output.contains("READY_MARKER"));
    assert!(proc.is_running());

    // Trigger stop through the exact CancelFlag shared with broker/board.rs.
    let flag = proc.cancel_flag();
    flag.store(true, Ordering::Release);

    let stop_deadline = Instant::now() + Duration::from_secs(5);
    while proc.is_running() {
        assert!(
            Instant::now() < stop_deadline,
            "timed out waiting for cancel stop"
        );
        thread::sleep(Duration::from_millis(20));
    }

    match proc.state() {
        OwnedProcessState::Exited {
            exit: OwnedProcessExit::Stopped,
            ..
        } => {}
        other => panic!("expected Stopped state, got {other:?}"),
    }
    assert!(wakes.load(Ordering::Relaxed) > 0);
    // Double stop is an idempotent no-op.
    proc.request_stop();
}

#[test]
fn owned_process_captures_natural_exit_and_truncation() {
    let mut spec = spec_for_helper("helper_emit_burst_and_exit");
    spec.max_output_bytes = 4 * 1024;
    let proc = OwnedProcess::spawn(&spec, None).expect("spawn burst helper");

    let deadline = Instant::now() + Duration::from_secs(5);
    while proc.is_running() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for helper exit"
        );
        thread::sleep(Duration::from_millis(20));
    }

    match proc.state() {
        OwnedProcessState::Exited {
            exit: OwnedProcessExit::Completed { code: 0 },
            ..
        } => {}
        other => panic!("expected Completed(0), got {other:?}"),
    }
    let snap = proc.output_snapshot();
    assert!(snap.truncated);
    assert!(snap.text.contains("TAIL_DONE"));
}

#[test]
#[ignore]
fn helper_stream_then_sleep() {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "READY_MARKER");
    let _ = out.flush();
    thread::sleep(Duration::from_secs(30));
}

#[test]
#[ignore]
fn helper_emit_burst_and_exit() {
    let mut out = io::stdout().lock();
    let line = format!("{}\n", "x".repeat(256));
    for _ in 0..32 {
        let _ = out.write_all(line.as_bytes());
    }
    let _ = writeln!(out, "TAIL_DONE");
    let _ = out.flush();
}
