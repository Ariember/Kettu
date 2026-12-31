//! Native external clients never receive a turn grant. The loopback listener
//! authorizes the complete head first; this service only projects public,
//! read-only operations without a session, project, worker or device lease.
use super::*;
use kettu_host_core::desktop::{
    market,
    runtime::builtin::{
        BuiltinMcpConfig, BuiltinMcpServer, ExternalStdio, ToolCallError, ToolCallRequest,
        redact_tool_text,
    },
};
use std::sync::Mutex;

#[derive(Default)]
pub(super) struct Gateway {
    current: Mutex<Option<Table>>,
    stopped: AtomicBool,
    http_failed: AtomicBool,
    bridge_failed: AtomicBool,
}

struct Table {
    key: String,
    tools: Vec<Value>,
    server: Arc<BuiltinMcpServer>,
}

fn credential(path: &Path) -> ResultOf<String> {
    secrets::external_token(path)?.ok_or("external_mcp_disabled")
}

enum Access {
    Http(String, u16),
    Bridge(Ports),
}

fn config(path: &Path, access: &Access) -> ResultOf<(Value, Value)> {
    let (raw, settings) = settings::load_settings(path, false, None)?;
    let enabled = Loopback::from_profile(&raw)?;
    let authorized = match access {
        Access::Http(key, configured) => {
            enabled.http == Some(*configured) && secrets::matches(credential(path)?.as_bytes(), key)
        }
        Access::Bridge(ports) => enabled.external && secrets::BridgeFile::owned(path, ports),
    };
    if !authorized {
        return Err("external_mcp_disabled");
    }
    Ok((raw, settings))
}

fn catalog(path: &Path, raw: &Value) -> ResultOf<Vec<Value>> {
    // Positive subset of service-catalog.ts EXTERNAL_EXCLUDED_TOOLS policy.
    // No fallback to a turn tool dispatcher, even on a direct tools/call.
    let granted = market::native_tools(path, raw, "external")?.ok_or("external_mcp_disabled")?;
    let mut tools = Vec::new();
    for row in granted {
        if row["asks"] != false || row["readOnly"] != true || row["off"] != false {
            continue;
        }
        let Some(name) = row["name"].as_str() else {
            continue;
        };
        let (field, description) = match name {
            "list_skills" => (None, "List enabled built-in Oinas guides."),
            "read_skill" => (
                Some("name"),
                "Read an enabled built-in Oinas guide by name.",
            ),
            "read_kettu_guide" => (
                Some("topic"),
                "Read an enabled built-in Oinas guide by topic.",
            ),
            "find_settings" => (
                Some("query"),
                "Search non-sensitive Oinas display and behavior settings.",
            ),
            "list_mcp_servers" => (
                None,
                "List installed MCP server summaries without transport details.",
            ),
            "read_mcp_server" => (
                Some("server"),
                "Read an installed MCP server summary by name or ID.",
            ),
            _ => continue,
        };
        let mut schema =
            json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
        if let Some(field) = field {
            schema["properties"][field] = json!({"type":"string","minLength":1,"maxLength":200});
            if field != "query" {
                schema["required"] = json!([field]);
            }
        }
        tools.push(json!({"name":name,"description":description,"inputSchema":schema,"annotations":{"readOnlyHint":true}}))
    }
    Ok(tools)
}

fn call(path: &Path, access: &Access, request: &ToolCallRequest) -> ResultOf<Value> {
    if request.cancel.is_cancelled() {
        return Err("external_mcp_disabled");
    }
    let (raw, prefs) = config(path, access)?;
    let tool = catalog(path, &raw)?
        .into_iter()
        .find(|t| t["name"] == request.name)
        .ok_or("operation_restricted")?;
    let args = &request.arguments;
    if args.iter().any(|(k, v)| {
        tool["inputSchema"]["properties"].get(k).is_none()
            || !v.as_str().is_some_and(|s| {
                !s.trim().is_empty()
                    && s.encode_utf16().count() <= 200
                    && !s.contains(char::is_control)
            })
    }) {
        return Err("invalid_request");
    }
    let required = |k: &str| args.get(k).and_then(Value::as_str).ok_or("invalid_request");
    match request.name.as_str() {
        "list_skills" => {
            let data = market::native_skill(path, &raw, None)?;
            let skills: Vec<_> = data["skills"]
                .as_array()
                .ok_or("invalid_result")?
                .iter()
                .map(|s| json!({"name":s["name"],"description":s["description"]}))
                .collect();
            Ok(json!({"skills":skills,"builtinOnly":true}))
        }
        "read_skill" | "read_kettu_guide" => {
            let name = if request.name == "read_skill" {
                required("name")?.to_owned()
            } else {
                format!("kettu-{}", required("topic")?)
            };
            if !name.starts_with("kettu-")
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err("invalid_request");
            }
            let data = market::native_skill(path, &raw, Some(&name))?;
            let text = redact_tool_text(data["text"].as_str().ok_or("invalid_result")?);
            Ok(json!({"name":name,"text":text,"truncated":data["truncated"]}))
        }
        "find_settings" => {
            let mut settings =
                tools::management::find_settings(&prefs, required("query").unwrap_or(""));
            for row in settings["settings"]
                .as_array_mut()
                .ok_or("invalid_result")?
            {
                row["changeable"] = json!(false)
            }
            Ok(settings)
        }
        "list_mcp_servers" | "read_mcp_server" => {
            let wanted = if request.name == "read_mcp_server" {
                Some(required("server")?)
            } else {
                None
            };
            let value = market::native_servers(path, &raw, wanted)?;
            let summary = |entry: &Value| json!({"id":entry["id"],"name":entry["name"],"on":entry["on"],"type":entry["type"],"state":entry["state"],"tools":entry["tools"]});
            if wanted.is_some() {
                Ok(json!({"server":summary(&value["server"])}))
            } else {
                let servers: Vec<_> = value["servers"]
                    .as_array()
                    .ok_or("invalid_result")?
                    .iter()
                    .map(summary)
                    .collect();
                Ok(json!({"servers":servers}))
            }
        }
        _ => Err("operation_restricted"),
    }
}

fn read_only(tools: &[Value]) -> BuiltinMcpConfig {
    BuiltinMcpConfig::new(tools.to_vec()).with_instructions(
        "Read-only external access. Only listed guides, public settings and MCP summaries are available. No session, filesystem, device, approval or write access.",
    )
}

fn forward(
    path: PathBuf,
    access: Arc<Access>,
) -> impl Fn(ToolCallRequest) -> Result<Value, ToolCallError> {
    move |request| {
        let value = call(&path, &access, &request).map_err(|reason| ToolCallError::ToolError {
            message: match reason {
                "invalid_request"
                | "not_found"
                | "operation_restricted"
                | "external_mcp_disabled" => reason,
                _ => "external_read_unavailable",
            }
            .to_owned(),
            structured_content: None,
        })?;
        Ok(json!({"content":[{"type":"text","text":value.to_string()}],"structuredContent":value}))
    }
}

const LINE_LIMIT: u64 = 64 * 1024;

struct Bridge {
    path: PathBuf,
    access: Arc<Access>,
    tools: Vec<Value>,
    rpc: ExternalStdio,
}

impl Bridge {
    fn open(path: PathBuf, ports: Ports) -> ResultOf<Self> {
        let access = Arc::new(Access::Bridge(ports));
        let (raw, _) = config(&path, &access)?;
        let tools = catalog(&path, &raw)?;
        let rpc = ExternalStdio::new(
            read_only(&tools).with_max_body_bytes(LINE_LIMIT as usize),
            forward(path.clone(), access.clone()),
        )?;
        Ok(Self {
            path,
            access,
            tools,
            rpc,
        })
    }

    fn check(&self) -> ResultOf<()> {
        let (raw, _) = config(&self.path, &self.access)?;
        if catalog(&self.path, &raw)? != self.tools {
            return Err("external_catalog_changed");
        }
        Ok(())
    }

    fn dispatch(mut self, line: Vec<u8>) -> ResultOf<(Self, Option<Vec<u8>>)> {
        self.check()?;
        let mut reply = None;
        if let Some(value) = self.rpc.dispatch(&line) {
            let mut bytes = serde_json::to_vec(&value).map_err(|_| "invalid_result")?;
            bytes.push(b'\n');
            self.check()?;
            reply = Some(bytes);
        }
        Ok((self, reply))
    }
}

impl Gateway {
    pub(super) fn initialize(&self, path: &Path, ports: &Ports) {
        self.bridge_failed.store(
            Bridge::open(path.to_owned(), ports.clone()).is_err(),
            Ordering::Release,
        );
        self.http_failed.store(
            ports
                .external
                .as_ref()
                .is_some_and(|port| self.server(path, port).is_err()),
            Ordering::Release,
        );
    }
    pub(super) fn close(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(table) = self.current.lock()
            && let Some(t) = table.as_ref()
        {
            t.server.cancel();
        }
    }
    pub(super) fn failed(&self) -> bool {
        self.bridge_failed.load(Ordering::Acquire) || self.http_failed()
    }
    pub(super) fn http_failed(&self) -> bool {
        self.http_failed.load(Ordering::Acquire)
    }
    pub(super) fn sessions(&self) -> usize {
        self.current
            .lock()
            .ok()
            .and_then(|s| s.as_ref().map(|t| t.server.external_sessions()))
            .unwrap_or(0)
    }
    fn server(&self, path: &Path, port: &External) -> ResultOf<(Arc<BuiltinMcpServer>, String)> {
        let configured = port.configured;
        let key = credential(path)?;
        let access = Arc::new(Access::Http(key.clone(), configured));
        let (raw, _) = config(path, &access)?;
        let tools = catalog(path, &raw)?;
        let mut table = self.current.lock().map_err(|_| "listener_failed")?;
        if self.stopped.load(Ordering::Acquire) {
            return Err("listener_failed");
        }
        if let Some(old) = table.as_ref() {
            if secrets::matches(key.as_bytes(), &old.key) && old.tools == tools {
                return Ok((old.server.clone(), key));
            }
            old.server.cancel();
        }
        let listener = BuiltinMcpServer::external(
            read_only(&tools),
            port.port,
            &key,
            forward(path.to_owned(), access),
        )?;
        let server = Arc::new(listener);
        *table = Some(Table {
            key: key.clone(),
            tools,
            server: server.clone(),
        });
        Ok((server, key))
    }

    pub(super) async fn handle(
        self: &Arc<Self>,
        mut stream: TcpStream,
        bytes: Vec<u8>,
        path: &Path,
        port: &External,
    ) {
        let gateway = self.clone();
        let source = path.to_owned();
        let address = port.clone();
        let server = smol::unblock(move || gateway.server(&source, &address)).await;
        self.http_failed.store(server.is_err(), Ordering::Release);
        let Ok((server, key)) = server else {
            let _ = http::refuse(&mut stream, 503).await;
            return;
        };
        let gateway = self.clone();
        let path = path.to_owned();
        let access = Access::Http(key, port.configured);
        smol::unblock(move || {
            let socket: Arc<smol::Async<std::net::TcpStream>> = stream.into();
            let Ok(socket) = Arc::try_unwrap(socket) else {
                return;
            };
            let Ok(socket) = socket.into_inner() else {
                return;
            };
            server.serve_external(socket, &bytes, || {
                !gateway.stopped.load(Ordering::Acquire) && config(&path, &access).is_ok()
            });
        })
        .await;
    }

    pub(super) async fn bridge(&self, mut stream: TcpStream, prefix: &[u8], endpoint: &Endpoint) {
        use smol::io::{AsyncBufReadExt, BufReader, Cursor};
        let profile = endpoint.profile.clone();
        let ports = endpoint.ports.clone();
        let opened = smol::unblock(move || Bridge::open(profile, ports)).await;
        self.bridge_failed.store(opened.is_err(), Ordering::Release);
        let Ok(mut bridge) = opened else {
            let _ = http::refuse(&mut stream, 403).await;
            return;
        };
        let _active = Count::new(&endpoint.active);
        let _external = Count::new(&endpoint.external_active);
        let handshake = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: kettu-mcp\r\nConnection: Upgrade\r\n\r\n";
        if timeout(HANDSHAKE, stream.write_all(handshake))
            .await
            .is_err()
        {
            return;
        }
        // The first JSON line can share a packet with the HTTP upgrade.
        let mut input = BufReader::new(Cursor::new(prefix).chain(stream.clone()));
        while !self.stopped.load(Ordering::Acquire) {
            let mut line = Vec::new();
            let read = (&mut input)
                .take(LINE_LIMIT + 1)
                .read_until(b'\n', &mut line)
                .await;
            if read.is_err() || line.pop() != Some(b'\n') {
                break;
            }
            let (next, reply) = match smol::unblock(move || bridge.dispatch(line)).await {
                Ok(out) => out,
                Err("external_catalog_changed") => break,
                Err(_) => {
                    self.bridge_failed.store(true, Ordering::Release);
                    break;
                }
            };
            bridge = next;
            if let Some(bytes) = reply
                && (self.stopped.load(Ordering::Acquire)
                    || timeout(HANDSHAKE, stream.write_all(&bytes)).await.is_err())
            {
                break;
            }
        }
        let _ = stream.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream as Client,
    };

    fn upgrade(
        port: u16,
        token: &str,
        name: &str,
        extra: &str,
        first: &str,
        status: u16,
    ) -> BufReader<Client> {
        let mut socket = Client::connect((LOOPBACK, port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(socket,"GET /bridge/{name} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: kettu-mcp\r\nAuthorization: Bearer {token}\r\nKettu-Cwd: %2Frepo\r\n{extra}\r\n{first}").unwrap();
        let mut input = BufReader::new(socket);
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        assert!(line.starts_with(&format!("HTTP/1.1 {status} ")));
        let mut protocol = false;
        loop {
            line.clear();
            assert_ne!(input.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            protocol |= line.eq_ignore_ascii_case("Upgrade: kettu-mcp\r\n");
        }
        assert_eq!(protocol, status == 101);
        input
    }

    fn read_reply(reader: &mut BufReader<Client>) -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn terminal_bridge_uses_only_the_external_catalog_and_revokes_on_policy_change() {
        let root = tempfile::tempdir().unwrap();
        let mut raw = json!({"version":1,"desktopPreferences":{"builtin":{"external":{"enabled":true,"httpEnabled":false}}}});
        let settings = root.path().join("settings.json");
        fs::write(&settings, raw.to_string()).unwrap();
        let mut listeners = None;
        Listeners::reconcile(
            &mut listeners,
            root.path(),
            Loopback::from_profile(&raw).unwrap(),
            true,
        )
        .unwrap();
        let listener = listeners.unwrap();
        let key = &listener.ports.key;
        let port = listener.bound_port();
        assert!(listener.ports.external.is_none());
        assert!(!root.path().join("external-mcp-token").exists());
        upgrade(port, "turn-token", "kettu", "", "", 401);
        upgrade(port, key, "other", "", "", 404);
        upgrade(port, key, "kettu?session=internal", "", "", 404);
        upgrade(
            port,
            key,
            "kettu",
            "Origin: https://example.invalid\r\n",
            "",
            403,
        );
        upgrade(port, key, "kettu", "Kettu-Session: 1\r\n", "", 403);
        upgrade(port, key, "kettu", "Mcp-Session-Id: internal\r\n", "", 403);
        upgrade(port, key, "kettu", "Content-Length: 1\r\n", "", 400);
        let request = |id: i32, method: &str, params: Value| {
            format!(
                "{}\n",
                json!({"jsonrpc":"2.0","method":method,"params":params,"id":id})
            )
        };
        let init = request(
            1,
            "initialize",
            json!({"protocolVersion":"2025-11-25","clientInfo":{"name":"cli","version":"1"},"capabilities":{}}),
        );
        let list = request(2, "tools/list", json!({}));
        let connect = || {
            let mut peer = upgrade(port, key, "kettu", "Kettu-Agent: codex\r\n", &init, 101);
            assert_eq!(
                read_reply(&mut peer)["result"]["serverInfo"]["name"],
                "kettu"
            );
            peer
        };
        let mut peer = connect();
        assert!(listener.market_status().builtin_running);
        assert!(!listener.market_status().external_http_enabled);
        assert_eq!(listener.market_status().external_active_connections, 1);
        let notification = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        write!(peer.get_mut(), "{notification}\n{list}").unwrap();
        let reply = read_reply(&mut peer);
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);
        assert!(
            tools
                .iter()
                .all(|t| t["annotations"]["readOnlyHint"] == true)
        );
        let call = |name: &str| request(3, "tools/call", json!({"name":name,"arguments":{}}));
        for name in [
            "set_plan",
            "start_session",
            "change_settings",
            "device_list",
            "terminal_run",
        ] {
            peer.get_mut().write_all(call(name).as_bytes()).unwrap();
            assert!(read_reply(&mut peer)["error"].is_object());
        }
        peer.get_mut()
            .write_all(call("find_settings").as_bytes())
            .unwrap();
        assert!(read_reply(&mut peer)["result"]["structuredContent"]["settings"].is_array());
        peer.get_mut().shutdown(Shutdown::Write).unwrap();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        let mut held = connect();
        assert_eq!(listener.market_status().external_active_connections, 1);
        raw["mcp"]["kettu"]["disabledGroups"] = json!(["settings"]);
        fs::write(&settings, raw.to_string()).unwrap();
        held.get_mut()
            .write_all(call("find_settings").as_bytes())
            .unwrap();
        assert_eq!(held.read(&mut [0]).unwrap(), 0);
        let mut fresh = connect();
        fresh.get_mut().write_all(list.as_bytes()).unwrap();
        assert_eq!(
            read_reply(&mut fresh)["result"]["tools"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        raw["desktopPreferences"]["builtin"]["external"]["enabled"] = json!(false);
        fs::write(&settings, raw.to_string()).unwrap();
        fresh.get_mut().write_all(list.as_bytes()).unwrap();
        assert_eq!(fresh.read(&mut [0]).unwrap(), 0);
        upgrade(port, key, "kettu", "", "", 403);
        assert!(!listener.market_status().builtin_running);
        assert!(listener.pending.is_empty());
    }

    #[test]
    fn terminal_bridge_rejects_other_credentials_and_drops_on_shutdown() {
        let root = tempfile::tempdir().unwrap();
        let raw = json!({"version":1,"desktopPreferences":{"builtin":{"external":{"enabled":true,"httpEnabled":true,"port":0}}}});
        fs::write(root.path().join("settings.json"), raw.to_string()).unwrap();
        let mut listeners = None;
        Listeners::reconcile(
            &mut listeners,
            root.path(),
            Loopback::from_profile(&raw).unwrap(),
            true,
        )
        .unwrap();
        let listener = listeners.unwrap();
        let port = listener.bound_port();
        upgrade(
            port,
            &credential(root.path()).unwrap(),
            "kettu",
            "",
            "",
            401,
        );
        let mut peer = upgrade(port, &listener.ports.key, "kettu", "", "", 101);
        let mut idle = upgrade(port, &listener.ports.key, "kettu", "", "", 101);
        assert_eq!(listener.market_status().external_active_connections, 2);
        fs::write(root.path().join("mcp-bridge.txt"), "replaced").unwrap();
        peer.get_mut().write_all(b"{}\n").unwrap();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        upgrade(port, &listener.ports.key, "kettu", "", "", 403);
        assert!(listener.pending.is_empty());
        drop(listener);
        assert_eq!(idle.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn native_http_auth_sessions_and_read_only_catalog_do_not_wake_a_worker() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path();
        let raw = json!({"version":1,"desktopPreferences":{"builtin":{"external":{"enabled":true,"httpEnabled":true,"port":0}}},
            "marketplace":{"mcp":[{"id":"first","name":"public","spec":{"type":"stdio","command":"private-command","args":["private-arg"],"env":[{"name":"TOKEN","value":"private-env"}]}}]}});
        let settings = path.join("settings.json");
        fs::write(&settings, raw.to_string()).unwrap();
        let mut value = None;
        Listeners::reconcile(
            &mut value,
            path,
            Loopback::from_profile(&raw).unwrap(),
            true,
        )
        .unwrap();
        let listener = value.unwrap();
        let port = listener.ports.external.as_ref().unwrap().port;
        let token = credential(path).unwrap();
        // The first read is capped at 2048 bytes. Leave a substantial body
        // unread when the head is rejected and require a clean HTTP EOF.
        let mut split = Client::connect((LOOPBACK, port)).unwrap();
        split
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let head = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer invalid\r\nContent-Length: 65536\r\n\r\n"
        );
        split.write_all(head.as_bytes()).unwrap();
        split.write_all(&[b' '; 65536]).unwrap();
        let mut refused = String::new();
        split.read_to_string(&mut refused).unwrap();
        assert!(refused.starts_with("HTTP/1.1 401"));
        assert!(refused.ends_with("\r\n\r\n"));
        drop(split);
        let send = |method: &str, key: &str, extra: &str, body: Value| {
            let mut socket = Client::connect((LOOPBACK, port)).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(8)))
                .unwrap();
            let body = if method == "DELETE" {
                String::new()
            } else {
                body.to_string()
            };
            write!(socket,"{method} /mcp HTTP/1.1\r\nHost: localhost:{port}\r\nAuthorization: Bearer {key}\r\n{extra}Accept: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).unwrap();
            response
        };
        let msg = |name: &str, params: Value| json!({"jsonrpc":"2.0","method":name,"id":1,"params":params});
        let init = msg(
            "initialize",
            json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"native-test","version":"1"}}),
        );
        assert!(send("POST", &listener.ports.key, "", init.clone()).starts_with("HTTP/1.1 401"));
        assert!(
            send(
                "POST",
                &token,
                "Origin: https://example.invalid\r\n",
                init.clone()
            )
            .starts_with("HTTP/1.1 403")
        );
        let start = send("POST", &token, "", init);
        assert!(start.starts_with("HTTP/1.1 200"));
        let session = start
            .lines()
            .find_map(|line| line.strip_prefix("Mcp-Session-Id: "))
            .unwrap();
        let header = format!("Mcp-Session-Id: {session}\r\n");
        assert_eq!(listener.market_status().external_active_connections, 1);
        let list = msg("tools/list", json!({}));
        let body = |response: String| {
            serde_json::from_str::<Value>(response.split_once("\r\n\r\n").unwrap().1).unwrap()
        };
        let tools = body(send("POST", &token, &header, list.clone()));
        let tools = tools["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);
        assert!(
            tools
                .iter()
                .all(|t| t["annotations"]["readOnlyHint"] == true)
        );
        for name in [
            "set_plan",
            "change_settings",
            "terminal_run",
            "computer_click",
            "start_session",
            "read_session_history",
            "browser_upload_file",
        ] {
            let call = msg("tools/call", json!({"name":name,"arguments":{}}));
            assert!(body(send("POST", &token, &header, call))["error"].is_object());
        }
        for name in ["list_skills", "find_settings", "list_mcp_servers"] {
            let call = msg("tools/call", json!({"name":name,"arguments":{}}));
            let response = body(send("POST", &token, &header, call));
            assert!(
                response["result"]["structuredContent"].is_object(),
                "{name}"
            );
            assert!(!response.to_string().contains("private-"));
        }
        let new_key = format!("kettu_mcp_{}", secrets::random().unwrap());
        fs::write(path.join("external-mcp-token"), &new_key).unwrap();
        assert!(send("POST", &token, &header, list.clone()).starts_with("HTTP/1.1 401"));
        assert!(send("POST", &new_key, &header, list.clone()).starts_with("HTTP/1.1 404"));
        assert_eq!(listener.market_status().external_active_connections, 0);
        let mut changed = raw.clone();
        changed["mcp"]["kettu"]["disabledGroups"] = json!(["settings"]);
        fs::write(&settings, changed.to_string()).unwrap();
        let restricted = body(send("POST", &new_key, "", list.clone()));
        assert!(restricted["result"]["tools"].as_array().is_some_and(
            |items| items.len() == 5 && !items.iter().any(|t| t["name"] == "find_settings")
        ));
        changed["desktopPreferences"]["builtin"]["external"]["enabled"] = json!(false);
        fs::write(&settings, changed.to_string()).unwrap();
        assert!(send("POST", &new_key, "", list).starts_with("HTTP/1.1 503"));
        assert!(listener.market_status().external_http_error.is_some());
        assert!(!listener.market_status().builtin_running);
        assert!(listener.pending.is_empty());
    }
}
