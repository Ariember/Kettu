use std::io::{self, BufRead, BufReader, Cursor, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::{Channel, DriverResult, Event, Input, Outcome, Turn};
use super::process::{
    is_windows_batch_shim_str, is_windows_device_path_str, validate_turn_for_platform,
};
use super::{SharedInbox, StdoutEvent, drive, drive_with_config, read_ndjson_stream};

fn test_cwd() -> PathBuf {
    std::env::temp_dir()
}

fn turn_for_helper(helper_name: &str, extra_args: &[&str]) -> Turn {
    let mut args = vec![
        "--exact".to_string(),
        format!("desktop::runtime::stdio::tests::{helper_name}"),
        "--ignored".to_string(),
        "--nocapture".to_string(),
    ];
    if !extra_args.is_empty() {
        args.push("--".to_string());
        args.extend(extra_args.iter().map(|s| (*s).to_string()));
    }
    Turn {
        agent: "test".to_string(),
        program: std::env::current_exe().expect("current test executable"),
        args,
        cwd: test_cwd(),
        resume: None,
        model: None,
        mode: None,
        effort: None,
        text: String::new(),
        images: Vec::new(),
        files: Vec::new(),
        environment: Default::default(),
        provider: None,
        mcp_servers: Vec::new(),
    }
}

fn helper_turn_raw(program: PathBuf, args: Vec<String>, cwd: PathBuf) -> Turn {
    Turn {
        agent: "test".to_string(),
        program,
        args,
        cwd,
        resume: None,
        model: None,
        mode: None,
        effort: None,
        text: String::new(),
        images: Vec::new(),
        files: Vec::new(),
        environment: Default::default(),
        provider: None,
        mcp_servers: Vec::new(),
    }
}

fn is_process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: Opening a process for synchronize-only probing and closing the handle immediately.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let status = unsafe { WaitForSingleObject(handle, 0) };
        unsafe {
            let _ = CloseHandle(handle);
        }
        status != WAIT_OBJECT_0
    }
    #[cfg(unix)]
    {
        let Ok(raw_pid) = i32::try_from(pid) else {
            return false;
        };
        // SAFETY: Signal 0 only checks process existence without delivering a signal.
        unsafe { libc::kill(raw_pid, 0) == 0 }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

// ---------------------------------------------------------------------------
// Unit tests (validation, priority inbox)
// ---------------------------------------------------------------------------

#[test]
fn validates_program_args_and_cwd_without_spawning() {
    let cwd = test_cwd();
    let exe = std::env::current_exe().expect("current exe");

    let empty_prog = helper_turn_raw(PathBuf::new(), Vec::new(), cwd.clone());
    assert_eq!(
        validate_turn_for_platform(&empty_prog, false),
        Err("invalid_request")
    );

    let nul_prog = helper_turn_raw(PathBuf::from("agent\0bad"), Vec::new(), cwd.clone());
    assert_eq!(
        validate_turn_for_platform(&nul_prog, false),
        Err("invalid_request")
    );

    let newline_prog = helper_turn_raw(PathBuf::from("agent\nbad"), Vec::new(), cwd.clone());
    assert_eq!(
        validate_turn_for_platform(&newline_prog, false),
        Err("invalid_request")
    );

    let dir_prog = helper_turn_raw(cwd.clone(), Vec::new(), cwd.clone());
    assert_eq!(
        validate_turn_for_platform(&dir_prog, false),
        Err("invalid_request")
    );

    let nul_arg = helper_turn_raw(
        exe.clone(),
        vec!["ok".into(), "bad\0arg".into()],
        cwd.clone(),
    );
    assert_eq!(
        validate_turn_for_platform(&nul_arg, false),
        Err("invalid_request")
    );

    let missing_cwd = helper_turn_raw(
        exe.clone(),
        Vec::new(),
        cwd.join("kettu-stdio-nonexistent-dir-9b2f"),
    );
    assert_eq!(
        validate_turn_for_platform(&missing_cwd, false),
        Err("invalid_request")
    );

    let file_as_cwd = helper_turn_raw(exe.clone(), Vec::new(), exe.clone());
    assert_eq!(
        validate_turn_for_platform(&file_as_cwd, false),
        Err("invalid_request")
    );

    let batch_shim = helper_turn_raw(PathBuf::from(r"C:\tools\agent.CMD. "), Vec::new(), cwd);
    assert_eq!(
        validate_turn_for_platform(&batch_shim, true),
        Err("unsafe_executable")
    );

    assert!(is_windows_batch_shim_str(r"C:\bin\codex.cmd"));
    assert!(is_windows_batch_shim_str(r"C:\bin\codex.BAT.. "));
    assert!(!is_windows_batch_shim_str(r"C:\bin\codex.exe"));
    assert!(is_windows_device_path_str(r"\\.\pipe\test"));
    assert!(is_windows_device_path_str(
        r"\??\C:\Windows\System32\cmd.exe"
    ));
    assert!(is_windows_device_path_str(r"\\?\pipe\test"));
    assert!(!is_windows_device_path_str(r"\\?\C:\tools\codex.exe"));
}

#[test]
fn inbox_prioritizes_cancel_over_choices_and_buffered_stdout() {
    let inbox = SharedInbox::new();
    assert!(inbox.push_stdout(StdoutEvent::Message(json!({ "seq": 1 }))));
    assert!(inbox.push_stdout(StdoutEvent::Message(json!({ "seq": 2 }))));
    inbox.push_control(Input::Choice {
        request: "req-1".to_string(),
        option: "allow".to_string(),
    });
    inbox.push_control(Input::Cancel);

    assert!(matches!(inbox.recv(Duration::ZERO), Ok(Input::Cancel)));
    match inbox.recv(Duration::ZERO) {
        Ok(Input::Choice { request, option }) => {
            assert_eq!(request, "req-1");
            assert_eq!(option, "allow");
        }
        other => panic!("expected Choice, got {other:?}"),
    }
    match inbox.recv(Duration::ZERO) {
        Ok(Input::Message(val)) => assert_eq!(val["seq"], 1),
        other => panic!("expected seq 1, got {other:?}"),
    }
    match inbox.recv(Duration::ZERO) {
        Ok(Input::Message(val)) => assert_eq!(val["seq"], 2),
        other => panic!("expected seq 2, got {other:?}"),
    }
    assert!(matches!(inbox.recv(Duration::ZERO), Ok(Input::Timeout)));

    inbox.mark_stdout_closed(true);
    assert!(matches!(inbox.recv(Duration::ZERO), Ok(Input::Closed)));
}

#[test]
fn read_ndjson_stream_strips_leading_bom_skips_noise_and_enforces_exact_limit() {
    let exact_line = format!("{{\"k\":\"{}\"}}", "a".repeat(20));
    let limit = exact_line.len();
    let mut payload = Vec::new();
    payload.extend_from_slice(b"\xEF\xBB\xBF");
    payload.extend_from_slice(exact_line.as_bytes());
    payload.extend_from_slice(b"\r\nnot-json diagnostic line\r\n   \r\n");
    payload.extend_from_slice(b"{\"tail\":true}");

    let shared = Arc::new(SharedInbox::new());
    read_ndjson_stream(Cursor::new(payload), Arc::clone(&shared), limit);

    match shared.recv(Duration::ZERO) {
        Ok(Input::Message(v)) => assert_eq!(v["k"], "a".repeat(20)),
        other => panic!("expected BOM-stripped exact-limit message, got {other:?}"),
    }
    match shared.recv(Duration::ZERO) {
        Ok(Input::Message(v)) => assert_eq!(v["tail"], true),
        other => panic!("expected EOF tail message, got {other:?}"),
    }
    assert!(matches!(shared.recv(Duration::ZERO), Ok(Input::Closed)));

    let over = format!("{{\"k\":\"{}\"}}\n", "a".repeat(21));
    let shared_over = Arc::new(SharedInbox::new());
    read_ndjson_stream(
        Cursor::new(over.into_bytes()),
        Arc::clone(&shared_over),
        limit,
    );
    assert_eq!(shared_over.recv(Duration::ZERO), Err("frame_too_large"));
    assert!(matches!(
        shared_over.recv(Duration::ZERO),
        Ok(Input::Closed)
    ));
}

// ---------------------------------------------------------------------------
// Observable subprocess integration tests (no live profiles or external CLIs)
// ---------------------------------------------------------------------------

#[test]
fn ndjson_roundtrip_bom_crlf_noise_events_and_sender_kept_alive() {
    let turn = turn_for_helper("helper_ndjson_roundtrip", &[]);
    let (_tx_kept_alive, rx) = mpsc::channel();
    let mut emitted = Vec::new();

    fn run_driver(_turn: &Turn, ch: &mut dyn Channel) -> DriverResult<Outcome> {
        // Expect first JSON frame after BOM + CRLF + diagnostic banner.
        let ready = ch.recv(Duration::from_secs(5))?;
        match ready {
            Input::Message(v) => {
                assert_eq!(v["kind"], "ready");
                ch.emit(Event::Session("sess-1".to_string()))?;
            }
            other => panic!("expected ready message, got {other:?}"),
        }

        ch.send(json!({ "op": "ping", "n": 42 }))?;

        let reply = ch.recv(Duration::from_secs(5))?;
        match reply {
            Input::Message(v) => {
                assert_eq!(v["op"], "pong");
                assert_eq!(v["n"], 42);
                ch.emit(Event::Text("done".to_string()))?;
            }
            other => panic!("expected pong message, got {other:?}"),
        }

        // Trailing JSON without final newline flushed on EOF.
        let tail = ch.recv(Duration::from_secs(5))?;
        match tail {
            Input::Message(v) => assert_eq!(v["kind"], "tail"),
            other => panic!("expected tail message, got {other:?}"),
        }

        let closed = ch.recv(Duration::from_secs(5))?;
        assert!(matches!(closed, Input::Closed));
        Ok(Outcome::Completed)
    }

    let started = Instant::now();
    let outcome = drive(
        &turn,
        rx,
        &mut |ev| {
            emitted.push(ev);
            Ok(())
        },
        run_driver,
    )
    .expect("drive should succeed");

    assert_eq!(outcome, Outcome::Completed);
    // Keeping `_tx_kept_alive` open must never stall shutdown.
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(emitted.len(), 2);
    assert!(matches!(&emitted[0], Event::Session(s) if s == "sess-1"));
    assert!(matches!(&emitted[1], Event::Text(s) if s == "done"));
}

#[test]
fn shell_metacharacters_in_args_are_passed_literally_without_shell() {
    let injected = [
        "& echo injected",
        "; rm -rf /",
        "$(whoami)",
        "%COMSPEC%",
        "quoted \"arg\" | cat",
    ];
    let turn = turn_for_helper("helper_echo_args", &injected);
    let (_tx, rx) = mpsc::channel();
    let mut observed: Vec<String> = Vec::new();

    fn run_driver(_turn: &Turn, ch: &mut dyn Channel) -> DriverResult<Outcome> {
        match ch.recv(Duration::from_secs(5))? {
            Input::Message(val) => {
                let text = serde_json::to_string(&val["args"]).map_err(|_| "io_error")?;
                ch.emit(Event::Text(text))?;
                Ok(Outcome::Completed)
            }
            _ => Err("io_error"),
        }
    }

    let outcome = drive(
        &turn,
        rx,
        &mut |ev| {
            if let Event::Text(s) = ev {
                observed.push(s);
            }
            Ok(())
        },
        run_driver,
    )
    .expect("drive should succeed");

    assert_eq!(outcome, Outcome::Completed);
    assert_eq!(observed.len(), 1);
    let parsed: Vec<String> = serde_json::from_str(&observed[0]).expect("valid args array");
    assert_eq!(parsed, injected);
}

#[test]
fn cancel_interrupts_stalled_partial_read_promptly() {
    let turn = turn_for_helper("helper_stall_partial_line", &[]);
    let (tx, rx) = mpsc::channel();

    let sender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        let _ = tx.send(Input::Cancel);
    });

    fn run_driver(_turn: &Turn, ch: &mut dyn Channel) -> DriverResult<Outcome> {
        // Long recv timeout; cancel must wake immediately despite stalled stdout read.
        match ch.recv(Duration::from_secs(30))? {
            Input::Cancel => Ok(Outcome::Cancelled),
            other => panic!("expected Cancel, got {other:?}"),
        }
    }

    let started = Instant::now();
    let outcome = drive(&turn, rx, &mut |_| Ok(()), run_driver).expect("cancel succeeds");
    sender.join().expect("sender thread");

    assert_eq!(outcome, Outcome::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "cancellation took too long: {:?}",
        started.elapsed()
    );
}

#[test]
fn delivers_timeout_choice_and_closed_in_order() {
    let turn = turn_for_helper("helper_choice_handshake", &[]);
    let (tx, rx) = mpsc::channel();

    let sender = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        let _ = tx.send(Input::Choice {
            request: "perm-7".to_string(),
            option: "allow_once".to_string(),
        });
    });

    fn run_driver(_turn: &Turn, ch: &mut dyn Channel) -> DriverResult<Outcome> {
        match ch.recv(Duration::from_secs(5))? {
            Input::Message(v) => assert_eq!(v["ask"], "perm-7"),
            other => panic!("expected permission prompt, got {other:?}"),
        }

        // Before the choice arrives, a short recv must report Timeout.
        assert!(matches!(
            ch.recv(Duration::from_millis(30))?,
            Input::Timeout
        ));

        let (request, option) = match ch.recv(Duration::from_secs(5))? {
            Input::Choice { request, option } => (request, option),
            other => panic!("expected Choice, got {other:?}"),
        };
        ch.send(json!({ "request": request, "option": option }))?;

        match ch.recv(Duration::from_secs(5))? {
            Input::Message(v) => {
                assert_eq!(v["approved"], "perm-7");
                assert_eq!(v["option"], "allow_once");
            }
            other => panic!("expected approval ack, got {other:?}"),
        }

        assert!(matches!(ch.recv(Duration::from_secs(5))?, Input::Closed));
        Ok(Outcome::Completed)
    }

    let outcome = drive(&turn, rx, &mut |_| Ok(()), run_driver).expect("handshake succeeds");
    sender.join().expect("sender thread");
    assert_eq!(outcome, Outcome::Completed);
}

#[test]
fn oversized_incoming_and_outgoing_frames_are_bounded() {
    let turn = turn_for_helper("helper_oversize_line", &[]);
    let (_tx, rx) = mpsc::channel();

    fn run_driver(_turn: &Turn, ch: &mut dyn Channel) -> DriverResult<Outcome> {
        // Outgoing frame larger than configured 256-byte limit is rejected without corrupting pipe.
        let big_out = json!({ "payload": "x".repeat(400) });
        assert_eq!(ch.send(big_out), Err("frame_too_large"));

        // First valid incoming line before the oversized line is still delivered in order.
        match ch.recv(Duration::from_secs(5))? {
            Input::Message(v) => assert_eq!(v["before"], true),
            other => panic!("expected valid line before oversize, got {other:?}"),
        }

        // Oversized incoming line without newline fails promptly with frame_too_large.
        assert_eq!(ch.recv(Duration::from_secs(5)), Err("frame_too_large"));
        Ok(Outcome::Completed)
    }

    let outcome = drive_with_config(
        &turn,
        rx,
        &mut |_| Ok(()),
        run_driver,
        256,
        Duration::from_millis(100),
    )
    .expect("driver handled oversize cleanly");
    assert_eq!(outcome, Outcome::Completed);
}

#[test]
fn shutdown_terminates_process_tree_including_grandchild_holding_stdout() {
    let turn = turn_for_helper("helper_spawn_grandchild", &[]);
    let (_tx, rx) = mpsc::channel();
    let mut grandchild_pid: Option<u32> = None;

    fn run_driver(_turn: &Turn, ch: &mut dyn Channel) -> DriverResult<Outcome> {
        match ch.recv(Duration::from_secs(5))? {
            Input::Message(v) => {
                let pid = v["grandchild_pid"].as_u64().ok_or("io_error")?;
                ch.emit(Event::Session(pid.to_string()))?;
                Ok(Outcome::Cancelled)
            }
            _ => Err("io_error"),
        }
    }

    let started = Instant::now();
    let outcome = drive(
        &turn,
        rx,
        &mut |ev| {
            if let Event::Session(pid) = ev {
                grandchild_pid = pid.parse().ok();
            }
            Ok(())
        },
        run_driver,
    )
    .expect("cancel drive succeeds");

    assert_eq!(outcome, Outcome::Cancelled);
    // Grandchild sleeps 30s with inherited stdout; prompt return proves tree kill closed it.
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "process tree shutdown stalled: {:?}",
        started.elapsed()
    );

    let pid = grandchild_pid.expect("grandchild pid reported");
    let wait_dead = Instant::now() + Duration::from_secs(2);
    while is_process_alive(pid) && Instant::now() < wait_dead {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !is_process_alive(pid),
        "grandchild process {pid} survived shutdown"
    );
}

#[test]
fn emit_error_propagates_and_terminates_child() {
    let turn = turn_for_helper("helper_ndjson_roundtrip", &[]);
    let (_tx, rx) = mpsc::channel();

    fn run_driver(_turn: &Turn, ch: &mut dyn Channel) -> DriverResult<Outcome> {
        let _ = ch.recv(Duration::from_secs(5))?;
        ch.emit(Event::Text("boom".to_string()))?;
        Ok(Outcome::Completed)
    }

    let err = drive(&turn, rx, &mut |_| Err("consumer_stopped"), run_driver)
        .expect_err("emit error must propagate");
    assert_eq!(err, "consumer_stopped");
}

#[cfg(windows)]
#[test]
fn drive_rejects_windows_batch_shim_before_spawn() {
    let cwd = test_cwd();
    let shim = cwd.join(format!("kettu-stdio-shim-{}.cmd", std::process::id()));
    let turn = helper_turn_raw(shim, Vec::new(), cwd);
    let (_tx, rx) = mpsc::channel();

    fn never_called(_turn: &Turn, _ch: &mut dyn Channel) -> DriverResult<Outcome> {
        panic!("run must not be called for rejected batch shim")
    }

    assert_eq!(
        drive(&turn, rx, &mut |_| Ok(()), never_called),
        Err("unsafe_executable")
    );
}

// ---------------------------------------------------------------------------
// Ignored child-process helpers invoked via `current_exe()`
// ---------------------------------------------------------------------------

#[test]
#[ignore]
fn helper_ndjson_roundtrip() {
    let mut stdout = io::stdout().lock();
    // Separate from libtest banner, then emit diagnostic noise, blank line, and CRLF JSON.
    let _ = stdout.write_all(b"\r\nstarting stub agent...\r\n\r\n{\"kind\":\"ready\"}\r\n");
    let _ = stdout.flush();

    let stdin = io::stdin();
    let mut line = String::new();
    let mut reader = BufReader::new(stdin.lock());
    if reader.read_line(&mut line).unwrap_or(0) > 0
        && let Ok(val) = serde_json::from_str::<Value>(line.trim())
    {
        let reply = json!({ "op": "pong", "n": val["n"] });
        let _ = writeln!(stdout, "{reply}");
        let _ = stdout.flush();
    }

    // Write final frame without trailing newline and exit before libtest appends status text.
    let _ = stdout.write_all(b"{\"kind\":\"tail\"}");
    let _ = stdout.flush();
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_echo_args() {
    let raw: Vec<String> = std::env::args().collect();
    let after_sep = raw
        .iter()
        .position(|arg| arg == "--")
        .map(|idx| raw[idx + 1..].to_vec())
        .unwrap_or_default();
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "{}", json!({ "args": after_sep }));
    let _ = stdout.flush();
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_stall_partial_line() {
    let mut stdout = io::stdout().lock();
    // Write partial JSON with no newline, then stall.
    let _ = stdout.write_all(b"\n{\"partial\":true");
    let _ = stdout.flush();
    thread::sleep(Duration::from_secs(30));
}

#[test]
#[ignore]
fn helper_choice_handshake() {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "{}", json!({ "ask": "perm-7" }));
    let _ = stdout.flush();

    let stdin = io::stdin();
    let mut line = String::new();
    let mut reader = BufReader::new(stdin.lock());
    if reader.read_line(&mut line).unwrap_or(0) > 0
        && let Ok(val) = serde_json::from_str::<Value>(line.trim())
    {
        let ack = json!({
            "approved": val["request"],
            "option": val["option"],
        });
        let _ = writeln!(stdout, "{ack}");
        let _ = stdout.flush();
    }
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_oversize_line() {
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "{}", json!({ "before": true }));
    let _ = stdout.flush();
    // Stream > 256 bytes without a newline, then stall to prove immediate oversize detection.
    let payload = format!("{{\"blob\":\"{}\"", "a".repeat(1024));
    let _ = stdout.write_all(payload.as_bytes());
    let _ = stdout.flush();
    thread::sleep(Duration::from_secs(10));
}

#[test]
#[ignore]
fn helper_spawn_grandchild() {
    let exe = std::env::current_exe().expect("current exe");
    let mut cmd = Command::new(&exe);
    cmd.args([
        "--exact",
        "desktop::runtime::stdio::tests::helper_grandchild_sleeper",
        "--ignored",
        "--nocapture",
    ])
    .stdin(Stdio::null())
    // Inherit parent's stdout pipe so surviving grandchild would keep stdout open.
    .stdout(Stdio::inherit())
    .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }

    let mut grandchild = cmd.spawn().expect("spawn grandchild");
    let pid = grandchild.id();
    {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout);
        let _ = writeln!(stdout, "{}", json!({ "grandchild_pid": pid }));
        let _ = stdout.flush();
    }
    // Wait until parent terminates the process tree.
    let _ = grandchild.wait();
}

#[test]
#[ignore]
fn helper_grandchild_sleeper() {
    thread::sleep(Duration::from_secs(30));
}
