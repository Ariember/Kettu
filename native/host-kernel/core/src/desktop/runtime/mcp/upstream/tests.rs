use super::*;
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

fn incoming(listener: &TcpListener) -> (TcpStream, String, Option<Value>) {
    let (socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut headers).unwrap() > 0);
    }
    let headers = headers.to_ascii_lowercase();
    let body = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map(|len| {
            let mut bytes = vec![0u8; len.parse().unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            serde_json::from_slice(&bytes).unwrap()
        });
    (reader.into_inner(), headers, body)
}

fn remote(listener: &TcpListener, kind: &str) -> Remote {
    let spec = json!({"type":kind,"url":format!("http://{}/mcp",listener.local_addr().unwrap()),"headers":[]});
    Remote::connect(Path::new("."), "docs", &spec).unwrap()
}

#[test]
fn configured_authorization_is_only_resolved_by_the_host() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let profile = tempfile::tempdir().unwrap();
    let project = profile.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let id = "manual:11111111-1111-4111-8111-111111111111";
    let mut raw = json!({"version":1,"marketplace":{"mcp":[{
        "id":id,"name":"docs","on":true,"agents":"all","source":"manual",
        "spec":{"type":"http","transport":"streamable-http","url":format!("http://{}/docs",listener.local_addr().unwrap()),
            "headers":[{"name":"Authorization","input":true,"secret":true,"required":true,"prefix":"Bearer "}]}
    }]}});
    let keys = json!({"version":3,"encrypted":false,"contents":{"values":{(id):{"Authorization":"host-input"}},"oauth":{},"agentEnv":{}}});
    std::fs::write(profile.path().join("market-keys.json"), keys.to_string()).unwrap();
    let plan = super::super::servers(profile.path(), &raw, "codex", &project).unwrap();
    assert!(!json!(plan).to_string().contains("host-input"));
    let mut server = Remote::connect(profile.path(), id, &plan[0]).unwrap();
    let peer = std::thread::spawn(move || {
        let (mut stream, headers, _) = incoming(&listener);
        assert!(headers.contains("authorization: bearer host-input"));
        write!(
            stream,
            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
    });
    let msg = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    server
        .exchange_inner(&msg, None, Duration::from_secs(5))
        .unwrap();
    peer.join().unwrap();
    raw["marketplace"]["mcp"][0]["spec"]["oauth"] = json!({"flow":"browser"});
    assert_eq!(
        super::super::servers(profile.path(), &raw, "codex", &project),
        Err("operation_restricted")
    );
}

#[test]
fn legacy_stream_uses_same_origin_post_and_matching_reply() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut server = remote(&listener, "sse");
    let peer = std::thread::spawn(move || {
        let (mut stream, head, _) = incoming(&listener);
        assert!(head.starts_with("get /mcp "));
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n:ping\r\nevent: endpoint\r\ndata: /messages?session=abc\r\n\r\n").unwrap();
        let (mut socket, head, body) = incoming(&listener);
        assert!(head.starts_with("post /messages?session=abc "));
        assert_eq!(body.unwrap()["id"], 1);
        write!(
            socket,
            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        write!(stream,"data: {{\"method\":\"notifications/progress\"}}\n\nevent: message\ndata: {{\"jsonrpc\":\"2.0\",\ndata: \"id\":1,\"result\":{{\"ok\":true}}}}\n\n").unwrap();
    });
    let msg = json!({"id":1,"jsonrpc":"2.0","method":"initialize"});
    let reply = server
        .exchange_inner(&msg, None, Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert_eq!(reply["result"]["ok"], true);
    peer.join().unwrap();
}

#[test]
fn streamable_http_preserves_session_and_negotiated_version() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut server = remote(&listener, "http");
    let peer = std::thread::spawn(move || {
        let (mut socket, _, request) = incoming(&listener);
        assert_eq!(request.unwrap()["method"], "initialize");
        let hello =
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}).to_string();
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: x1\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",hello.len(),hello).unwrap();
        let (mut socket, head, _) = incoming(&listener);
        assert!(head.contains("mcp-session-id: x1"));
        assert!(head.contains("mcp-protocol-version: 2025-06-18"));
        write!(
            socket,
            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let (mut socket, _, _) = incoming(&listener);
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\ndata: {{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{{\"tools\":[]}}}}\n\n").unwrap();
    });
    let mut call = |rpc| {
        server
            .exchange_inner(&rpc, None, Duration::from_secs(5))
            .unwrap()
    };
    assert!(call(json!({"id":1,"jsonrpc":"2.0","method":"initialize"})).is_some());
    assert!(call(json!({"jsonrpc":"2.0","method":"notifications/initialized"})).is_none());
    let reply = call(json!({"id":2,"jsonrpc":"2.0","method":"tools/list"})).unwrap();
    assert_eq!(reply["result"]["tools"], json!([]));
    peer.join().unwrap();
}

#[test]
fn endpoint_cannot_move_authorization_to_another_origin() {
    let base = Url::parse("https://mcp.example.com/sse").unwrap();
    for illegal in [
        "//other.example.com/mcp",
        "https://user@mcp.example.com/api",
        "http://mcp.example.com/mcp",
        "/api#other",
    ] {
        assert_eq!(post_endpoint(&base, illegal), Err(OPERATION_RESTRICTED));
    }
}
