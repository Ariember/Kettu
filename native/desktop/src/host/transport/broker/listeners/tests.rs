use super::*;
use std::{fs, net::TcpStream as Client};

fn open(port: u16, header: &str, body: &str) -> Client {
    let mut client = Client::connect((LOOPBACK, port)).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let request = format!(
        "POST /cli/agents HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{header}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client.write_all(request.as_bytes()).unwrap();
    client
}

fn response(mut client: Client) -> String {
    let mut response = String::new();
    client.read_to_string(&mut response).unwrap();
    response
}

fn listeners(path: &Path) -> Listeners {
    let mut listeners = None;
    Listeners::reconcile(
        &mut listeners,
        path,
        Loopback {
            cli: true,
            external: true,
            http: Some(0),
        },
        false,
    )
    .unwrap();
    listeners.unwrap()
}

#[test]
fn status_and_rejected_requests_never_consume_an_invitation() {
    let temp = tempfile::tempdir().unwrap();
    let listeners = listeners(temp.path());
    let port = listeners.ports.port;
    let header = format!("Authorization: Bearer {}\r\n", listeners.ports.key);
    let body = r#"{"action":"status"}"#;
    let reply = response(open(port, &header, body));
    let data: Value = serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(data, json!({"ok":true,"data":{"enabled":true}}));
    for (bad, code) in [
        (String::new(), "401"),
        (
            format!("{header}Origin: https://example.invalid\r\n"),
            "403",
        ),
        (format!("{header}{header}"), "400"),
        (format!("{header}Host: localhost\r\n"), "400"),
        (format!("{header}Transfer-Encoding: chunked\r\n"), "400"),
    ] {
        assert!(response(open(port, &bad, body)).starts_with(&format!("HTTP/1.1 {code}")));
    }
    assert!(listeners.pending.is_empty());
    let file = temp.path().join("mcp-bridge.txt");
    assert!(file.exists());
    drop(listeners);
    assert!(!file.exists());
    assert!(Client::connect((LOOPBACK, port)).is_err());
}

fn assert_cli_relay(listeners: &mut Listeners, header: &str, body: &str) {
    let client = open(listeners.ports.port, header, body);
    let invite = smol::block_on(timeout(Duration::from_secs(3), async {
        listeners.next().await.map_err(io::Error::other)
    }))
    .unwrap();
    assert!(!invite.external);
    assert!(listeners.busy());
    let mut wrong = Client::connect((LOOPBACK, invite.port)).unwrap();
    wrong
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    wrong.write_all(&[0; 43]).unwrap();
    let mut buffer = [0; 256];
    assert_eq!(wrong.read(&mut buffer).unwrap(), 0);
    let mut worker = Client::connect((LOOPBACK, invite.port)).unwrap();
    worker
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    worker.write_all(invite.nonce.as_bytes()).unwrap();
    let mut received = Vec::new();
    while !received.ends_with(body.as_bytes()) {
        let n = worker.read(&mut buffer).unwrap();
        assert!(n > 0 && received.len() < 1024);
        received.extend_from_slice(&buffer[..n]);
    }
    assert!(received.starts_with(b"POST /cli/agents "));
    assert_eq!(
        String::from_utf8(received).unwrap().matches(body).count(),
        1
    );
    worker
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
        .unwrap();
    worker.shutdown(Shutdown::Write).unwrap();
    assert!(response(client).ends_with("\r\n\r\nok"));
}

#[test]
fn external_account_worker_handles_cli_until_the_native_host_resumes() {
    let temp = tempfile::tempdir().unwrap();
    let mut listeners = None;
    Listeners::reconcile(
        &mut listeners,
        temp.path(),
        Loopback {
            cli: true,
            external: false,
            http: None,
        },
        true,
    )
    .unwrap();
    let mut listeners = listeners.unwrap();
    let port = listeners.ports.port;
    let header = format!("Authorization: Bearer {}\r\n", listeners.ports.key);
    let body = r#"{"action":"status"}"#;
    listeners.set_hot(true);
    assert!(response(open(port, "", body)).starts_with("HTTP/1.1 401"));
    assert_cli_relay(&mut listeners, &header, body);
    listeners.set_hot(false);
    assert!(response(open(port, &header, body)).contains(r#""enabled":true"#));
    assert!(listeners.pending.is_empty());
}

#[test]
fn only_the_invited_worker_gets_the_request_and_the_body_once() {
    let temp = tempfile::tempdir().unwrap();
    let mut listeners = listeners(temp.path());
    let header = format!("Authorization: Bearer {}\r\n", listeners.ports.key);
    let body = r#"{"action":"list"}"#;
    assert_cli_relay(&mut listeners, &header, body);
    fs::write(
        temp.path().join("mcp-bridge.txt"),
        b"owned by another service",
    )
    .unwrap();
    drop(listeners);
    assert_eq!(
        fs::read(temp.path().join("mcp-bridge.txt")).unwrap(),
        b"owned by another service"
    );
}

#[test]
fn rotated_mcp_credentials_and_terminal_keys_have_disjoint_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let listeners = listeners(temp.path());
    let port = listeners.ports.external.as_ref().unwrap().port;
    let original = secrets::external_token(temp.path()).unwrap().unwrap();
    fs::write(
        temp.path().join("external-mcp-token"),
        format!("kettu_mcp_{}", secrets::random().unwrap()),
    )
    .unwrap();
    for old in [original, listeners.ports.key.clone()] {
        let mut client = Client::connect((LOOPBACK, port)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            client,
            "GET /mcp HTTP/1.1\r\nHost: localhost:{port}\r\nAuthorization: Bearer {old}\r\n\r\n"
        )
        .unwrap();
        assert!(response(client).starts_with("HTTP/1.1 401"));
    }
    assert!(listeners.pending.is_empty());
}

#[test]
fn marketplace_updates_the_bound_listener_and_revokes_previous_authentication() {
    use super::super::{
        integration::ask,
        tests::{cold, finish},
    };
    let temp = tempfile::tempdir().unwrap();
    let path = resolve_profile(Some(temp.path()), false).unwrap();
    let connection = cold(temp.path());
    let status = ask(
        &connection,
        "market",
        3,
        json!({"action":"updateExternalMcp",
        "enabled":true,"httpEnabled":true,"port":0}),
        false,
    )
    .unwrap();
    assert_eq!(status["external"]["enabled"], true);
    assert!(
        status["external"]["httpPort"]
            .as_u64()
            .is_some_and(|n| n > 0)
    );
    let previous = secrets::external_token(&path).unwrap().unwrap();
    let reply = ask(
        &connection,
        "market",
        4,
        json!({"action":"rotateExternalToken"}),
        false,
    )
    .unwrap();
    let next = secrets::external_token(&path).unwrap().unwrap();
    assert!(!secrets::matches(previous.as_bytes(), &next));
    assert!(!reply.to_string().contains(&previous) && !reply.to_string().contains(&next));
    let disabled = ask(
        &connection,
        "market",
        5,
        json!({"action":"updateExternalMcp","enabled":false}),
        false,
    )
    .unwrap();
    assert_eq!(disabled["settings"]["enabled"], false);
    assert!(disabled["external"]["httpPort"].is_null());
    finish(connection);
}

#[test]
fn authorized_cli_call_stays_native_and_preserves_the_bridge_address() {
    use super::super::tests::{cold, finish};
    let temp = tempfile::tempdir().unwrap();
    let profile = resolve_profile(Some(temp.path()), false).unwrap();
    let lock = ProfileLock::acquire(&profile).unwrap();
    fs::write(profile.join("settings.json"), r#"{"version":1,"cli":{"agents":{"enabled":true}},"desktopPreferences":{"builtin":{"off":[],"external":{"enabled":true,"httpEnabled":true,"port":0}}}}"#).unwrap();
    lock.release().unwrap();
    let connection = cold(temp.path());
    let path = profile.join("mcp-bridge.txt");
    let address = fs::read_to_string(&path).unwrap();
    let port = address
        .lines()
        .find_map(|line| line.strip_prefix("url=http://127.0.0.1:"))
        .unwrap()
        .parse()
        .unwrap();
    let key = address
        .lines()
        .find_map(|line| line.strip_prefix("key="))
        .unwrap();
    let auth = format!("Authorization: Bearer {key}\r\n");
    let status = response(open(port, &auth, r#"{"action":"status"}"#));
    assert!(status.contains(r#""enabled":true"#));
    assert!(!profile.join("state/threads.db").exists());
    let request = open(port, &auth, r#"{"action":"list"}"#);
    let text = response(request);
    assert!(text.starts_with("HTTP/1.1 200") && text.contains(r#""ok":true"#));
    let profile_lock = ProfileLock::acquire(&profile);
    assert!(matches!(profile_lock, Err("profile_busy")));
    assert!(fs::read_to_string(&path).unwrap() == address);
    finish(connection);
    assert!(!path.exists());
}

#[test]
#[ignore = "connects a real external MCP client to an isolated development sidecar"]
fn external_mcp_rejects_bad_origins_then_initializes_lists_and_closes() {
    use super::super::tests::{cold, finish, receive};
    let temp = tempfile::tempdir().unwrap();
    let profile = resolve_profile(Some(temp.path()), false).unwrap();
    let port = std::net::TcpListener::bind((LOOPBACK, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = json!({"version":1,"desktopPreferences":{"builtin":{
        "external":{"enabled":true,"httpEnabled":true,"port":port}
    }}});
    let lock = ProfileLock::acquire(&profile).unwrap();
    fs::write(profile.join("settings.json"), config.to_string()).unwrap();
    lock.release().unwrap();
    let connection = cold(temp.path());
    let token = secrets::external_token(&profile).unwrap().unwrap();
    let send = |method: &str, bearer: &str, extra: &str, body: &str| {
        let mut client = Client::connect((LOOPBACK, port)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(120)))
            .unwrap();
        write!(client,
            "{method} /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {bearer}\r\n{extra}Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()).unwrap();
        client
    };
    assert!(response(send("POST", "invalid", "", "{}")).starts_with("HTTP/1.1 401"));
    assert!(
        response(send(
            "POST",
            &token,
            "Origin: https://example.invalid\r\n",
            "{}"
        ))
        .starts_with("HTTP/1.1 403")
    );
    assert!(!profile.join("state/threads.db").exists());
    let request = send(
        "POST",
        &token,
        "",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"broker-test","version":"1.0"}}}"#,
    );
    while cfg!(feature = "compat-host") {
        match receive(&connection, 120) {
            Update::Catalog { .. } => break,
            Update::Error { error, .. } => panic!("sidecar startup: {error}"),
            _ => {}
        }
    }
    let init = response(request);
    assert!(init.starts_with("HTTP/1.1 200") && init.contains("protocolVersion"));
    let session = init
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("mcp-session-id")
                .then_some(value.trim())
        })
        .expect("negotiated MCP session");
    let header = format!("Mcp-Session-Id: {session}\r\nMcp-Protocol-Version: 2025-03-26\r\n");
    let initialized = response(send(
        "POST",
        &token,
        &header,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    ));
    assert!(initialized.starts_with("HTTP/1.1 202"));
    let tools = response(send(
        "POST",
        &token,
        &header,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
    ));
    assert!(tools.starts_with("HTTP/1.1 200"));
    for name in ["start_session", "create_artifact", "list_skills"] {
        assert!(tools.contains(&format!(r#""name":"{name}""#)));
    }
    assert!(!tools.contains(r#""name":"set_plan""#));
    let closed = response(send("DELETE", &token, &header, ""));
    assert!(closed.starts_with("HTTP/1.1 200"));
    assert!(response(send("POST", &token, &header, "{}")).starts_with("HTTP/1.1 404"));
    finish(connection);
    assert!(Client::connect((LOOPBACK, port)).is_err());
}

#[test]
#[cfg(not(feature = "compat-host"))]
fn native_cli_restarts_with_the_profile_and_rejects_previous_credentials() {
    use super::super::tests::{cold, finish};
    let dir = tempfile::tempdir().unwrap();
    let profile = resolve_profile(Some(dir.path()), cfg!(feature = "bundled-host")).unwrap();
    let lock = ProfileLock::acquire(&profile).unwrap();
    fs::write(
        profile.join("settings.json"),
        r#"{"version":1,"cli":{"agents":{"enabled":true}}}"#,
    )
    .unwrap();
    lock.release().unwrap();
    let file = profile.join("mcp-bridge.txt");
    let mut previous: Option<String> = None;
    for _ in 0..2 {
        let connection = cold(dir.path());
        let address = fs::read_to_string(&file).unwrap();
        let port = address
            .lines()
            .find_map(|l| l.strip_prefix("url=http://127.0.0.1:"))
            .unwrap()
            .parse()
            .unwrap();
        let key = address
            .lines()
            .find_map(|l| l.strip_prefix("key="))
            .unwrap();
        let auth = format!("Authorization: Bearer {key}\r\n");
        let list = r#"{"action":"list"}"#;
        if let Some(stale) = previous.replace(auth.clone()) {
            assert!(response(open(port, &stale, list)).starts_with("HTTP/1.1 401"));
        }
        let raw = response(open(port, &auth, list));
        let reply: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(reply["ok"], true);
        assert!(reply["data"]["agents"].is_array());
        let invalid = response(open(port, &auth, r#"{"action":"run"}"#));
        assert!(invalid.starts_with("HTTP/1.1 400"));
        assert!(invalid.contains(r#""code":"invalid""#));
        assert!(
            response(open(port, &auth, r#"{"action":"status"}"#)).contains(r#""enabled":true"#)
        );
        finish(connection);
        assert!(!file.exists());
    }
}

#[test]
#[cfg(not(feature = "compat-host"))]
#[ignore = "runs the separately built native MCP bridge against the local broker"]
fn native_bridge_and_broker_discover_agents_across_restart() {
    use super::super::tests::{cold, finish};
    let bridge = PathBuf::from(
        std::env::var_os("KETTU_TEST_BRIDGE").expect("set KETTU_TEST_BRIDGE to the native helper"),
    );
    assert!(bridge.is_absolute() && bridge.is_file());
    let dir = tempfile::tempdir().unwrap();
    let profile = resolve_profile(Some(dir.path()), cfg!(feature = "bundled-host")).unwrap();
    let lock = ProfileLock::acquire(&profile).unwrap();
    fs::write(
        profile.join("settings.json"),
        r#"{"version":1,"cli":{"agents":{"enabled":true}}}"#,
    )
    .unwrap();
    lock.release().unwrap();
    for _ in 0..2 {
        let connection = cold(dir.path());
        for action in ["status", "list"] {
            let output = std::process::Command::new(&bridge)
                .args(["agents", action, "--json", "--data"])
                .arg(&profile)
                .env_remove("NODE_OPTIONS")
                .env_remove("NODE_PATH")
                .env_remove("PATH")
                .output()
                .unwrap();
            assert!(output.status.success(), "{action} failed");
            let data: Value = serde_json::from_slice(&output.stdout).unwrap();
            if action == "status" {
                assert_eq!(data["enabled"], true)
            } else {
                assert!(data["agents"].is_array())
            }
        }
        finish(connection);
        assert!(!profile.join("mcp-bridge.txt").exists());
    }
}

#[test]
fn native_cli_lists_only_after_authentication_without_a_worker_invitation() {
    let dir = tempfile::tempdir().unwrap();
    let roles = dir.path().join("marketplace/roles");
    fs::create_dir_all(&roles).unwrap();
    fs::write(roles.join("reviewer.md"),"---\nname: Reviewer\ndescription: Check a diff\nagent: codex\n---\nPrivate role instructions").unwrap();
    let mut listeners = None;
    Listeners::reconcile(
        &mut listeners,
        dir.path(),
        Loopback {
            cli: true,
            ..Default::default()
        },
        true,
    )
    .unwrap();
    let listeners = listeners.unwrap();
    let port = listeners.ports.port;
    let body = r#"{"action":"list","agent":"codex"}"#;
    let header = format!("Authorization: Bearer {}\r\n", listeners.ports.key);
    assert!(!response(open(port, "", body)).contains(r#""agents""#));
    let reply = response(open(port, &header, body));
    let data: Value = serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(data["ok"], true);
    assert_eq!(data["data"]["roles"][0]["name"], "Reviewer");
    assert_eq!(data["data"]["roles"][0]["description"], "Check a diff");
    assert!(!reply.contains("Private role instructions"));
    assert!(
        data["data"]["agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] == "codex")
    );
    assert!(response(open(port, &header, r#"{"action":"run"}"#)).starts_with("HTTP/1.1 503"));
    assert!(listeners.pending.is_empty());
}
