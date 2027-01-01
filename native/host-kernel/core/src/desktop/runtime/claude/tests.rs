use super::*;
use claude_agent_sdk::{CustomTransport, Message};
use std::sync::mpsc as sync;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const SESSION: &str = "5e5e5e5e-f222-4333-8444-555555555555";

fn turn() -> Turn {
    Turn {
        environment: Environment::new(),
        provider: None,
        agent: "claude-code".into(),
        program: std::env::current_exe().unwrap(),
        args: vec![],
        cwd: std::env::temp_dir(),
        resume: Some(SESSION.into()),
        model: Some("sonnet".into()),
        mode: Some("plan".into()),
        effort: Some("high".into()),
        text: "hello".into(),
        files: vec![],
        images: vec![],
        mcp_servers: vec![],
    }
}

#[test]
fn rejects_invalid_launch_and_unsafe_resume_before_ownership() {
    let mut turn = turn();
    assert!(turn.supports());
    turn.mode = Some("fullAccess".into());
    assert_eq!(turn.validate(), Err("unsupported_mode"));
    turn.mode = None;
    turn.resume = Some("../other".into());
    assert_eq!(turn.validate(), Err("invalid_session_id"));
    turn.resume = None;
    turn.mcp_servers = vec![json!({"name":"bad","type":"http","url":"file:///tmp/x"})];
    assert_eq!(turn.validate(), Err("invalid_mcp_server"));
}

#[test]
fn sdk_handshake_approvals_stream_usage_and_resume() {
    // The SDK delivers approvals and messages over independent channels.
    let initialized = std::sync::Arc::new(tokio::sync::Notify::new());
    let ready = initialized.clone();
    let transport = CustomTransport::new(move |args| {
        for flag in [
            "--permission-mode=plan",
            "--model=sonnet",
            "--effort=high",
            "--include-partial-messages",
            &format!("--resume={SESSION}"),
        ] {
            assert!(args.iter().any(|a| a == flag), "missing {flag}");
        }
        let (host, peer) = tokio::io::duplex(16384);
        let ready = ready.clone();
        tokio::spawn(async move {
            let (input, mut output) = tokio::io::split(peer);
            let mut reader = BufReader::new(input).lines();
            let init: Value =
                serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(init["request"]["subtype"], "initialize");
            let ack = json!({"type":"control_response","response":{"subtype":"success","request_id":init["request_id"],"response":{}}});
            output
                .write_all(format!("{ack}\n").as_bytes())
                .await
                .unwrap();
            let prompt: Value =
                serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(prompt["message"]["content"][0]["text"], "hello");
            let session = json!({"type":"system","subtype":"init","session_id":SESSION});
            output
                .write_all(format!("{session}\n").as_bytes())
                .await
                .unwrap();
            ready.notified().await;
            let request = json!({"type":"control_request","request_id":"a","request":{"subtype":"can_use_tool","tool_name":"Read","input":{"file_path":"example.md"},"tool_use_id":"r1"}});
            output
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            let choice: Value =
                serde_json::from_str(&reader.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(choice["response"]["request_id"], "a");
            assert_eq!(choice["response"]["response"]["behavior"], "allow");
            for frame in [
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"r1","name":"Read","input":{}}]}}),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r1","content":"ok"}]}}),
                json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"hel"}}}),
                json!({"type":"assistant","message":{"content":[{"type":"text","text":"hello"}]}}),
                json!({"type":"result","subtype":"success","session_id":SESSION,"result":"hello","is_error":false,"usage":{"input_tokens":10,"output_tokens":2}}),
            ] {
                output
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
            assert!(reader.next_line().await.unwrap().is_none());
        });
        Ok(tokio::io::split(host))
    });
    let (tx, rx) = sync::channel();
    let mut events = Vec::new();
    let result = drive_with(
        &turn(),
        rx,
        &mut |e| {
            if matches!(&e, Event::Session(_)) {
                initialized.notify_one();
            }
            if let Event::Permission { request, .. } = &e {
                tx.send(Input::Choice {
                    request: "other".into(),
                    option: "reject_once".into(),
                })
                .unwrap();
                tx.send(Input::Choice {
                    request: request.clone(),
                    option: "allow_once".into(),
                })
                .unwrap();
            }
            events.push(e);
            Ok(())
        },
        ClaudeOptions::builder()
            .custom_transport(transport)
            .initialize_timeout(Duration::from_secs(2))
            .idle_timeout(Duration::from_secs(3)),
    );
    assert_eq!(result, Ok(Outcome::Completed));
    assert!(matches!(&events[0],Event::Session(id) if id == SESSION));
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::Tool{id,status,..} if id == "r1" && status == "completed"))
    );
    let parts: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let Event::Text(text) = e {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(parts, ["hel", "lo"]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e,Event::Usage(v) if v["input"] == 10 && v["output"] == 2))
    );
}

#[test]
fn failed_or_missing_result_and_session_mismatch_are_not_success() {
    assert_eq!(events::Output::default().finish(), Err("agent_failed"));
    let mut output = events::Output::default();
    let mut events = Vec::new();
    let err = Message::try_from(json!({"type":"result","subtype":"error","is_error":true,"session_id":SESSION,"result":"private","api_error_status":401})).unwrap();
    assert_eq!(
        output.apply(err, None, &mut |event| {
            events.push(event);
            Ok(())
        }),
        Err("auth_required")
    );
    assert!(!events.iter().any(|e| matches!(e, Event::Text(_))));
    let init =
        Message::try_from(json!({"type":"system","subtype":"init","session_id":SESSION})).unwrap();
    assert_eq!(
        events::Output::default().apply(init, Some("other"), &mut |_| Ok(())),
        Err("invalid_session_id")
    );
    let frame = Message::try_from(json!({"type":"stream_event","session_id":SESSION,"event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"secret"}}})).unwrap();
    assert_eq!(
        events::Output::default().apply(frame, Some("other"), &mut |_| panic!("wrong session")),
        Err("invalid_session_id")
    );
}

#[test]
fn cancel_before_connect_never_starts_the_cli() {
    let (tx, rx) = sync::channel();
    tx.send(Input::Cancel).unwrap();
    assert_eq!(
        turn().drive(rx, |_| panic!("unexpected output")),
        Ok(Outcome::Cancelled)
    );
}
