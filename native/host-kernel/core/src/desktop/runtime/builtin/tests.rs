use super::*;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct RawHttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl RawHttpResponse {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("response body should be valid JSON")
    }

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).expect("response body should be UTF-8")
    }
}

fn send_raw_http(port: u16, request: &[u8]) -> RawHttpResponse {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .expect("connect to builtin mcp listener");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .expect("set write timeout");
    stream.write_all(request).expect("write raw HTTP request");
    stream.flush().expect("flush raw HTTP request");

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .expect("read raw HTTP response");
    parse_raw_http_response(&raw)
}

fn parse_raw_http_response(raw: &[u8]) -> RawHttpResponse {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response should contain header terminator");
    let head = std::str::from_utf8(&raw[..sep]).expect("HTTP head UTF-8");
    let body = raw[sep + 4..].to_vec();

    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status code");

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    RawHttpResponse {
        status,
        headers,
        body,
    }
}

fn post_mcp(
    server: &BuiltinMcpServer,
    body: &Value,
    extra_headers: &[(&str, &str)],
) -> RawHttpResponse {
    let entry = server.turn_entry();
    let url = entry["url"].as_str().expect("url");
    let target = url
        .strip_prefix(&format!("http://127.0.0.1:{}", server.port()))
        .expect("loopback URL prefix");
    let body_bytes = serde_json::to_vec(body).expect("serialize JSON body");

    let mut req = format!(
        "POST {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
        server.port(),
        body_bytes.len()
    );
    if let Some(headers) = entry["headers"].as_array() {
        for h in headers {
            let name = h["name"].as_str().expect("header name");
            let value = h["value"].as_str().expect("header value");
            req.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");

    let mut bytes = req.into_bytes();
    bytes.extend_from_slice(&body_bytes);
    send_raw_http(server.port(), &bytes)
}

fn bearer_header(server: &BuiltinMcpServer) -> String {
    let entry = server.turn_entry();
    entry["headers"]
        .as_array()
        .expect("headers array")
        .iter()
        .find(|h| h["name"] == "Authorization")
        .expect("Authorization header")["value"]
        .as_str()
        .expect("Authorization value")
        .to_owned()
}

fn sample_tool(name: &str) -> Value {
    json!({
        "name": name,
        "description": format!("Sample tool {name}"),
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string" }
            },
            "required": ["path"]
        },
        "annotations": {
            "readOnlyHint": true
        },
        "_meta": {
            "antigravity/alwaysLoad": true
        }
    })
}

#[test]
fn rejects_invalid_configs_before_binding() {
    let dup = vec![sample_tool("read_artifact"), sample_tool("read_artifact")];
    assert_eq!(
        BuiltinMcpServer::start(BuiltinMcpConfig::new(dup), |_| unreachable!()).unwrap_err(),
        "invalid_tool_catalog"
    );

    let missing_schema = vec![json!({ "name": "broken" })];
    assert_eq!(
        BuiltinMcpServer::start(BuiltinMcpConfig::new(missing_schema), |_| unreachable!())
            .unwrap_err(),
        "invalid_tool_catalog"
    );

    let bad_page = BuiltinMcpConfig::new(vec![sample_tool("a")]).with_page_size(0);
    assert_eq!(
        BuiltinMcpServer::start(bad_page, |_| unreachable!()).unwrap_err(),
        "invalid_config"
    );

    let bad_name = BuiltinMcpConfig::new(vec![sample_tool("a")]).with_server_name("bad name");
    assert_eq!(
        BuiltinMcpServer::start(bad_name, |_| unreachable!()).unwrap_err(),
        "invalid_config"
    );

    let bad_query =
        BuiltinMcpConfig::new(vec![sample_tool("a")]).with_scope_query("?scope=session");
    assert_eq!(
        BuiltinMcpServer::start(bad_query, |_| unreachable!()).unwrap_err(),
        "invalid_config"
    );
}

#[test]
fn debug_output_redacts_secret_token() {
    let server = BuiltinMcpServer::start(
        BuiltinMcpConfig::new(vec![sample_tool("read_artifact")]),
        |_| Ok(json!({ "content": [{ "type": "text", "text": "ok" }] })),
    )
    .expect("start server");

    let auth = bearer_header(&server);
    let token = auth.strip_prefix("Bearer ").expect("bearer token");
    assert!(token.len() >= 40);

    let debug_text = format!("{server:?}");
    assert!(debug_text.contains("<redacted>"));
    assert!(!debug_text.contains(token));
}

#[test]
fn enforces_origin_host_auth_path_method_and_framing_boundaries() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let server = BuiltinMcpServer::start(
        BuiltinMcpConfig::new(vec![sample_tool("read_artifact")]),
        move |_| {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            Ok(json!({ "content": [{ "type": "text", "text": "ok" }] }))
        },
    )
    .expect("start server");

    let port = server.port();
    let auth = bearer_header(&server);
    let payload = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_artifact","arguments":{}}}"#;

    // 1. Missing Authorization -> 401 + WWW-Authenticate
    let no_auth = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(no_auth.status, 401);
    assert_eq!(
        no_auth.headers.get("www-authenticate").map(String::as_str),
        Some("Bearer")
    );

    // 2. Wrong Bearer token -> 401
    let bad_auth = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrong_token_000000000000000000000000\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(bad_auth.status, 401);

    // 3. Origin header present (even with valid auth) -> 403
    let with_origin = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
        &[("Origin", "https://evil.example")],
    );
    assert_eq!(with_origin.status, 403);

    // 4. Non-loopback or localhost Host header -> 403
    let bad_host = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: localhost:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(bad_host.status, 403);

    // 5. Missing Host -> 403
    let missing_host = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(missing_host.status, 403);

    // 6. Wrong path -> 404
    let bad_path = send_raw_http(
        port,
        format!(
            "POST /other HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(bad_path.status, 404);

    // 7. GET method -> 405 with Allow
    let get_resp = send_raw_http(
        port,
        format!("GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\n\r\n")
            .as_bytes(),
    );
    assert_eq!(get_resp.status, 405);
    assert_eq!(
        get_resp.headers.get("allow").map(String::as_str),
        Some("POST, DELETE")
    );

    // 8. Duplicate Authorization header -> 400
    let dup_auth = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(dup_auth.status, 400);

    // 9. Conflicting Content-Length and Transfer-Encoding -> 400
    let smuggling = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(smuggling.status, 400);

    // 10. Non-JSON Content-Type -> 415
    let bad_ct = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(bad_ct.status, 415);

    // 11. Unacceptable Accept header -> 406
    let bad_accept = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nAccept: text/plain\r\nContent-Length: {}\r\n\r\n{payload}",
            payload.len()
        )
        .as_bytes(),
    );
    assert_eq!(bad_accept.status, 406);

    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn supports_url_path_auth_mode_without_authorization_header() {
    let config = BuiltinMcpConfig::new(vec![sample_tool("list_artifacts")])
        .with_auth_mode(AuthMode::UrlPath)
        .with_scope_query("scope=session&session=s1");
    let server = BuiltinMcpServer::start(config, |_| {
        Ok(json!({ "content": [{ "type": "text", "text": "listed" }] }))
    })
    .expect("start url-path server");

    let entry = server.turn_entry();
    assert_eq!(entry["headers"], json!([]));
    let url = entry["url"].as_str().expect("url");
    assert!(url.contains("/mcp/"));
    assert!(url.ends_with("?scope=session&session=s1"));

    // Valid URL path token succeeds
    let ok = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "list_artifacts" } }),
        &[],
    );
    assert_eq!(ok.status, 200);
    assert_eq!(ok.json()["result"]["content"][0]["text"], "listed");

    // Missing or wrong path token fails with 401
    let port = server.port();
    let body = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;
    let no_tok = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    assert_eq!(no_tok.status, 401);

    let wrong_tok = send_raw_http(
        port,
        format!(
            "POST /mcp/wrong_token_value HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    assert_eq!(wrong_tok.status, 401);
}

#[test]
fn enforces_body_and_header_size_limits_and_chunked_encoding() {
    let config = BuiltinMcpConfig::new(vec![sample_tool("echo")]).with_max_body_bytes(1024);
    let server = BuiltinMcpServer::start(config, |req| {
        Ok(json!({
            "content": [{ "type": "text", "text": req.arguments["msg"].as_str().unwrap_or("") }]
        }))
    })
    .expect("start server");

    let port = server.port();
    let auth = bearer_header(&server);

    // Oversized Content-Length -> 413
    let too_big = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: 2048\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(too_big.status, 413);

    // Oversized header block -> 431
    let giant_header = "a".repeat(MAX_HEAD_BYTES + 64);
    let too_large_head = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nX-Pad: {giant_header}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(too_large_head.status, 431);

    // Valid Transfer-Encoding: chunked request succeeds
    let part1 = br#"{"jsonrpc":"2.0","id":7,"method":"tools/call","#;
    let part2 = br#""params":{"name":"echo","arguments":{"msg":"chunked-ok"}}}"#;
    let mut chunked_req = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n"
    )
    .into_bytes();
    chunked_req.extend_from_slice(format!("{:x}\r\n", part1.len()).as_bytes());
    chunked_req.extend_from_slice(part1);
    chunked_req.extend_from_slice(b"\r\n");
    chunked_req.extend_from_slice(format!("{:x}\r\n", part2.len()).as_bytes());
    chunked_req.extend_from_slice(part2);
    chunked_req.extend_from_slice(b"\r\n0\r\n\r\n");

    let chunked_resp = send_raw_http(port, &chunked_req);
    assert_eq!(chunked_resp.status, 200);
    assert_eq!(chunked_resp.json()["id"], 7);
    assert_eq!(
        chunked_resp.json()["result"]["content"][0]["text"],
        "chunked-ok"
    );

    // Oversized chunked payload -> 413
    let big_chunk = vec![b'x'; 1200];
    let mut big_chunked_req = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
        big_chunk.len()
    )
    .into_bytes();
    big_chunked_req.extend_from_slice(&big_chunk);
    big_chunked_req.extend_from_slice(b"\r\n0\r\n\r\n");
    let big_chunked_resp = send_raw_http(port, &big_chunked_req);
    assert_eq!(big_chunked_resp.status, 413);
}

#[test]
fn handles_initialize_notifications_ping_delete_stateless_and_sse_responses() {
    let config = BuiltinMcpConfig::new(vec![sample_tool("read_artifact")])
        .with_instructions("Use read_artifact to inspect artifacts.")
        .with_tools_revision(3);
    let server = BuiltinMcpServer::start(config, |_| {
        Ok(json!({ "content": [{ "type": "text", "text": "hello" }] }))
    })
    .expect("start server");

    // 1. Initialize handshake
    let init = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "codex", "version": "0.170.0" }
            }
        }),
        &[],
    );
    assert_eq!(init.status, 200);
    let sid = init
        .headers
        .get("mcp-session-id")
        .expect("Mcp-Session-Id header")
        .clone();
    let init_json = init.json();
    assert_eq!(init_json["id"], 1);
    assert_eq!(init_json["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init_json["result"]["serverInfo"]["name"], "kettu");
    assert_eq!(init_json["result"]["serverInfo"]["title"], "Oinas");
    assert_eq!(
        init_json["result"]["capabilities"]["tools"]["listChanged"],
        false
    );
    assert_eq!(
        init_json["result"]["instructions"],
        "Use read_artifact to inspect artifacts."
    );

    // 2. Notification returns 202 Accepted with empty body
    let notif = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        &[("Mcp-Session-Id", &sid)],
    );
    assert_eq!(notif.status, 202);
    assert!(notif.body.is_empty());

    // 3. Ping returns {}
    let ping = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": "p1", "method": "ping" }),
        &[("Mcp-Session-Id", &sid)],
    );
    assert_eq!(ping.status, 200);
    assert_eq!(
        ping.json(),
        json!({ "jsonrpc": "2.0", "id": "p1", "result": {} })
    );

    // 4. One-shot stateless POST without Mcp-Session-Id succeeds
    let stateless = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        &[],
    );
    assert_eq!(stateless.status, 200);
    assert_eq!(
        stateless.json()["result"]["tools"][0]["name"],
        "read_artifact"
    );

    // 5. One-shot SSE streaming HTTP response when Accept is strictly text/event-stream
    let port = server.port();
    let auth = bearer_header(&server);
    let body = r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#;
    let sse = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
    assert_eq!(sse.status, 200);
    assert_eq!(
        sse.headers.get("content-type").map(String::as_str),
        Some("text/event-stream; charset=utf-8")
    );
    let sse_text = sse.text();
    assert!(sse_text.starts_with("event: message\r\ndata: "));
    assert!(sse_text.ends_with("\r\n\r\n"));
    let data_line = sse_text
        .strip_prefix("event: message\r\ndata: ")
        .and_then(|s| s.strip_suffix("\r\n\r\n"))
        .expect("SSE event framing");
    let sse_json: Value = serde_json::from_str(data_line).expect("SSE JSON payload");
    assert_eq!(sse_json, json!({ "jsonrpc": "2.0", "id": 3, "result": {} }));

    // 6. DELETE closes session; subsequent use of deleted Mcp-Session-Id returns 404
    let del = send_raw_http(
        port,
        format!(
            "DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nMcp-Session-Id: {sid}\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(del.status, 204);

    let after_del = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "ping" }),
        &[("Mcp-Session-Id", &sid)],
    );
    assert_eq!(after_del.status, 404);

    // 7. Stateless DELETE without Mcp-Session-Id returns 204
    let stateless_del = send_raw_http(
        port,
        format!("DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\n\r\n")
            .as_bytes(),
    );
    assert_eq!(stateless_del.status, 204);
}

#[test]
fn tools_list_supports_cursor_pagination_and_rejects_bad_cursors() {
    let tools = vec![
        sample_tool("tool_a"),
        sample_tool("tool_b"),
        sample_tool("tool_c"),
        sample_tool("tool_d"),
        sample_tool("tool_e"),
    ];
    let config = BuiltinMcpConfig::new(tools).with_page_size(2);
    let server = BuiltinMcpServer::start(config, |_| unreachable!()).expect("start server");

    let mut collected = Vec::new();
    let mut cursor: Option<String> = None;
    for page_idx in 0..5 {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let resp = post_mcp(
            &server,
            &json!({ "jsonrpc": "2.0", "id": page_idx + 1, "method": "tools/list", "params": params }),
            &[],
        );
        assert_eq!(resp.status, 200);
        let result = &resp.json()["result"];
        for tool in result["tools"].as_array().expect("tools array") {
            collected.push(tool["name"].as_str().expect("name").to_owned());
        }
        cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if cursor.is_none() {
            assert!(result.get("nextCursor").is_none());
            break;
        }
    }

    assert_eq!(
        collected,
        vec!["tool_a", "tool_b", "tool_c", "tool_d", "tool_e"]
    );

    // Invalid cursor -> -32602
    let bad_cursor = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 99, "method": "tools/list", "params": { "cursor": "not-valid!!!" } }),
        &[],
    );
    assert_eq!(bad_cursor.status, 200);
    assert_eq!(bad_cursor.json()["error"]["code"], ERR_INVALID_PARAMS);

    // Out-of-range cursor -> -32602
    let oob_cursor = encode_cursor(5);
    let oob = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 100, "method": "tools/list", "params": { "cursor": oob_cursor } }),
        &[],
    );
    assert_eq!(oob.status, 200);
    assert_eq!(oob.json()["error"]["code"], ERR_INVALID_PARAMS);
}

#[test]
fn projects_gemini_schemas_only_for_gemini_clients_and_preserves_metadata() {
    let tool = json!({
        "name": "create_artifact",
        "description": "Creates an artifact",
        "inputSchema": {
            "type": "object",
            "properties": {
                "title": { "type": ["string", "null"], "enum": ["alpha", "", "beta"] },
                "payload": {
                    "anyOf": [
                        { "type": "object", "properties": { "a": { "type": "string" } }, "required": ["a"], "additionalProperties": false },
                        { "type": "object", "properties": { "a": { "type": "string" }, "b": { "type": "integer" } }, "required": ["a", "b"], "additionalProperties": false }
                    ]
                }
            },
            "required": ["title"]
        },
        "outputSchema": {
            "type": "object",
            "properties": { "id": { "type": "string" } }
        },
        "annotations": { "readOnlyHint": false },
        "_meta": { "antigravity/alwaysLoad": true }
    });

    let server = BuiltinMcpServer::start(
        BuiltinMcpConfig::new(vec![tool.clone()]),
        |_| unreachable!(),
    )
    .expect("start server");

    // Codex client gets canonical schema untouched
    let codex_init = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "codex", "version": "0.170.0" }
            }
        }),
        &[],
    );
    let codex_sid = codex_init.headers["mcp-session-id"].clone();
    let codex_list = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        &[("Mcp-Session-Id", &codex_sid)],
    );
    assert_eq!(codex_list.json()["result"]["tools"][0], tool);

    // Antigravity client gets Gemini-projected inputSchema while _meta/annotations/outputSchema stay intact
    let agy_init = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "antigravity", "version": "1.5.26" }
            }
        }),
        &[],
    );
    let agy_sid = agy_init.headers["mcp-session-id"].clone();
    let agy_list = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }),
        &[("Mcp-Session-Id", &agy_sid)],
    );
    let projected = &agy_list.json()["result"]["tools"][0];
    assert_eq!(
        projected["inputSchema"]["properties"]["title"]["type"],
        "string"
    );
    assert_eq!(
        projected["inputSchema"]["properties"]["title"]["nullable"],
        true
    );
    assert_eq!(
        projected["inputSchema"]["properties"]["title"]["enum"],
        json!(["alpha", "beta"])
    );
    assert!(
        projected["inputSchema"]["properties"]["payload"]
            .get("anyOf")
            .is_none()
    );
    assert_eq!(
        projected["inputSchema"]["properties"]["payload"]["type"],
        "object"
    );
    assert_eq!(
        projected["inputSchema"]["properties"]["payload"]["required"],
        json!(["a"])
    );
    assert_eq!(
        projected["inputSchema"]["properties"]["payload"]["additionalProperties"],
        false
    );
    assert_eq!(projected["outputSchema"], tool["outputSchema"]);
    assert_eq!(projected["annotations"], tool["annotations"]);
    assert_eq!(projected["_meta"], tool["_meta"]);

    assert!(is_gemini_schema_client("antigravity"));
    assert!(is_gemini_schema_client("agy/1.5.26"));
    assert!(is_gemini_schema_client("gemini-cli"));
    assert!(!is_gemini_schema_client("codex"));
    assert!(!is_gemini_schema_client("mygemini"));
}

#[test]
fn strictly_authorizes_tool_calls_and_preserves_result_schema() {
    let seen = Arc::new(Mutex::new(Vec::<(
        String,
        Map<String, Value>,
        Option<Map<String, Value>>,
    )>::new()));
    let seen_ref = Arc::clone(&seen);

    let server = BuiltinMcpServer::start(
        BuiltinMcpConfig::new(vec![
            sample_tool("read_artifact"),
            sample_tool("bad_result"),
            sample_tool("panics"),
            sample_tool("tool_err"),
        ]),
        move |req| {
            seen_ref
                .lock()
                .unwrap()
                .push((req.name.clone(), req.arguments.clone(), req.meta.clone()));
            match req.name.as_str() {
                "read_artifact" => Ok(json!({
                    "content": [
                        { "type": "text", "text": "Artifact body", "annotations": { "audience": ["assistant"] } },
                        { "type": "resource_link", "uri": "file:///a.txt", "name": "a.txt" }
                    ],
                    "structuredContent": { "id": "art_1", "version": 2 },
                    "isError": false,
                    "_meta": { "source": "native" }
                })),
                "bad_result" => Ok(json!({ "not_content": 123 })),
                "panics" => panic!("simulated handler panic"),
                "tool_err" => Err(ToolCallError::ToolError {
                    message: "Artifact not found".to_owned(),
                    structured_content: Some(json!({ "code": "not_found" })),
                }),
                _ => Err(ToolCallError::NotFound("unexpected".to_owned())),
            }
        },
    )
    .expect("start server");

    // 1. Unauthorized tool name is rejected BEFORE forwarding
    for unauthorized in [
        "delete_artifact",
        "read_artifact ",
        "READ_ARTIFACT",
        "read_artifact\n",
        "",
    ] {
        let resp = post_mcp(
            &server,
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": { "name": unauthorized, "arguments": {} }
            }),
            &[],
        );
        assert_eq!(resp.status, 200);
        assert_eq!(resp.json()["error"]["code"], ERR_INVALID_PARAMS);
    }

    // 2. Malformed arguments or _meta rejected BEFORE forwarding
    let bad_args = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "read_artifact", "arguments": ["not-an-object"] }
        }),
        &[],
    );
    assert_eq!(bad_args.json()["error"]["code"], ERR_INVALID_PARAMS);

    let bad_meta = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "read_artifact", "arguments": {}, "_meta": "bad" }
        }),
        &[],
    );
    assert_eq!(bad_meta.json()["error"]["code"], ERR_INVALID_PARAMS);
    assert!(seen.lock().unwrap().is_empty());

    // 3. Valid call preserves exact CallToolResult schema and forwards _meta
    let ok = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "read_artifact",
                "arguments": { "path": "doc.md" },
                "_meta": { "ai.opencode/sessionID": "oc-1" }
            }
        }),
        &[],
    );
    assert_eq!(ok.status, 200);
    let ok_json = ok.json();
    assert_eq!(ok_json["id"], 13);
    assert_eq!(ok_json["result"]["content"][0]["text"], "Artifact body");
    assert_eq!(
        ok_json["result"]["content"][0]["annotations"]["audience"][0],
        "assistant"
    );
    assert_eq!(ok_json["result"]["content"][1]["type"], "resource_link");
    assert_eq!(ok_json["result"]["structuredContent"]["id"], "art_1");
    assert_eq!(ok_json["result"]["isError"], false);
    assert_eq!(ok_json["result"]["_meta"]["source"], "native");

    // 4. Malformed forwarder return value produces -32603 (no false success)
    let malformed = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": { "name": "bad_result" }
        }),
        &[],
    );
    assert_eq!(malformed.json()["error"]["code"], ERR_INTERNAL_ERROR);

    // 5. Panic inside forwarder is isolated and returns -32603
    let panicked = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": { "name": "panics" }
        }),
        &[],
    );
    assert_eq!(panicked.json()["error"]["code"], ERR_INTERNAL_ERROR);

    // 6. ToolError maps to valid CallToolResult { isError: true }
    let tool_err = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": { "name": "tool_err" }
        }),
        &[],
    );
    let err_result = &tool_err.json()["result"];
    assert_eq!(err_result["isError"], true);
    assert_eq!(err_result["content"][0]["text"], "Artifact not found");
    assert_eq!(err_result["structuredContent"]["code"], "not_found");
}

#[test]
fn executes_concurrent_tool_calls_in_parallel() {
    let barrier = Arc::new(Barrier::new(2));
    let barrier_ref = Arc::clone(&barrier);

    let server = Arc::new(
        BuiltinMcpServer::start(
            BuiltinMcpConfig::new(vec![sample_tool("sync_tool")]),
            move |req| {
                // Both concurrent calls must enter this closure simultaneously to pass the barrier.
                barrier_ref.wait();
                let slot = req.arguments["slot"].as_i64().unwrap_or(0);
                Ok(json!({ "content": [{ "type": "text", "text": format!("slot-{slot}") }] }))
            },
        )
        .expect("start concurrent server"),
    );

    let s1 = Arc::clone(&server);
    let t1 = thread::spawn(move || {
        post_mcp(
            &s1,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "sync_tool", "arguments": { "slot": 1 } } }),
            &[],
        )
    });
    let s2 = Arc::clone(&server);
    let t2 = thread::spawn(move || {
        post_mcp(
            &s2,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "sync_tool", "arguments": { "slot": 2 } } }),
            &[],
        )
    });

    let r1 = t1.join().expect("thread 1");
    let r2 = t2.join().expect("thread 2");
    assert_eq!(r1.status, 200);
    assert_eq!(r2.status, 200);
    assert_eq!(r1.json()["result"]["content"][0]["text"], "slot-1");
    assert_eq!(r2.json()["result"]["content"][0]["text"], "slot-2");
}

#[test]
fn cancels_in_flight_call_via_notification_and_on_server_drop() {
    let (started_tx, started_rx) = mpsc::channel();
    let (cancelled_tx, cancelled_rx) = mpsc::channel();
    let started_tx = Mutex::new(started_tx);
    let cancelled_tx = Mutex::new(cancelled_tx);

    let server = Arc::new(
        BuiltinMcpServer::start(
            BuiltinMcpConfig::new(vec![sample_tool("slow_tool")]),
            move |req| {
                let _ = started_tx
                    .lock()
                    .unwrap()
                    .send(req.arguments["mode"].as_str().unwrap_or("").to_owned());
                let deadline = Instant::now() + Duration::from_secs(3);
                while !req.cancel.is_cancelled() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
                let was_cancelled = req.cancel.is_cancelled();
                let _ = cancelled_tx.lock().unwrap().send(was_cancelled);
                if was_cancelled {
                    Err(ToolCallError::Cancelled)
                } else {
                    Ok(json!({ "content": [{ "type": "text", "text": "completed" }] }))
                }
            },
        )
        .expect("start server"),
    );

    // 1. Cancel one request via notifications/cancelled
    let s_call = Arc::clone(&server);
    let call_thread = thread::spawn(move || {
        post_mcp(
            &s_call,
            &json!({
                "jsonrpc": "2.0",
                "id": "req-cancel-1",
                "method": "tools/call",
                "params": { "name": "slow_tool", "arguments": { "mode": "notif" } }
            }),
            &[],
        )
    });

    assert_eq!(
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("call started"),
        "notif"
    );

    let cancel_notif = post_mcp(
        &server,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": "req-cancel-1", "reason": "user aborted" }
        }),
        &[],
    );
    assert_eq!(cancel_notif.status, 202);

    assert!(
        cancelled_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("cancel observed")
    );
    let call_resp = call_thread.join().expect("call thread");
    assert_eq!(call_resp.status, 200);
    assert_eq!(call_resp.json()["error"]["code"], ERR_REQUEST_CANCELLED);

    // 2. Cancel via server drop while another call is in flight
    let s_call2 = Arc::clone(&server);
    let call_thread2 = thread::spawn(move || {
        post_mcp(
            &s_call2,
            &json!({
                "jsonrpc": "2.0",
                "id": "req-cancel-2",
                "method": "tools/call",
                "params": { "name": "slow_tool", "arguments": { "mode": "drop" } }
            }),
            &[],
        )
    });
    assert_eq!(
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("second call started"),
        "drop"
    );

    let port = server.port();
    server.cancel();
    assert!(
        cancelled_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("shutdown cancel observed")
    );
    let _ = call_thread2.join();
    drop(server);

    // Listener stops accepting after shutdown
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err());
}

#[test]
fn start_serialized_accepts_send_only_fnmut_closure() {
    let (tx, rx) = mpsc::channel::<String>();
    let mut counter = 0usize;
    let server = BuiltinMcpServer::start_serialized(
        BuiltinMcpConfig::new(vec![sample_tool("ping_tool")]),
        move |req| {
            counter += 1;
            let _ = tx.send(format!("{}:{counter}", req.name));
            Ok(json!({ "content": [{ "type": "text", "text": format!("n={counter}") }] }))
        },
    )
    .expect("start serialized server");

    let r1 = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "ping_tool" } }),
        &[],
    );
    assert_eq!(r1.status, 200);
    assert_eq!(r1.json()["result"]["content"][0]["text"], "n=1");
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        "ping_tool:1"
    );
}

#[test]
fn auth_mode_and_turn_entry_match_native_mcp_cli_support() {
    assert_eq!(AuthMode::for_agent("codex"), Ok(AuthMode::BearerHeader));
    assert_eq!(AuthMode::for_agent("opencode"), Ok(AuthMode::BearerHeader));
    assert_eq!(
        AuthMode::for_agent("antigravity"),
        Ok(AuthMode::BearerHeader)
    );
    assert_eq!(AuthMode::for_agent("pi"), Ok(AuthMode::BearerHeader));
    assert_eq!(
        AuthMode::for_agent("claude-code"),
        Ok(AuthMode::BearerHeader)
    );
    assert_eq!(AuthMode::for_agent("deepseek"), Err("unsupported_agent"));
    assert_eq!(AuthMode::for_agent("external"), Err("unsupported_agent"));
    assert_eq!(AuthMode::for_agent("fake-agent"), Err("agent_unavailable"));
    assert_eq!(AuthMode::for_agent("not valid!"), Err("invalid_request"));

    let server = BuiltinMcpServer::start(
        BuiltinMcpConfig::new(vec![sample_tool("read_artifact")]),
        |_| Ok(json!({ "content": [{ "type": "text", "text": "ok" }] })),
    )
    .expect("start server");

    let entry = server.turn_entry_for_agent("codex").expect("codex entry");
    assert_eq!(entry["type"], "http");
    assert_eq!(entry["name"], SERVICE_NAME);
    assert_eq!(
        entry["url"],
        format!("http://127.0.0.1:{}/mcp", server.port())
    );
    assert_eq!(entry["headers"][0]["name"], "Authorization");
    assert!(
        entry["headers"][0]["value"]
            .as_str()
            .unwrap()
            .starts_with("Bearer ")
    );
    assert_eq!(server.turn_entry_for_agent("pi").unwrap(), entry);
}

#[test]
fn handles_jsonrpc_errors_batches_and_expect_100_continue() {
    let server = BuiltinMcpServer::start(
        BuiltinMcpConfig::new(vec![sample_tool("read_artifact")]),
        |_| Ok(json!({ "content": [{ "type": "text", "text": "ok" }] })),
    )
    .expect("start server");

    let port = server.port();
    let auth = bearer_header(&server);

    // 1. Parse error -> HTTP 400 + JSON-RPC -32700
    let bad_json = b"{not valid json";
    let parse_err = send_raw_http(
        port,
        format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            bad_json.len()
        )
        .into_bytes()
        .into_iter()
        .chain(bad_json.iter().copied())
        .collect::<Vec<u8>>()
        .as_slice(),
    );
    assert_eq!(parse_err.status, 400);
    assert_eq!(parse_err.json()["error"]["code"], ERR_PARSE_ERROR);

    // 2. Invalid id (null) -> -32600
    let null_id = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": null, "method": "ping" }),
        &[],
    );
    assert_eq!(null_id.status, 200);
    assert_eq!(null_id.json()["error"]["code"], ERR_INVALID_REQUEST);

    // 3. Unknown method -> -32601
    let unknown = post_mcp(
        &server,
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "resources/list" }),
        &[],
    );
    assert_eq!(unknown.status, 200);
    assert_eq!(unknown.json()["error"]["code"], ERR_METHOD_NOT_FOUND);

    // 4. Empty batch -> -32600
    let empty_batch = post_mcp(&server, &json!([]), &[]);
    assert_eq!(empty_batch.status, 200);
    assert_eq!(empty_batch.json()["error"]["code"], ERR_INVALID_REQUEST);

    // 5. Batch with notification + request returns only the request response
    let batch = post_mcp(
        &server,
        &json!([
            { "jsonrpc": "2.0", "method": "notifications/initialized" },
            { "jsonrpc": "2.0", "id": 42, "method": "ping" }
        ]),
        &[],
    );
    assert_eq!(batch.status, 200);
    assert_eq!(
        batch.json(),
        json!([{ "jsonrpc": "2.0", "id": 42, "result": {} }])
    );

    // 6. Expect: 100-continue receives 100 Continue before body is transmitted
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let body = br#"{"jsonrpc":"2.0","id":77,"method":"ping"}"#;
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {auth}\r\nContent-Type: application/json\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).expect("write head");
    stream.flush().expect("flush head");

    let mut interim = [0u8; 64];
    let n = stream.read(&mut interim).expect("read 100 continue");
    let interim_str = std::str::from_utf8(&interim[..n]).expect("utf8 interim");
    assert!(interim_str.starts_with("HTTP/1.1 100 Continue\r\n\r\n"));

    stream.write_all(body).expect("write body");
    stream.flush().expect("flush body");
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).expect("read final response");
    let parsed = parse_raw_http_response(&rest);
    assert_eq!(parsed.status, 200);
    assert_eq!(
        parsed.json(),
        json!({ "jsonrpc": "2.0", "id": 77, "result": {} })
    );
}
