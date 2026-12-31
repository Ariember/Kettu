use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

const TOKEN: &str = "private-loopback-test-key";

fn cli(args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kettu-mcp-bridge"));
    cmd.arg("agents")
        .args(args)
        .env("KETTU_MCP_URL", "http://example.invalid:8000")
        .env("KETTU_MCP_TOKEN", "session-only-credential");
    cmd
}

fn exchange(args: &[&str], expected: Value, body: Value) -> Output {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let root = std::env::temp_dir().join(format!("kettu agents {} {port}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let file = root.join("mcp-bridge.txt");
    fs::write(
        &file,
        format!("kettu-mcp-bridge 1\nurl=http://127.0.0.1:{port}\nkey={TOKEN}\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let peer = thread::spawn(move || {
        let start = Instant::now();
        let mut peer = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && start.elapsed() < Duration::from_secs(5) =>
                {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("connection failed: {e}"),
            }
        };
        peer.set_nonblocking(false).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut stream = BufReader::new(&peer);
        let lines = stream
            .by_ref()
            .lines()
            .map(Result::unwrap)
            .take_while(|s| !s.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(lines[0], "POST /cli/agents HTTP/1.1");
        assert!(lines.contains(&format!("Host: 127.0.0.1:{port}")));
        assert!(lines.contains(&format!("Authorization: Bearer {TOKEN}")));
        assert!(lines.contains(&"Content-Type: application/json".to_string()));
        let n = lines
            .iter()
            .find_map(|h| h.strip_prefix("Content-Length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!(n <= 1024);
        let mut data = vec![0; n];
        stream.read_exact(&mut data).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&data).unwrap(), expected);
        let reply = body.to_string();
        write!(peer, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
    });
    let output = cli(args).arg("--data").arg(&root).output().unwrap();
    fs::remove_file(&file).unwrap();
    fs::remove_dir(&root).unwrap();
    peer.join().unwrap();
    assert!(!String::from_utf8_lossy(&output.stdout).contains(TOKEN));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(TOKEN));
    output
}

#[test]
fn native_cli_status_and_filtered_local_list() {
    let output = exchange(
        &["status", "--json"],
        json!({"action":"status"}),
        json!({"ok":true,"data":{"enabled":false}}),
    );
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"enabled":false})
    );
    let data = json!({"hostId":null,"hostName":null,"roles":[{"id":"test","name":"Reviewer"}],
        "agents":[{"id":"codex","name":"Codex","harness":"codex","status":"unchecked",
        "modes":[{"id":"workspace-write","name":"Workspace","look":"edits"}],
        "models":[{"id":"test-model","name":"Test","efforts":["low","high"]}],"efforts":null}]});
    let args = ["list", "--host=local", "--agent", "codex"];
    let expected = json!({"action":"list","host":"local","agent":"codex"});
    let response = json!({"ok":true,"data":data});
    let output = exchange(&args, expected.clone(), response.clone());
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("modes: workspace-write"));
    assert!(text.contains("models: test-model [low/high]"));
    let output = exchange(
        &["--json", "list", "--host", "local", "--agent=codex"],
        expected,
        response,
    );
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        data
    );
}

#[test]
fn native_cli_rejects_unsupported_commands_and_options_before_connecting() {
    for args in [
        vec!["run"],
        vec!["list", "--host", "elsewhere"],
        vec!["status", "--agent", "codex"],
        vec!["list", "--json", "--json"],
        vec!["list", "--agent", "a", "--agent", "b"],
        vec!["list", "--data"],
        vec!["list", "--agent", &"a".repeat(1024)],
    ] {
        let output = cli(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
}

#[test]
fn native_cli_does_not_echo_untrusted_errors_or_private_fields() {
    for response in [
        json!({"ok":false,"error":{"message":TOKEN}}),
        json!({"ok":true,"data":{"agents":[],"roles":[],"private": "field"}}),
        json!({"ok":true,"data":{"agents":[],"roles":[{"id":"admin","description":TOKEN}]}}),
    ] {
        let output = exchange(&["list", "--json"], json!({"action":"list"}), response);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
    }
}
