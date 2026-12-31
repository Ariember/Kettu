use super::*;
use std::net::TcpStream;

// Drive the same framed pipes as a real driver. These fixtures use only
// fixed scripts and literal test data and cannot access the user's devices.
fn fixture(script: &str) -> ResultOf<Command> {
    let root = std::env::var_os("SYSTEMROOT").ok_or("driver_unavailable")?;
    let exe = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut cmd = command(&exe)?;
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ]);
    Ok(cmd)
}

fn invoke(
    name: &str,
    args: Value,
    forward: impl Fn(&str, Value, &CancelToken) -> ResultOf<Value> + Send + Sync + 'static,
) -> Value {
    let tool = json!({"name":name,"inputSchema":schema(name).unwrap()});
    let server = BuiltinMcpServer::start(BuiltinMcpConfig::new(vec![tool]), move |req| {
        let request = checked_args(&req.name, &req.arguments)
            .and_then(|args| forward(&req.name, args, &req.cancel));
        request.or_else(|code| result(Err(code)))
    })
    .unwrap();
    let mut stream = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let entry = server.turn_entry();
    let auth = entry["headers"][0]["value"].as_str().unwrap();
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string();
    write!(stream, "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",server.port(),body.len()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    assert!(raw.starts_with("HTTP/1.1 200"));
    let response: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(response["id"], 1);
    assert!(response.get("error").is_none());
    response["result"].clone()
}

#[test]
fn computer_list_filters_driver_identities_after_mcp_handshake() {
    let response = invoke("computer_list_apps", json!({}), |name, args, cancel| {
        let settings = json!({"enabled":true,"blockedApps":[{"id":"private.exe"}]});
        let target = computer::target(&args, &settings)?;
        let cmd = fixture(
            r#"
            if ([Console]::ReadLine() -notmatch '"method":"initialize"') { exit 2 }
            [Console]::WriteLine('{"jsonrpc":"2.0","id":1,"result":{}}')
            if ([Console]::ReadLine() -notmatch '"method":"notifications/initialized"') { exit 3 }
            $call = [Console]::ReadLine()
            if ($call -notmatch '"method":"tools/call"' -or $call -notmatch '"name":"list_apps"') { exit 4 }
            [Console]::WriteLine('{"jsonrpc":"2.0","id":2,"result":{"structuredContent":{"apps":[{"pid":17,"name":"Notes","launch_path":"C:\\Apps\\Notes.exe"},{"pid":19,"name":"Private","launch_path":"C:\\Apps\\Private.exe"}]}}}')
        "#,
        )?;
        computer::connected(cmd, name, args, &target, settings, cancel)
    });
    assert_eq!(
        response["structuredContent"]["apps"],
        json!([
            {"pid":17,"name":"Notes","id":"notes.exe","available":true},
            {"pid":19,"name":"Private","id":"private.exe","available":false}
        ])
    );
}

#[test]
fn device_mcp_uses_selected_serial_and_checks_child_status() {
    fn forward(name: &str, args: Value, cancel: &CancelToken) -> ResultOf<Value> {
        let serial = device::target(&args)?;
        let adb = || {
            fixture(
                r#"& {
            switch ($args -join ' ') {
                'devices -l' { [Console]::WriteLine('List of devices attached'); [Console]::WriteLine('emulator-5554 device model:Pixel'); exit 0 }
                '-s emulator-5554 exec-out uiautomator dump /dev/tty' { [Console]::WriteLine('<hierarchy><node password="false" text="Label" enabled="true" bounds="[10,20][20,40]"/><node password="true" text="hidden"/></hierarchy>'); exit 0 }
                '-s emulator-5554 shell input tap 15 30' { exit 0 }
                default { exit 9 }
            }
        }"#,
            )
        };
        let owner = terminal::Scope {
            id: 1,
            session: Some("s1".into()),
            project: "project".into(),
            base: "project".into(),
        };
        device::connected(
            &adb,
            name,
            args,
            &serial,
            cancel,
            device::Leases::default(),
            owner,
        )
    }
    let mut args = json!({"deviceId":"android:emulator-5554"});
    let snapshot = invoke("device_snapshot", args.clone(), forward);
    assert!(!snapshot.to_string().contains("hidden"));
    let node = &snapshot["structuredContent"]["elements"][0];
    assert_eq!(node["text"], "Label");
    assert!(node["ref"].is_string());
    args["ref"] = node["ref"].clone();
    let action = invoke("device_tap", args, forward);
    assert_eq!(action["structuredContent"]["applied"], true);
    let failed = invoke(
        "device_tap",
        json!({"deviceId":"android:emulator-5554","x":15,"y":31}),
        forward,
    );
    assert_eq!(failed["isError"], true);
    assert_eq!(failed["content"][0]["text"], "device_action_failed");
}
