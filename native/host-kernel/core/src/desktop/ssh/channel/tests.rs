use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;
use tempfile::tempdir;

use crate::transport::transfer::sha256_hex;

use super::argv::{
    SSH_OPTIONS, build_ssh_forward_spec, build_ssh_setup_spec, build_wsl_exec_args,
    build_wsl_forward_spec, build_wsl_setup_spec, classify_ssh_problem, classify_wsl_problem,
    parse_setup_report, parse_ssh_target, parse_wsl_setup_report, quote_posix,
    sanitize_channel_detail, setup_script, validate_ssh_target, validate_wsl_target,
    wsl_setup_script,
};
use super::{
    CancelToken, ChannelError, ChannelManager, ChannelTarget, ConnectRequest, DaemonChannel,
    LoopbackHost, LoopbackTarget, ProcessProgram, RecvEvent, SshAuthMode, SshDevice, SshProblem,
    SshTarget, TransportKind, TransportProblem, UnsupportedAuthKind, WslProblem, WslTarget,
};

const DUPLEX_READY_MARKER: &[u8] = b"KETTU_CH_READY\n";

#[test]
#[ignore = "runs system ssh and ssh-keygen against an isolated loopback SSH server"]
fn openssh_authenticates_forwards_streams_and_reconnects() {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    fn tool(name: &str) -> Command {
        let mut cmd = Command::new(name);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        cmd
    }
    struct Peer(std::process::Child);
    impl Drop for Peer {
        fn drop(&mut self) {
            self.0.stdin.take();
            let _ = self.0.kill();
            self.0.wait().unwrap();
        }
    }

    let dir = tempdir().unwrap();
    let key = dir.path().join("client");
    let status = tool("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(status.success());
    let config = dir.path().join("config");
    fs::write(
        &config,
        "Host *\n  IdentityAgent none\n  GlobalKnownHostsFile none\n",
    )
    .unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/ssh-loopback.mjs");
    let mut peer = Peer(
        tool("node")
            .arg(script)
            .arg(dir.path())
            .arg(port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(peer.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let mut target = SshTarget::new("fixture@127.0.0.1");
    target.ssh_port = Some(line.trim().parse().expect("listening SSH server"));
    target.identity_file = Some(key.to_str().unwrap().to_owned());
    target.config_file = Some(config);
    target.user_known_hosts_files = vec![dir.path().join("known_hosts")];
    let connect = |t| {
        DaemonChannel::start(ConnectRequest::direct(
            ChannelTarget::Ssh(t),
            LoopbackTarget::ipv4(port).unwrap(),
        ))
        .unwrap()
    };
    let echo = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut output = stream.try_clone().unwrap();
            io::copy(&mut stream, &mut output).unwrap();
        }
    });
    let bytes = (0..131_071).map(|n| n as u8).collect::<Vec<_>>();
    for _ in 0..2 {
        let channel = connect(target.clone());
        for chunk in bytes.chunks(8_192) {
            channel.send(chunk).unwrap();
        }
        let echoed =
            read_exact_from_channel(&channel, vec![], bytes.len(), Duration::from_secs(10));
        assert!(bytes == echoed);
        channel.end_send();
        let summary = channel.close();
        assert!(summary.problem.is_none(), "{summary:?}");
    }
    echo.join().unwrap();
    fs::write(dir.path().join("known_hosts"), "").unwrap();
    let refused = connect(target);
    let RecvEvent::Eof(exit) = refused.recv(Duration::from_secs(8)).unwrap() else {
        panic!("untrusted host must close the channel");
    };
    assert_ne!(exit.code, Some(0));
    assert!(exit.problem.is_some());
}
const ENV_TEST_LOG: &str = "KETTU_SSH_CH_TEST_LOG";
const ENV_TEST_MODE: &str = "KETTU_SSH_CH_TEST_MODE";
const ENV_TEST_PORT: &str = "KETTU_SSH_CH_TEST_PORT";
const ENV_TEST_PUBKEY: &str = "KETTU_SSH_CH_TEST_PUBKEY";
const ENV_TEST_PID_FILE: &str = "KETTU_SSH_CH_TEST_PID";

fn sample_public_key(seed: u8) -> (String, String) {
    let bytes = [seed; 32];
    let b64 = STANDARD.encode(bytes);
    let host_id = sha256_hex(&bytes)[..32].to_owned();
    (b64, host_id)
}

fn sample_device(seed: u8) -> SshDevice {
    let (public_key, _) = sample_public_key(seed);
    SshDevice {
        public_key,
        name: "Alice's Workstation".to_owned(),
        kind: "desktop".to_owned(),
        platform: "win32".to_owned(),
        model: "Oinas".to_owned(),
    }
}

fn inherited_env_with(extra: &[(&str, String)]) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = std::env::vars().collect();
    for (k, v) in extra {
        env.insert((*k).to_owned(), v.clone());
    }
    env
}

fn helper_program(helper_name: &str, extra_env: &[(&str, String)]) -> ProcessProgram {
    let env = if extra_env.is_empty() {
        None
    } else {
        Some(inherited_env_with(extra_env))
    };
    ProcessProgram {
        command: std::env::current_exe()
            .expect("current test executable")
            .to_string_lossy()
            .into_owned(),
        args: vec![
            "--exact".to_owned(),
            format!("desktop::ssh::channel::tests::{helper_name}"),
            "--ignored".to_owned(),
            "--nocapture".to_owned(),
            "--".to_owned(),
        ],
        env,
    }
}

fn helper_forwarded_args() -> Vec<String> {
    let raw: Vec<String> = std::env::args().collect();
    raw.iter()
        .position(|arg| arg == "--")
        .map(|idx| raw[idx + 1..].to_vec())
        .unwrap_or_default()
}

fn read_until_ready_channel(channel: &DaemonChannel, timeout: Duration) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    loop {
        if let Some(pos) = find_subslice(&buf, DUPLEX_READY_MARKER) {
            return buf[pos + DUPLEX_READY_MARKER.len()..].to_vec();
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for helper ready marker"
        );
        match channel.recv(remaining).expect("recv while waiting ready") {
            RecvEvent::Data(chunk) => buf.extend_from_slice(&chunk),
            RecvEvent::Timeout => panic!("timeout waiting for ready marker"),
            RecvEvent::Eof(summary) => {
                panic!("helper exited before ready marker: {summary:?}");
            }
        }
    }
}

fn read_until_ready_manager(
    manager: &ChannelManager,
    generation: u64,
    timeout: Duration,
) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    loop {
        if let Some(pos) = find_subslice(&buf, DUPLEX_READY_MARKER) {
            return buf[pos + DUPLEX_READY_MARKER.len()..].to_vec();
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for helper ready marker"
        );
        match manager
            .recv(generation, remaining)
            .expect("recv while waiting ready")
        {
            RecvEvent::Data(chunk) => buf.extend_from_slice(&chunk),
            RecvEvent::Timeout => panic!("timeout waiting for ready marker"),
            RecvEvent::Eof(summary) => {
                panic!("helper exited before ready marker: {summary:?}");
            }
        }
    }
}

fn read_exact_from_channel(
    channel: &DaemonChannel,
    mut buf: Vec<u8>,
    expected_len: usize,
    timeout: Duration,
) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    while buf.len() < expected_len {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out reading {} bytes (got {})",
            expected_len,
            buf.len()
        );
        match channel.recv(remaining).expect("recv exact") {
            RecvEvent::Data(chunk) => buf.extend_from_slice(&chunk),
            RecvEvent::Timeout => panic!("timeout reading bytes"),
            RecvEvent::Eof(summary) => {
                panic!("unexpected EOF after {} bytes: {summary:?}", buf.len());
            }
        }
    }
    buf
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: Opening a process handle for synchronize-only probe and closing immediately.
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
        // SAFETY: Signal 0 probes process existence without sending a signal.
        unsafe { libc::kill(raw_pid, 0) == 0 }
    }
    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

fn wait_until_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !is_process_alive(pid) {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    !is_process_alive(pid)
}

// ---------------------------------------------------------------------------
// Unit tests: argv construction, loopback guards, auth pre-flight, parsers
// ---------------------------------------------------------------------------

#[test]
fn public_handles_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<CancelToken>();
    assert_send_sync::<DaemonChannel>();
    assert_send_sync::<ChannelManager>();
    assert_send_sync::<super::ConnectionInfo>();
    assert_send_sync::<ChannelError>();
}

#[test]
fn loopback_target_strictly_allows_ipv4_and_ipv6_loopback_only() {
    assert_eq!(
        LoopbackTarget::parse("127.0.0.1", 4242)
            .unwrap()
            .format_ssh_forward(),
        "127.0.0.1:4242"
    );
    assert_eq!(
        LoopbackTarget::parse("::1", 65535)
            .unwrap()
            .format_ssh_forward(),
        "[::1]:65535"
    );
    assert_eq!(LoopbackTarget::ipv4(4242).unwrap().host, LoopbackHost::Ipv4);
    assert_eq!(LoopbackTarget::ipv6(4242).unwrap().host, LoopbackHost::Ipv6);

    for (host, port) in [
        ("127.0.0.1", 0),
        ("::1", 0),
        ("localhost", 4242),
        ("0.0.0.0", 4242),
        ("10.0.0.5", 4242),
        ("[::1]", 4242),
    ] {
        assert!(
            LoopbackTarget::parse(host, port).is_err(),
            "expected rejection for {host}:{port}"
        );
    }
}

#[test]
fn ssh_argv_guards_loopback_auth_and_rejects_insecure_options() {
    let key_path = if cfg!(windows) {
        r"C:\Users\tester\.ssh\id_ed25519"
    } else {
        "/home/tester/.ssh/id_ed25519"
    };
    let kh_path = if cfg!(windows) {
        PathBuf::from(r"C:\Users\tester\.kettu\ssh-known-hosts")
    } else {
        PathBuf::from("/home/tester/.kettu/ssh-known-hosts")
    };

    let mut target = SshTarget::new("alice@devbox");
    target.ssh_port = Some(2222);
    target.auth = SshAuthMode::AuthorizedKeyFile {
        path: key_path.to_owned(),
    };
    target.user_known_hosts_files = vec![kh_path.clone()];

    let validated = validate_ssh_target(&target, cfg!(windows)).expect("valid ssh target");
    let spec = build_ssh_forward_spec(&validated, LoopbackTarget::ipv4(9001).unwrap())
        .expect("valid forward spec");

    assert_eq!(spec.command, "ssh");
    for opt in SSH_OPTIONS {
        assert!(spec.args.iter().any(|a| a == opt), "missing option {opt}");
    }
    let w_idx = spec.args.iter().position(|a| a == "-W").expect("-W flag");
    assert_eq!(spec.args[w_idx + 1], "127.0.0.1:9001");
    assert!(spec.args.iter().any(|a| a == "IdentitiesOnly=yes"));
    assert!(spec.args.iter().any(|a| a == "StrictHostKeyChecking=yes"));
    assert!(spec.args.iter().any(|a| a == "UpdateHostKeys=no"));
    assert!(
        !spec
            .args
            .iter()
            .any(|a| a.contains("StrictHostKeyChecking=no"))
    );
    assert!(!spec.args.iter().any(|a| a.contains("/dev/null")));

    let setup_spec = build_ssh_setup_spec(&validated).expect("valid setup spec");
    assert_eq!(setup_spec.args.last().map(String::as_str), Some("sh -s"));
    assert!(!setup_spec.args.iter().any(|a| a == "-W"));

    // Reject insecure known_hosts targets.
    let mut bad_kh = SshTarget::new("alice@devbox");
    bad_kh.user_known_hosts_files = vec![PathBuf::from("/dev/null")];
    assert!(validate_ssh_target(&bad_kh, false).is_err());

    // Reject smuggled -W in program prefix args.
    let mut smuggled = SshTarget::new("alice@devbox");
    smuggled.program = Some(ProcessProgram {
        command: "ssh".to_owned(),
        args: vec!["-W".to_owned(), "10.0.0.1:22".to_owned()],
        env: None,
    });
    assert!(validate_ssh_target(&smuggled, cfg!(windows)).is_err());

    // Reject Windows .cmd/.bat shims.
    let mut shim = SshTarget::new("alice@devbox");
    shim.program = Some(ProcessProgram {
        command: r"C:\tools\ssh.CMD".to_owned(),
        args: Vec::new(),
        env: None,
    });
    assert!(validate_ssh_target(&shim, true).is_err());

    // Reject option-injecting targets.
    assert!(parse_ssh_target("-oProxyCommand=evil").is_none());
    assert!(parse_ssh_target("user@host with space").is_none());
    assert!(parse_ssh_target("ssh://user:pass@host").is_none());
    assert_eq!(
        parse_ssh_target("alice@[::1]").as_deref(),
        Some("alice@::1")
    );
    assert!(parse_ssh_target("alice@[::1]:2222").is_none());
    assert_eq!(
        parse_ssh_target("ssh://alice@[::1]:2222").as_deref(),
        Some("ssh://alice@[::1]:2222")
    );

    // Reject conflicting identity_file + AuthorizedKeyFile.
    let other_key = if cfg!(windows) {
        r"C:\Users\tester\.ssh\other_key"
    } else {
        "/home/tester/.ssh/other_key"
    };
    let mut conflict = SshTarget::new("alice@devbox");
    conflict.identity_file = Some(other_key.to_owned());
    conflict.auth = SshAuthMode::AuthorizedKeyFile {
        path: key_path.to_owned(),
    };
    assert_eq!(
        validate_ssh_target(&conflict, cfg!(windows)).unwrap_err(),
        ChannelError::InvalidRequest("conflicting_identity_file")
    );
}

#[test]
fn unsupported_credentials_fail_closed_before_any_side_effect() {
    for kind in [
        UnsupportedAuthKind::Password,
        UnsupportedAuthKind::KeyPassphrase,
        UnsupportedAuthKind::ManagedPrivateKey,
        UnsupportedAuthKind::KeyboardInteractive,
    ] {
        let mut target = SshTarget::new("alice@devbox");
        target.auth = SshAuthMode::Unsupported(kind);
        // Point at a missing binary to prove pre-flight rejects BEFORE any spawn attempt.
        target.program = Some(ProcessProgram {
            command: "/nonexistent/should-never-spawn".to_owned(),
            args: Vec::new(),
            env: None,
        });
        let req = ConnectRequest::direct(
            ChannelTarget::Ssh(target),
            LoopbackTarget::ipv4(4242).unwrap(),
        );
        let err = DaemonChannel::start(req).err().expect("must fail");
        assert_eq!(err, ChannelError::UnsupportedCredential(kind));
        assert_eq!(err.code(), "operation_restricted");
    }
}

#[test]
fn wsl_argv_uses_exec_not_double_dash_and_guards_distro_and_platform() {
    let args = build_wsl_exec_args(&[], "Ubuntu-24.04", &["sh".to_owned(), "-s".to_owned()])
        .expect("valid wsl args");
    assert_eq!(
        args,
        vec!["-d", "Ubuntu-24.04", "--cd", "~", "--exec", "sh", "-s"]
    );
    assert!(build_wsl_exec_args(&[], "--shutdown", &["sh".to_owned()]).is_err());
    assert!(build_wsl_exec_args(&[], " Ubuntu ", &["sh".to_owned()]).is_err());
    assert!(build_wsl_exec_args(&[], "Ubuntu\n", &["sh".to_owned()]).is_err());

    // System WSL on non-Windows fails closed with UnsupportedPlatform.
    assert_eq!(
        validate_wsl_target(&WslTarget::new("Ubuntu-24.04"), false).unwrap_err(),
        ChannelError::UnsupportedPlatform
    );

    let validated = validate_wsl_target(
        &WslTarget {
            distro: "Ubuntu-24.04".to_owned(),
            legacy_bridge: false,
            program: Some(ProcessProgram {
                command: r"C:\Windows\System32\wsl.exe".to_owned(),
                args: Vec::new(),
                env: None,
            }),
        },
        true,
    )
    .expect("valid wsl target");

    let fwd = build_wsl_forward_spec(&validated, LoopbackTarget::ipv4(41234).unwrap())
        .expect("valid wsl forward");
    assert_eq!(
        fwd.args[0..5],
        ["-d", "Ubuntu-24.04", "--cd", "~", "--exec"]
    );
    assert_eq!(fwd.args[5], "sh");
    assert_eq!(fwd.args[6], "-c");
    assert!(fwd.args[7].contains("exec \"$k\" bridge 41234"));
    assert!(fwd.args[7].contains("command -v kettu-remote "));
    let mut legacy = validated.clone();
    legacy.legacy_bridge = true;
    let old = build_wsl_forward_spec(&legacy, LoopbackTarget::ipv4(41234).unwrap()).unwrap();
    assert!(old.args[7].contains("command -v kettu "));
    assert!(!old.args[7].contains("kettu-remote"));
    assert!(old.args[7].contains("exec \"$k\" bridge 41234"));
    assert!(
        fwd.env_overrides
            .iter()
            .any(|(k, v)| k == "WSL_UTF8" && v == "1")
    );

    let setup = build_wsl_setup_spec(&validated).expect("valid wsl setup");
    assert_eq!(
        setup.args,
        vec!["-d", "Ubuntu-24.04", "--cd", "~", "--exec", "sh", "-s"]
    );
}

#[test]
fn setup_script_quoting_parsing_problem_classification_and_sanitization() {
    assert_eq!(quote_posix("simple-value_1.2"), "simple-value_1.2");
    assert_eq!(quote_posix("=zsh-trap"), "'=zsh-trap'");
    assert_eq!(quote_posix("Alice's Box"), "'Alice'\\''s Box'");

    let dev = sample_device(7);
    let script = wsl_setup_script(Some(&dev)).expect("wsl setup script");
    assert!(script.contains("kettu-wsl systemd 1"));
    assert!(script.contains("if host=$(\"$kettu\" ssh-setup "));
    assert!(script.contains("Alice'\\''s Workstation"));
    assert!(
        setup_script(None)
            .expect("no-device setup")
            .contains("'{}'")
    );

    let (pub_key, host_id) = sample_public_key(9);
    let stdout = format!(
        concat!(
            "running 1 test\n",
            "kettu-wsl systemd 1\r\n",
            "kettu-ssh system Linux x86_64\r\n",
            "kettu-ssh version 0.14.2-rc.1\r\n",
            "kettu-ssh host {{\"publicKey\":\"{}\",\"name\":\"Dev Box\",\"platform\":\"linux\",\"version\":\"0.14.2-rc.1\",\"port\":42420}}\r\n",
            "kettu-ssh service 1\r\n"
        ),
        pub_key
    );
    let report = parse_wsl_setup_report(&stdout);
    assert_eq!(report.systemd, Some(true));
    assert_eq!(report.version.as_deref(), Some("0.14.2-rc.1"));
    assert_eq!(report.service, Some(true));
    let host = report.host.expect("parsed host");
    assert_eq!(host.host_id, host_id);
    assert_eq!(host.public_key, pub_key);
    assert_eq!(host.name, "Dev Box");
    assert_eq!(host.port, 42420);

    // Non-canonical X25519 key is rejected.
    let bad_stdout = "kettu-ssh host {\"publicKey\":\"short\",\"name\":\"Bad\",\"platform\":\"linux\",\"version\":\"1.0.0\",\"port\":4242}\n";
    assert!(parse_setup_report(bad_stdout).host.is_none());

    assert_eq!(
        classify_ssh_problem("REMOTE HOST IDENTIFICATION HAS CHANGED!"),
        Some(SshProblem::HostChanged)
    );
    assert_eq!(
        classify_ssh_problem("Host key verification failed."),
        Some(SshProblem::HostUnknown)
    );
    assert_eq!(
        classify_ssh_problem("channel 0: open failed: administratively prohibited"),
        Some(SshProblem::Forwarding)
    );
    assert_eq!(
        classify_ssh_problem("channel 0: open failed: connect failed: Connection refused"),
        Some(SshProblem::Refused)
    );
    assert_eq!(
        classify_ssh_problem("Permission denied (publickey)."),
        Some(SshProblem::Auth)
    );
    assert_eq!(
        classify_ssh_problem("ssh: Could not resolve hostname box: Name or service not known"),
        Some(SshProblem::Unreachable)
    );

    assert_eq!(
        classify_wsl_problem("There is no distribution with the supplied name."),
        Some(WslProblem::NotFound)
    );
    assert_eq!(
        classify_wsl_problem("Please create a default UNIX user account"),
        Some(WslProblem::Uninitialized)
    );
    assert_eq!(
        classify_wsl_problem("kettu bridge: cannot reach 127.0.0.1:42420 (ECONNREFUSED)"),
        Some(WslProblem::Refused)
    );

    let raw_secret = concat!(
        "Permission denied (publickey).\n",
        "password=super-secret-value\n",
        "-----BEGIN OPENSSH PRIVATE KEY-----\n",
        "b3BlbnNzaC1rZXktdjE=\n",
        "-----END OPENSSH PRIVATE KEY-----\n"
    );
    let cleaned = sanitize_channel_detail(raw_secret, 15);
    assert!(cleaned.contains("Permission denied (publickey)."));
    assert!(!cleaned.contains("super-secret-value"));
    assert!(!cleaned.contains("b3BlbnNzaC1rZXktdjE="));
    assert!(cleaned.contains("[REDACTED]"));
    assert!(cleaned.contains("[REDACTED PRIVATE KEY]"));
}

// ---------------------------------------------------------------------------
// Real subprocess behavioral tests
// ---------------------------------------------------------------------------

#[test]
fn ssh_direct_duplex_roundtrip_argv_env_and_eof_order() {
    let dir = tempdir().expect("tempdir");
    let log_path = dir.path().join("argv.json");
    let key_path = if cfg!(windows) {
        r"C:\Users\tester\.ssh\id_ed25519"
    } else {
        "/home/tester/.ssh/id_ed25519"
    };
    let agent_sock = if cfg!(windows) {
        r"\\.\pipe\openssh-ssh-agent"
    } else {
        "/tmp/kettu-test-agent.sock"
    };

    let mut target = SshTarget::new("alice@devbox");
    target.ssh_port = Some(2222);
    target.identity_file = Some(key_path.to_owned());
    target.auth = SshAuthMode::Agent {
        socket_path: Some(agent_sock.to_owned()),
    };
    target.program = Some(helper_program(
        "helper_ssh_duplex_echo",
        &[(ENV_TEST_LOG, log_path.to_string_lossy().into_owned())],
    ));

    let req = ConnectRequest::direct(
        ChannelTarget::Ssh(target),
        LoopbackTarget::ipv4(42421).unwrap(),
    );
    let channel = DaemonChannel::start(req).expect("start direct ssh channel");
    assert_eq!(channel.info().transport, TransportKind::Ssh);
    assert_eq!(channel.info().loopback.port, 42421);
    assert!(channel.bootstrap().is_none());

    let leftover = read_until_ready_channel(&channel, Duration::from_secs(5));

    // Send arbitrary binary bytes (including NUL and invalid UTF-8) across multiple writes.
    let mut payload = Vec::with_capacity(20 * 1024);
    for i in 0..(20 * 1024) {
        payload.push((i % 256) as u8);
    }
    channel.send(&payload[..4096]).expect("send part 1");
    channel.send(&payload[4096..]).expect("send part 2");
    channel.end_send();

    let echoed = read_exact_from_channel(&channel, leftover, payload.len(), Duration::from_secs(5));
    assert_eq!(echoed, payload);

    // EOF must arrive cleanly after all echoed bytes with exit code 0.
    match channel.recv(Duration::from_secs(5)).expect("recv eof") {
        RecvEvent::Eof(summary) => {
            assert_eq!(summary.code, Some(0));
            assert_eq!(summary.problem, None);
        }
        other => panic!("expected Eof, got {other:?}"),
    }

    // Subsequent send must return BrokenPipe.
    assert_eq!(channel.send(b"after-eof"), Err(ChannelError::BrokenPipe));

    // Inspect recorded argv and SSH_AUTH_SOCK from the real child process.
    let recorded: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&log_path).expect("read log")).expect("json");
    let args: Vec<&str> = recorded["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let w_pos = args.iter().position(|a| *a == "-W").expect("-W present");
    assert_eq!(args[w_pos + 1], "127.0.0.1:42421");
    assert!(args.windows(2).any(|w| w == ["-p", "2222"]));
    assert!(args.windows(2).any(|w| w == ["-i", key_path]));
    assert!(args.windows(2).any(|w| w == ["-o", "IdentitiesOnly=yes"]));
    assert_eq!(args[args.len() - 2..], ["--", "alice@devbox"]);
    assert_eq!(recorded["ssh_auth_sock"], agent_sock);
}

#[test]
fn ssh_bootstrap_verifies_daemon_and_opens_loopback_forward() {
    let dir = tempdir().expect("tempdir");
    let log_path = dir.path().join("calls.log");
    let (pub_key, host_id) = sample_public_key(42);
    let device = sample_device(11);

    let mut target = SshTarget::new("dev@remote-box");
    target.program = Some(helper_program(
        "helper_ssh_bootstrap_and_forward",
        &[
            (ENV_TEST_LOG, log_path.to_string_lossy().into_owned()),
            (ENV_TEST_MODE, "ok".to_owned()),
            (ENV_TEST_PORT, "43123".to_owned()),
            (ENV_TEST_PUBKEY, pub_key.clone()),
        ],
    ));

    let req = ConnectRequest::bootstrap(
        ChannelTarget::Ssh(target),
        Some(device),
        Some(pub_key.clone()),
    );
    let channel = DaemonChannel::start(req).expect("bootstrap + connect");
    assert_eq!(channel.info().loopback.port, 43123);
    let bootstrap = channel.bootstrap().expect("bootstrap result");
    assert_eq!(bootstrap.version.as_deref(), Some("0.15.0"));
    assert_eq!(bootstrap.service, Some(true));
    let host = bootstrap.host.as_ref().expect("host info");
    assert_eq!(host.host_id, host_id);
    assert_eq!(host.public_key, pub_key);
    assert_eq!(host.port, 43123);

    let leftover = read_until_ready_channel(&channel, Duration::from_secs(5));
    channel.send(b"noise-frame-bytes").expect("send");
    channel.end_send();
    let echoed = read_exact_from_channel(&channel, leftover, 17, Duration::from_secs(5));
    assert_eq!(echoed, b"noise-frame-bytes");

    let summary = channel.close();
    assert_eq!(summary.code, Some(0));

    let calls = fs::read_to_string(&log_path).expect("calls log");
    let lines: Vec<&str> = calls.lines().collect();
    assert_eq!(lines, vec!["setup", "forward:127.0.0.1:43123"]);
}

#[test]
fn ssh_bootstrap_failures_never_run_second_transport() {
    let (pub_key, _) = sample_public_key(42);
    let (other_key, _) = sample_public_key(99);

    for (mode, expected_key, check) in [
        ("ok", Some(other_key), "mismatch"),
        ("not_running", None, "not_running"),
        ("not_installed", None, "not_installed"),
        ("auth_secret_leak", None, "auth"),
    ] {
        let dir = tempdir().expect("tempdir");
        let log_path = dir.path().join("calls.log");
        let mut target = SshTarget::new("dev@remote-box");
        target.program = Some(helper_program(
            "helper_ssh_bootstrap_and_forward",
            &[
                (ENV_TEST_LOG, log_path.to_string_lossy().into_owned()),
                (ENV_TEST_MODE, mode.to_owned()),
                (ENV_TEST_PORT, "43123".to_owned()),
                (ENV_TEST_PUBKEY, pub_key.clone()),
            ],
        ));
        let req = ConnectRequest::bootstrap(ChannelTarget::Ssh(target), None, expected_key);
        let err = DaemonChannel::start(req)
            .err()
            .expect("bootstrap must fail");

        // After subprocess side effect, surface the exact transport failure.
        match check {
            "mismatch" => assert_eq!(err, ChannelError::HostKeyMismatch),
            "not_running" => {
                assert!(matches!(
                    err,
                    ChannelError::DaemonNotRunning {
                        transport: TransportKind::Ssh,
                        ..
                    }
                ));
                assert_eq!(err.code(), "ssh_not_running");
            }
            "not_installed" => {
                assert!(matches!(
                    err,
                    ChannelError::DaemonNotInstalled {
                        transport: TransportKind::Ssh,
                        ..
                    }
                ));
            }
            "auth" => match err {
                ChannelError::BootstrapFailed {
                    transport: TransportKind::Ssh,
                    code: Some(255),
                    problem: Some(TransportProblem::Ssh(SshProblem::Auth)),
                    detail,
                } => {
                    assert!(detail.contains("Permission denied"));
                    assert!(!detail.contains("CANARY-PASS-991"));
                    assert!(!detail.contains("PRIVATE-KEY-BODY"));
                }
                other => panic!("unexpected auth error: {other:?}"),
            },
            _ => unreachable!(),
        }

        // Verify the forward transport was NEVER invoked after bootstrap failed.
        let calls = fs::read_to_string(&log_path).expect("calls log");
        assert_eq!(calls.lines().collect::<Vec<_>>(), vec!["setup"]);
    }
}

#[test]
fn wsl_bootstrap_bridge_duplex_and_utf16le_error_classification() {
    let dir = tempdir().expect("tempdir");
    let log_path = dir.path().join("wsl-calls.log");
    let (pub_key, host_id) = sample_public_key(55);

    let target = WslTarget {
        distro: "Ubuntu-24.04".to_owned(),
        legacy_bridge: false,
        program: Some(helper_program(
            "helper_wsl_bootstrap_and_bridge",
            &[
                (ENV_TEST_LOG, log_path.to_string_lossy().into_owned()),
                (ENV_TEST_MODE, "ok".to_owned()),
                (ENV_TEST_PORT, "44100".to_owned()),
                (ENV_TEST_PUBKEY, pub_key.clone()),
            ],
        )),
    };

    let req = ConnectRequest::bootstrap(ChannelTarget::Wsl(target), None, Some(pub_key));
    let channel = DaemonChannel::start(req).expect("wsl bootstrap + bridge");
    assert_eq!(channel.info().transport, TransportKind::Wsl);
    assert_eq!(channel.info().loopback.port, 44100);
    let bootstrap = channel.bootstrap().expect("wsl bootstrap");
    assert_eq!(bootstrap.systemd, Some(true));
    assert_eq!(bootstrap.host.as_ref().unwrap().host_id, host_id);

    let leftover = read_until_ready_channel(&channel, Duration::from_secs(5));
    channel.send(b"wsl-bridge-ping").expect("send");
    channel.end_send();
    let echoed = read_exact_from_channel(&channel, leftover, 15, Duration::from_secs(5));
    assert_eq!(echoed, b"wsl-bridge-ping");
    let _ = channel.close();

    let calls = fs::read_to_string(&log_path).expect("wsl calls");
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        vec!["wsl-setup:Ubuntu-24.04:UTF8=1", "wsl-bridge:44100"]
    );

    // UTF-16LE stderr failure classification without running a second transport.
    let err_log = dir.path().join("wsl-err.log");
    let missing_target = WslTarget {
        distro: "GhostDistro".to_owned(),
        legacy_bridge: false,
        program: Some(helper_program(
            "helper_wsl_bootstrap_and_bridge",
            &[
                (ENV_TEST_LOG, err_log.to_string_lossy().into_owned()),
                (ENV_TEST_MODE, "utf16_not_found".to_owned()),
            ],
        )),
    };
    let err = DaemonChannel::start(ConnectRequest::bootstrap(
        ChannelTarget::Wsl(missing_target),
        None,
        None,
    ))
    .err()
    .expect("must fail");
    match err {
        ChannelError::BootstrapFailed {
            transport: TransportKind::Wsl,
            problem: Some(TransportProblem::Wsl(WslProblem::NotFound)),
            detail,
            ..
        } => {
            assert!(detail.contains("no distribution with the supplied name"));
        }
        other => panic!("expected WSL NotFound, got {other:?}"),
    }
    let err_calls = fs::read_to_string(&err_log).expect("err calls");
    assert_eq!(
        err_calls.lines().collect::<Vec<_>>(),
        vec!["wsl-setup:GhostDistro:UTF8=1"]
    );
}

#[test]
fn early_duplex_error_delivers_trailing_stdout_before_sanitized_eof() {
    let mut target = SshTarget::new("alice@devbox");
    target.program = Some(helper_program("helper_early_error_with_stdout", &[]));
    let channel = DaemonChannel::start(ConnectRequest::direct(
        ChannelTarget::Ssh(target),
        LoopbackTarget::ipv4(42422).unwrap(),
    ))
    .expect("spawn");

    let leftover = read_until_ready_channel(&channel, Duration::from_secs(5));
    let tail = read_exact_from_channel(&channel, leftover, 14, Duration::from_secs(5));
    assert_eq!(tail, b"TRAILING-BYTES");

    match channel.recv(Duration::from_secs(5)).expect("recv eof") {
        RecvEvent::Eof(summary) => {
            assert_eq!(summary.code, Some(255));
            assert_eq!(
                summary.problem,
                Some(TransportProblem::Ssh(SshProblem::Refused))
            );
            assert!(summary.detail.contains("open failed"));
            assert!(!summary.detail.contains("SECRET-CANARY-777"));
        }
        other => panic!("expected Eof, got {other:?}"),
    }
    assert!(!channel.stderr_tail().contains("SECRET-CANARY-777"));
}

#[test]
fn bounded_read_and_write_backpressure_and_timeout() {
    // Bounded read: helper streams 96 KiB while buffer cap is 16 KiB; all bytes arrive intact.
    let mut read_target = SshTarget::new("alice@devbox");
    read_target.program = Some(helper_program("helper_stream_96k", &[]));
    let mut read_req = ConnectRequest::direct(
        ChannelTarget::Ssh(read_target),
        LoopbackTarget::ipv4(42423).unwrap(),
    );
    read_req.config.max_read_buffer_bytes = 16 * 1024;
    let channel = DaemonChannel::start(read_req).expect("spawn reader");
    let mut received = read_until_ready_channel(&channel, Duration::from_secs(5));
    // Pause briefly to exercise stdout reader blocking on full buffer before draining.
    thread::sleep(Duration::from_millis(60));
    received = read_exact_from_channel(&channel, received, 96 * 1024, Duration::from_secs(5));
    assert_eq!(received.len(), 96 * 1024);
    assert!(received.iter().all(|&b| b == 0x5a));
    let _ = channel.close();

    // Bounded write: helper never reads stdin; writes eventually time out cleanly.
    let mut write_target = SshTarget::new("alice@devbox");
    write_target.program = Some(helper_program("helper_sleep_no_read", &[]));
    let mut write_req = ConnectRequest::direct(
        ChannelTarget::Ssh(write_target),
        LoopbackTarget::ipv4(42424).unwrap(),
    );
    write_req.config.max_write_buffer_bytes = 16 * 1024;
    write_req.config.write_timeout = Duration::from_millis(120);
    let stalled = DaemonChannel::start(write_req).expect("spawn stalled");
    let _ = read_until_ready_channel(&stalled, Duration::from_secs(5));

    let block = vec![0x41u8; 16 * 1024];
    let mut timed_out = false;
    // Fill both OS pipe buffer and in-memory write queue until backpressure triggers timeout.
    for _ in 0..64 {
        match stalled.send_with_timeout(&block, Duration::from_millis(80)) {
            Ok(()) => {}
            Err(ChannelError::TimedOut { stage: "write", .. }) => {
                timed_out = true;
                break;
            }
            Err(other) => panic!("unexpected write error: {other:?}"),
        }
    }
    assert!(timed_out, "expected bounded write backpressure timeout");
    let _ = stalled.close();
}

#[test]
fn cancellation_and_bootstrap_timeout_wake_immediately_and_reap() {
    // 1. Pre-cancelled token never spawns a subprocess.
    let dir = tempdir().expect("tempdir");
    let marker = dir.path().join("should-not-exist.log");
    let pre = CancelToken::new();
    pre.cancel();
    let mut pre_target = SshTarget::new("alice@devbox");
    pre_target.program = Some(helper_program(
        "helper_ssh_duplex_echo",
        &[(ENV_TEST_LOG, marker.to_string_lossy().into_owned())],
    ));
    let mut pre_req = ConnectRequest::direct(
        ChannelTarget::Ssh(pre_target),
        LoopbackTarget::ipv4(42425).unwrap(),
    );
    pre_req.cancel = Some(pre);
    assert_eq!(
        DaemonChannel::start(pre_req).err(),
        Some(ChannelError::Cancelled)
    );
    assert!(!marker.exists());

    // 2. Mid-bootstrap cancellation wakes promptly without waiting 30s.
    let cancel = CancelToken::new();
    let cancel_trigger = cancel.clone();
    let mut slow_target = SshTarget::new("alice@devbox");
    slow_target.program = Some(helper_program("helper_sleep_no_read", &[]));
    let mut slow_req = ConnectRequest::bootstrap(ChannelTarget::Ssh(slow_target), None, None);
    slow_req.config.bootstrap_timeout = Duration::from_secs(30);
    slow_req.cancel = Some(cancel);

    let trigger_handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        cancel_trigger.cancel();
    });
    let started = Instant::now();
    let err = DaemonChannel::start(slow_req).err().expect("must cancel");
    trigger_handle.join().unwrap();
    assert_eq!(err, ChannelError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(4));

    // 3. Bootstrap timeout fires promptly and reaps child.
    let mut timeout_target = SshTarget::new("alice@devbox");
    timeout_target.program = Some(helper_program("helper_sleep_no_read", &[]));
    let mut timeout_req = ConnectRequest::bootstrap(ChannelTarget::Ssh(timeout_target), None, None);
    timeout_req.config.bootstrap_timeout = Duration::from_millis(150);
    let started = Instant::now();
    let err = DaemonChannel::start(timeout_req)
        .err()
        .expect("must time out");
    assert!(matches!(
        err,
        ChannelError::TimedOut {
            stage: "bootstrap",
            ..
        }
    ));
    assert!(started.elapsed() < Duration::from_secs(4));

    // 4. Live duplex cancel wakes blocked recv immediately.
    let mut live_target = SshTarget::new("alice@devbox");
    live_target.program = Some(helper_program("helper_sleep_no_read", &[]));
    let live = Arc::new(
        DaemonChannel::start(ConnectRequest::direct(
            ChannelTarget::Ssh(live_target),
            LoopbackTarget::ipv4(42426).unwrap(),
        ))
        .expect("spawn live"),
    );
    let _ = read_until_ready_channel(&live, Duration::from_secs(5));
    let killer = Arc::clone(&live);
    let kill_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        killer.cancel();
    });
    let recv_start = Instant::now();
    assert_eq!(
        live.recv(Duration::from_secs(30)),
        Err(ChannelError::Cancelled)
    );
    kill_thread.join().unwrap();
    assert!(recv_start.elapsed() < Duration::from_secs(4));
}

#[test]
fn generation_isolation_supersedes_and_fences_stale_operations() {
    let manager = Arc::new(ChannelManager::new());

    let mut t1 = SshTarget::new("alice@box1");
    t1.program = Some(helper_program("helper_ssh_duplex_echo", &[]));
    let info1 = manager
        .start(ConnectRequest::direct(
            ChannelTarget::Ssh(t1),
            LoopbackTarget::ipv4(42430).unwrap(),
        ))
        .expect("start gen 1");
    assert_eq!(info1.generation, 1);
    let _ = read_until_ready_manager(&manager, 1, Duration::from_secs(5));

    // Unsupported credential pre-flight must NOT disturb active gen 1!
    let mut unsupported = SshTarget::new("alice@box-pw");
    unsupported.auth = SshAuthMode::Unsupported(UnsupportedAuthKind::Password);
    let preflight_err = manager
        .start(ConnectRequest::direct(
            ChannelTarget::Ssh(unsupported),
            LoopbackTarget::ipv4(42431).unwrap(),
        ))
        .unwrap_err();
    assert_eq!(
        preflight_err,
        ChannelError::UnsupportedCredential(UnsupportedAuthKind::Password)
    );
    assert_eq!(manager.active_generation(), 1);
    manager.send(1, b"still-alive").expect("gen 1 still usable");

    // Starting gen 2 closes & reaps gen 1 and invalidates generation 1.
    let mut t2 = SshTarget::new("alice@box2");
    t2.program = Some(helper_program("helper_ssh_duplex_echo", &[]));
    let info2 = manager
        .start(ConnectRequest::direct(
            ChannelTarget::Ssh(t2),
            LoopbackTarget::ipv4(42432).unwrap(),
        ))
        .expect("start gen 2");
    assert_eq!(info2.generation, 2);
    assert!(wait_until_dead(info1.pid, Duration::from_secs(4)));

    assert_eq!(
        manager.send(1, b"stale"),
        Err(ChannelError::StaleGeneration {
            active: 2,
            requested: 1
        })
    );
    assert_eq!(
        manager.recv(1, Duration::from_millis(50)),
        Err(ChannelError::StaleGeneration {
            active: 2,
            requested: 1
        })
    );
    assert_eq!(
        manager.close(1),
        Err(ChannelError::StaleGeneration {
            active: 2,
            requested: 1
        })
    );

    // Gen 2 remains healthy and unaffected by stale gen 1 close/send.
    let leftover2 = read_until_ready_manager(&manager, 2, Duration::from_secs(5));
    manager.send(2, b"gen2-ok").expect("send gen 2");
    manager.end_send(2).expect("end send gen 2");
    let mut buf2 = leftover2;
    let deadline = Instant::now() + Duration::from_secs(5);
    while buf2.len() < 7 && Instant::now() < deadline {
        if let RecvEvent::Data(chunk) = manager.recv(2, Duration::from_secs(1)).unwrap() {
            buf2.extend_from_slice(&chunk);
        }
    }
    assert_eq!(buf2, b"gen2-ok");

    // Concurrent superseding: Thread A starts slow gen 3 bootstrap while Thread B starts gen 4.
    let m_a = Arc::clone(&manager);
    let slow_thread = thread::spawn(move || {
        let mut slow = SshTarget::new("alice@slow");
        slow.program = Some(helper_program("helper_sleep_no_read", &[]));
        let mut req = ConnectRequest::bootstrap(ChannelTarget::Ssh(slow), None, None);
        req.config.bootstrap_timeout = Duration::from_secs(30);
        m_a.start(req)
    });
    let wait_gen3 = Instant::now() + Duration::from_secs(2);
    while manager.active_generation() < 3 && Instant::now() < wait_gen3 {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(manager.active_generation(), 3);

    let mut fast = SshTarget::new("alice@fast");
    fast.program = Some(helper_program("helper_ssh_duplex_echo", &[]));
    let info4 = manager
        .start(ConnectRequest::direct(
            ChannelTarget::Ssh(fast),
            LoopbackTarget::ipv4(42433).unwrap(),
        ))
        .expect("start gen 4");
    assert_eq!(info4.generation, 4);

    let slow_res = slow_thread.join().unwrap();
    assert_eq!(
        slow_res,
        Err(ChannelError::StaleGeneration {
            active: 4,
            requested: 3,
        })
    );
    assert_eq!(manager.active_generation(), 4);

    let _ = manager.close(4).expect("close gen 4");
    assert!(wait_until_dead(info4.pid, Duration::from_secs(4)));
}

#[test]
fn drop_reaps_child_and_grandchild_process_tree() {
    let dir = tempdir().expect("tempdir");
    let pid_file = dir.path().join("grandchild.pid");
    let mut target = SshTarget::new("alice@tree");
    target.program = Some(helper_program(
        "helper_spawn_grandchild",
        &[(ENV_TEST_PID_FILE, pid_file.to_string_lossy().into_owned())],
    ));

    let channel = DaemonChannel::start(ConnectRequest::direct(
        ChannelTarget::Ssh(target),
        LoopbackTarget::ipv4(42440).unwrap(),
    ))
    .expect("spawn tree helper");
    let child_pid = channel.info().pid;
    let _ = read_until_ready_channel(&channel, Duration::from_secs(5));

    let grandchild_pid: u32 = fs::read_to_string(&pid_file)
        .expect("grandchild pid file")
        .trim()
        .parse()
        .expect("valid grandchild pid");
    assert!(is_process_alive(child_pid));
    assert!(is_process_alive(grandchild_pid));

    // Drop without calling close() explicitly: both child and grandchild must be terminated & reaped.
    drop(channel);
    assert!(
        wait_until_dead(child_pid, Duration::from_secs(4)),
        "child process {child_pid} survived Drop"
    );
    assert!(
        wait_until_dead(grandchild_pid, Duration::from_secs(4)),
        "grandchild process {grandchild_pid} survived Drop"
    );
}

#[test]
fn missing_executable_returns_sanitized_enoent_without_leaking_path() {
    let secret_path = "/definitely/secret-token-dir/missing-ssh-binary-9921";
    let mut target = SshTarget::new("alice@devbox");
    target.program = Some(ProcessProgram {
        command: secret_path.to_owned(),
        args: Vec::new(),
        env: None,
    });
    let err = DaemonChannel::start(ConnectRequest::direct(
        ChannelTarget::Ssh(target),
        LoopbackTarget::ipv4(42450).unwrap(),
    ))
    .err()
    .expect("must fail ENOENT");

    assert_eq!(err.code(), "ssh_missing");
    match err {
        ChannelError::ExecutableMissing {
            transport: TransportKind::Ssh,
            detail,
        } => {
            assert!(detail.starts_with("ENOENT:"));
            assert!(!detail.contains("secret-token-dir"));
        }
        other => panic!("expected ExecutableMissing, got {other:?}"),
    }
}

#[test]
fn cancel_current_during_inflight_start_and_superseded_grace_wakes_immediately() {
    let manager = Arc::new(ChannelManager::new());

    // 1. cancel_current() during an in-flight bootstrap returns Cancelled (never StaleGeneration
    // with active == requested) and wakes well before bootstrap_timeout.
    let m1 = Arc::clone(&manager);
    let started = Instant::now();
    let boot_thread = thread::spawn(move || {
        let mut slow = SshTarget::new("alice@slow-boot");
        slow.program = Some(helper_program("helper_sleep_no_read", &[]));
        let mut req = ConnectRequest::bootstrap(ChannelTarget::Ssh(slow), None, None);
        req.config.bootstrap_timeout = Duration::from_secs(30);
        m1.start(req)
    });
    let wait_gen1 = Instant::now() + Duration::from_secs(2);
    while manager.active_generation() < 1 && Instant::now() < wait_gen1 {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(manager.active_generation(), 1);
    thread::sleep(Duration::from_millis(60));
    manager.cancel_current();
    assert_eq!(boot_thread.join().unwrap(), Err(ChannelError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(4));

    // 2. cancel_current() interrupts a superseding start() that is waiting on a hanging
    // predecessor's close_grace without waiting out the full grace window.
    let mut hanging = SshTarget::new("alice@hanging");
    hanging.program = Some(helper_program("helper_sleep_no_read", &[]));
    let mut req2 = ConnectRequest::direct(
        ChannelTarget::Ssh(hanging),
        LoopbackTarget::ipv4(42451).unwrap(),
    );
    req2.config.close_grace = Duration::from_secs(10);
    let info2 = manager.start(req2).expect("start hanging gen 2");
    let _ = read_until_ready_manager(&manager, info2.generation, Duration::from_secs(5));

    let m2 = Arc::clone(&manager);
    let supersede_started = Instant::now();
    let supersede_thread = thread::spawn(move || {
        let mut next = SshTarget::new("alice@next");
        next.program = Some(helper_program("helper_ssh_duplex_echo", &[]));
        m2.start(ConnectRequest::direct(
            ChannelTarget::Ssh(next),
            LoopbackTarget::ipv4(42452).unwrap(),
        ))
    });
    let wait_gen3 = Instant::now() + Duration::from_secs(2);
    while manager.active_generation() < 3 && Instant::now() < wait_gen3 {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(manager.active_generation(), 3);
    thread::sleep(Duration::from_millis(60));
    manager.cancel_current();
    assert_eq!(
        supersede_thread.join().unwrap(),
        Err(ChannelError::Cancelled)
    );
    assert!(supersede_started.elapsed() < Duration::from_secs(4));
    assert!(wait_until_dead(info2.pid, Duration::from_secs(4)));
}

// ---------------------------------------------------------------------------
// Ignored subprocess helpers invoked via `std::env::current_exe()`
// ---------------------------------------------------------------------------

#[test]
#[ignore]
fn helper_ssh_duplex_echo() {
    let args = helper_forwarded_args();
    if let Ok(log_path) = std::env::var(ENV_TEST_LOG) {
        let record = json!({
            "args": args,
            "ssh_auth_sock": std::env::var("SSH_AUTH_SOCK").ok(),
        });
        let _ = fs::write(log_path, record.to_string());
    }
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(b"\n");
    let _ = stdout.write_all(DUPLEX_READY_MARKER);
    let _ = stdout.flush();

    let mut stdin = io::stdin().lock();
    let mut buf = [0u8; 4096];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if stdout.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = stdout.flush();
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_ssh_bootstrap_and_forward() {
    let args = helper_forwarded_args();
    let mode = std::env::var(ENV_TEST_MODE).unwrap_or_else(|_| "ok".to_owned());
    let port: u16 = std::env::var(ENV_TEST_PORT)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(43123);
    let pub_key = std::env::var(ENV_TEST_PUBKEY).unwrap_or_default();

    let append_log = |line: &str| {
        if let Ok(path) = std::env::var(ENV_TEST_LOG)
            && let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    };

    if let Some(w_idx) = args.iter().position(|a| a == "-W") {
        let target = args.get(w_idx + 1).cloned().unwrap_or_default();
        append_log(&format!("forward:{target}"));
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(b"\n");
        let _ = stdout.write_all(DUPLEX_READY_MARKER);
        let _ = stdout.flush();

        let mut stdin = io::stdin().lock();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let _ = stdout.write_all(&buf[..n]);
                    let _ = stdout.flush();
                }
                Err(_) => break,
            }
        }
        std::process::exit(0);
    }

    append_log("setup");
    let mut script = String::new();
    let _ = io::stdin().read_to_string(&mut script);

    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    match mode.as_str() {
        "ok" => {
            let _ = writeln!(stdout);
            let _ = writeln!(stdout, "kettu-ssh system Linux x86_64");
            let _ = writeln!(stdout, "kettu-ssh version 0.15.0");
            let host_json = json!({
                "publicKey": pub_key,
                "name": "Remote Box",
                "platform": "linux",
                "version": "0.15.0",
                "port": port,
                "service": true,
            });
            let _ = writeln!(stdout, "kettu-ssh host {host_json}");
            let _ = stdout.flush();
            std::process::exit(0);
        }
        "not_running" => {
            let _ = writeln!(stdout);
            let _ = writeln!(stdout, "kettu-ssh system Linux x86_64");
            let _ = writeln!(stdout, "kettu-ssh version 0.15.0");
            let _ = writeln!(stdout, "kettu-ssh exit 3");
            let _ = stdout.flush();
            let _ = writeln!(stderr, "kettu daemon is not running");
            let _ = stderr.flush();
            std::process::exit(0);
        }
        "not_installed" => {
            let _ = writeln!(stdout);
            let _ = writeln!(stdout, "kettu-ssh system Linux x86_64");
            let _ = stdout.flush();
            std::process::exit(0);
        }
        "auth_secret_leak" => {
            let _ = writeln!(
                stderr,
                "Permission denied (publickey).\npassword=CANARY-PASS-991\n-----BEGIN OPENSSH PRIVATE KEY-----\nPRIVATE-KEY-BODY\n-----END OPENSSH PRIVATE KEY-----"
            );
            let _ = stderr.flush();
            std::process::exit(255);
        }
        _ => std::process::exit(1),
    }
}

#[test]
#[ignore]
fn helper_wsl_bootstrap_and_bridge() {
    let args = helper_forwarded_args();
    let mode = std::env::var(ENV_TEST_MODE).unwrap_or_else(|_| "ok".to_owned());
    let port: u16 = std::env::var(ENV_TEST_PORT)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(44100);
    let pub_key = std::env::var(ENV_TEST_PUBKEY).unwrap_or_default();

    let append_log = |line: &str| {
        if let Ok(path) = std::env::var(ENV_TEST_LOG)
            && let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    };

    let distro = args
        .iter()
        .position(|a| a == "-d")
        .and_then(|idx| args.get(idx + 1))
        .cloned()
        .unwrap_or_default();
    let utf8 = std::env::var("WSL_UTF8").unwrap_or_default();

    if args.iter().any(|a| a.contains("bridge ")) {
        let bridge_arg = args.last().cloned().unwrap_or_default();
        let bridge_port = bridge_arg
            .split("bridge ")
            .nth(1)
            .unwrap_or("")
            .trim()
            .to_owned();
        append_log(&format!("wsl-bridge:{bridge_port}"));

        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(b"\n");
        let _ = stdout.write_all(DUPLEX_READY_MARKER);
        let _ = stdout.flush();

        let mut stdin = io::stdin().lock();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let _ = stdout.write_all(&buf[..n]);
                    let _ = stdout.flush();
                }
                Err(_) => break,
            }
        }
        std::process::exit(0);
    }

    append_log(&format!("wsl-setup:{distro}:UTF8={utf8}"));
    let mut script = String::new();
    let _ = io::stdin().read_to_string(&mut script);

    if mode == "utf16_not_found" {
        let msg = "There is no distribution with the supplied name.\r\n";
        let mut raw = vec![0xffu8, 0xfe];
        for unit in msg.encode_utf16() {
            raw.extend_from_slice(&unit.to_le_bytes());
        }
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(&raw);
        let _ = stderr.flush();
        std::process::exit(1);
    }

    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout);
    let _ = writeln!(stdout, "kettu-wsl systemd 1");
    let _ = writeln!(stdout, "kettu-ssh system Linux x86_64");
    let _ = writeln!(stdout, "kettu-ssh version 0.15.0");
    let host_json = json!({
        "publicKey": pub_key,
        "name": "WSL Ubuntu",
        "platform": "linux",
        "version": "0.15.0",
        "port": port,
        "service": true,
    });
    let _ = writeln!(stdout, "kettu-ssh host {host_json}");
    let _ = stdout.flush();
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_early_error_with_stdout() {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(b"\n");
    let _ = stdout.write_all(DUPLEX_READY_MARKER);
    let _ = stdout.write_all(b"TRAILING-BYTES");
    let _ = stdout.flush();

    let mut stderr = io::stderr().lock();
    let _ = writeln!(
        stderr,
        "channel 0: open failed: connect failed: Connection refused\nsecret=SECRET-CANARY-777"
    );
    let _ = stderr.flush();
    std::process::exit(255);
}

#[test]
#[ignore]
fn helper_stream_96k() {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(b"\n");
    let _ = stdout.write_all(DUPLEX_READY_MARKER);
    let chunk = [0x5au8; 8 * 1024];
    for _ in 0..12 {
        let _ = stdout.write_all(&chunk);
    }
    let _ = stdout.flush();
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_sleep_no_read() {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(b"\n");
    let _ = stdout.write_all(DUPLEX_READY_MARKER);
    let _ = stdout.flush();
    thread::sleep(Duration::from_secs(30));
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_spawn_grandchild() {
    let exe = std::env::current_exe().expect("current exe");
    let mut cmd = Command::new(&exe);
    cmd.args([
        "--exact",
        "desktop::ssh::channel::tests::helper_grandchild_sleeper",
        "--ignored",
        "--nocapture",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::inherit())
    .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }

    let mut grandchild = cmd.spawn().expect("spawn grandchild");
    if let Ok(pid_file) = std::env::var(ENV_TEST_PID_FILE) {
        let _ = fs::write(pid_file, grandchild.id().to_string());
    }

    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(b"\n");
    let _ = stdout.write_all(DUPLEX_READY_MARKER);
    let _ = stdout.flush();

    let _ = grandchild.wait();
    std::process::exit(0);
}

#[test]
#[ignore]
fn helper_grandchild_sleeper() {
    thread::sleep(Duration::from_secs(30));
}
