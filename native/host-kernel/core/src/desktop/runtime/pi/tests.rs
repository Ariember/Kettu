use super::{
    super::{Channel, DriverResult, Event, Input, Outcome, Turn},
    preflight::supports_for_platform,
    run, supports,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::VecDeque, path::PathBuf, time::Duration};
use tempfile::TempDir;

#[test]
fn mcp_extension_hands_the_grant_only_to_the_child_environment() {
    let mut turn = base_turn();
    turn.mcp_servers = vec![json!({
        "name":"kettu", "type":"http", "url":"http://127.0.0.1:8080/mcp",
        "headers":[{"name":"Authorization","value":"Bearer test-session-grant"}]
    })];
    assert!(supports(&turn));
    let launch = super::mcp::prepare_mcp_launch_with_mode(&turn, false).unwrap();
    assert_eq!(launch.extra_args[0], "-e");
    let script = std::path::PathBuf::from(&launch.extra_args[1]);
    let source = std::fs::read_to_string(&script).unwrap();
    assert!(source.contains("delete env.KETTU_MCP_SERVERS"));
    assert!(!source.contains("test-session-grant"));
    assert!(!format!("{launch:?}").contains("test-session-grant"));
    let servers: Value = serde_json::from_str(&launch.extra_env[0].1).unwrap();
    assert_eq!(
        servers[0]["config"]["headers"]["Authorization"],
        "Bearer test-session-grant"
    );
    drop(launch);
    assert!(!script.exists());
}

struct ScriptedChannel {
    inputs: VecDeque<Input>,
    sent: Vec<Value>,
    events: Vec<Event>,
}

impl ScriptedChannel {
    fn new(inputs: Vec<Input>) -> Self {
        Self {
            inputs: inputs.into(),
            sent: Vec::new(),
            events: Vec::new(),
        }
    }

    fn sent_types(&self) -> Vec<&str> {
        self.sent
            .iter()
            .filter_map(|v| v.get("type").and_then(Value::as_str))
            .collect()
    }
}

impl Channel for ScriptedChannel {
    fn send(&mut self, frame: Value) -> DriverResult<()> {
        self.sent.push(frame);
        Ok(())
    }

    fn recv(&mut self, _timeout: Duration) -> DriverResult<Input> {
        Ok(self.inputs.pop_front().unwrap_or(Input::Closed))
    }

    fn emit(&mut self, event: Event) -> DriverResult<()> {
        self.events.push(event);
        Ok(())
    }
}

fn base_turn() -> Turn {
    Turn {
        agent: "pi".to_owned(),
        program: PathBuf::from("pi"),
        args: vec![
            "--mode".to_owned(),
            "rpc".to_owned(),
            "--no-themes".to_owned(),
        ],
        cwd: PathBuf::from("/workspace/demo"),
        resume: None,
        model: None,
        mode: None,
        effort: None,
        text: "Reply with pong".to_owned(),
        images: Vec::new(),
        files: Vec::new(),
        environment: Default::default(),
        provider: None,
        mcp_servers: Vec::new(),
    }
}

fn state_response(id: &str, session_id: &str, provider: &str, model_id: &str) -> Input {
    Input::Message(json!({
        "type": "response",
        "id": id,
        "command": "get_state",
        "success": true,
        "data": {
            "sessionId": session_id,
            "model": {
                "provider": provider,
                "id": model_id,
                "contextWindow": 128_000,
                "reasoning": true
            },
            "thinkingLevel": "medium",
            "isStreaming": false
        }
    }))
}

fn models_response(id: &str, models: Value) -> Input {
    Input::Message(json!({
        "type": "response",
        "id": id,
        "command": "get_available_models",
        "success": true,
        "data": { "models": models }
    }))
}

fn prompt_started_response(id: &str) -> Input {
    Input::Message(json!({
        "type": "response",
        "id": id,
        "command": "prompt",
        "success": true,
        "data": { "disposition": "started" }
    }))
}

fn ok_response(id: &str, command: &str) -> Input {
    Input::Message(json!({
        "type": "response",
        "id": id,
        "command": command,
        "success": true
    }))
}

#[test]
fn supports_enforces_strict_authorization_and_support_boundaries() {
    let mut turn = base_turn();
    assert!(supports(&turn));

    // Restricted modes require a tool gate and must never become full access.
    turn.mode = Some("full-access".to_owned());
    assert!(supports(&turn));
    for restricted in [
        "default",
        "accept-edits",
        "auto",
        "plan",
        "ask",
        "read-only",
        "",
        "custom",
    ] {
        turn.mode = Some(restricted.to_owned());
        assert!(!supports(&turn), "mode {restricted:?} must not be widened");
    }
    turn.mode = None;

    turn.mcp_servers = vec![json!({ "name": "local", "type": "stdio", "command": "mcp" })];
    assert!(supports(&turn));
    turn.mcp_servers[0]["type"] = json!("sse");
    assert!(!supports(&turn));
    turn.mcp_servers.clear();

    // Custom `kettu_*` providers require extension registration.
    turn.model = Some("kettu_custom/my-model".to_owned());
    assert!(!supports(&turn));
    turn.model = Some("unknown/unknown".to_owned());
    assert!(!supports(&turn));
    turn.model = Some("missing-provider".to_owned());
    assert!(!supports(&turn));
    turn.model = Some("openrouter/anthropic/claude-sonnet-4".to_owned());
    assert!(supports(&turn));
    turn.model = None;

    // RPC mode arg is mandatory and last `--mode` wins.
    turn.args = vec!["--mode=rpc".to_owned()];
    assert!(supports(&turn));
    turn.args = vec!["--mode".to_owned(), "acp".to_owned()];
    assert!(!supports(&turn));
    turn.args = vec![
        "--mode".to_owned(),
        "rpc".to_owned(),
        "--mode".to_owned(),
        "acp".to_owned(),
    ];
    assert!(!supports(&turn));
    turn.args = vec!["--mode".to_owned()];
    assert!(!supports(&turn));
    turn.args = vec!["--mode".to_owned(), "rpc".to_owned()];

    // Resume requires matching `--session-id` or `--session <file>`, never `--no-session`/`--fork`.
    turn.resume = Some("sess-42".to_owned());
    assert!(!supports(&turn));
    turn.args = vec![
        "--mode".to_owned(),
        "rpc".to_owned(),
        "--session-id".to_owned(),
        "sess-42".to_owned(),
    ];
    assert!(supports(&turn));
    turn.args = vec![
        "--mode".to_owned(),
        "rpc".to_owned(),
        "--session-id".to_owned(),
        "other-sess".to_owned(),
    ];
    assert!(!supports(&turn));
    turn.args = vec![
        "--mode".to_owned(),
        "rpc".to_owned(),
        "--session".to_owned(),
        "/tmp/sessions/2026_sess-42.jsonl".to_owned(),
    ];
    assert!(supports(&turn));
    turn.args.push("--no-session".to_owned());
    assert!(!supports(&turn));
    turn.resume = None;
    turn.args = vec!["--mode".to_owned(), "rpc".to_owned()];

    // Reject commands without a native RPC handler.
    for cmd in [
        "/compact",
        "/autocompact off",
        "/export",
        "/session",
        "/name hello",
        "/steering all",
        "/follow-up one-at-a-time",
        "/changelog",
    ] {
        turn.text = cmd.to_owned();
        assert!(!supports(&turn), "unsupported Pi command {cmd}");
    }
    // Skill / extension slash commands pass through to Pi RPC natively.
    turn.text = "/skill:review main.rs".to_owned();
    assert!(supports(&turn));

    // Effort levels match `src/shared/pi-levels.ts`.
    for valid in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
        turn.effort = Some(valid.to_owned());
        assert!(supports(&turn));
    }
    turn.effort = Some("ultra".to_owned());
    assert!(!supports(&turn));
}

#[test]
fn run_rejects_unsupported_turn_before_any_side_effect() {
    let mut turn = base_turn();
    turn.mode = Some("plan".to_owned());
    let mut ch = ScriptedChannel::new(Vec::new());

    let err = run(&turn, &mut ch).unwrap_err();
    assert_eq!(err, "unsupported_mode");
    assert!(ch.sent.is_empty());
    assert!(ch.events.is_empty());
}

#[test]
fn streams_reasoning_text_usage_and_session_without_duplication() {
    let turn = base_turn();
    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-sess-1", "example", "reasoning-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "reasoning-model", "contextWindow": 128_000 }]),
        ),
        prompt_started_response("k3"),
        Input::Message(json!({ "type": "agent_start" })),
        Input::Message(json!({ "type": "turn_start" })),
        Input::Message(json!({
            "type": "message_start",
            "message": { "role": "assistant", "content": [] }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "thinking_start", "contentIndex": 0 }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "thinking_delta", "contentIndex": 0, "delta": "Thinking..." }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "thinking_end", "contentIndex": 0, "content": "Thinking..." }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_start", "contentIndex": 1 }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_delta", "contentIndex": 1, "delta": "po" }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_delta", "contentIndex": 1, "delta": "ng" }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_end", "contentIndex": 1, "content": "pong" }
        })),
        Input::Message(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "provider": "example",
                "model": "reasoning-model",
                "content": [
                    { "type": "thinking", "thinking": "Thinking..." },
                    { "type": "text", "text": "pong" }
                ],
                "usage": {
                    "input": 241,
                    "output": 19,
                    "cacheRead": 6016,
                    "cacheWrite": 0,
                    "reasoning": 12,
                    "totalTokens": 6276,
                    "cost": { "total": 0.0042 }
                },
                "stopReason": "stop"
            }
        })),
        Input::Message(json!({ "type": "turn_end" })),
        Input::Message(json!({ "type": "agent_end", "willRetry": false })),
        Input::Message(json!({ "type": "agent_settled", "aborted": false })),
        Input::Message(json!({
            "type": "response",
            "id": "k4",
            "command": "get_session_stats",
            "success": true,
            "data": {
                "contextUsage": { "tokens": 6276, "contextWindow": 128_000, "percent": 4.9 },
                "cost": 0.0042
            }
        })),
    ]);

    let outcome = run(&turn, &mut ch).expect("turn should complete");
    assert_eq!(outcome, Outcome::Completed);
    assert_eq!(
        ch.sent_types(),
        vec![
            "get_state",
            "get_available_models",
            "prompt",
            "get_session_stats"
        ]
    );
    // `images` field must be omitted when no images are attached.
    assert!(ch.sent[2].get("images").is_none());

    let mut session_ids = Vec::new();
    let mut reasonings = Vec::new();
    let mut texts = Vec::new();
    let mut usages = Vec::new();
    for ev in &ch.events {
        match ev {
            Event::Session(s) => session_ids.push(s.as_str()),
            Event::Reasoning(r) => reasonings.push(r.as_str()),
            Event::Text(t) => texts.push(t.as_str()),
            Event::Usage(u) => usages.push(u),
            _ => {}
        }
    }
    assert_eq!(session_ids, vec!["pi-sess-1"]);
    assert_eq!(reasonings, vec!["Thinking..."]);
    assert_eq!(texts, vec!["po", "ng"]);
    assert_eq!(usages.len(), 2);
    assert_eq!(usages[0]["totalTokens"], json!(6276));
    assert_eq!(usages[0]["contextWindow"], json!(128_000));
    assert_eq!(usages[0]["model"], json!("example/reasoning-model"));
    assert_eq!(usages[1]["contextTokens"], json!(6276));
}

#[test]
fn rejects_an_acknowledged_model_change_to_another_provider_before_prompt() {
    let mut turn = base_turn();
    turn.model = Some("anthropic/claude-sonnet-4".to_owned());
    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-sess-2", "example", "small-model"),
        models_response(
            "k2",
            json!([{"provider":"anthropic","id":"claude-sonnet-4"}]),
        ),
        ok_response("k3", "set_model"),
        state_response("k4", "pi-sess-2", "another-account", "claude-sonnet-4"),
    ]);
    assert_eq!(run(&turn, &mut ch), Err("model_change_rejected"));
    assert_eq!(
        ch.sent_types(),
        vec![
            "get_state",
            "get_available_models",
            "set_model",
            "get_state"
        ]
    );
}

#[test]
fn applies_requested_model_and_effort_before_prompt() {
    let mut turn = base_turn();
    turn.model = Some("anthropic/claude-sonnet-4".to_owned());
    turn.effort = Some("high".to_owned());

    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-sess-2", "example", "small-model"),
        models_response(
            "k2",
            json!([
                { "provider": "example", "id": "small-model" },
                { "provider": "anthropic", "id": "claude-sonnet-4", "contextWindow": 200_000 }
            ]),
        ),
        ok_response("k3", "set_model"),
        state_response("k4", "pi-sess-2", "anthropic", "claude-sonnet-4"),
        ok_response("k5", "set_thinking_level"),
        prompt_started_response("k6"),
        Input::Message(json!({ "type": "agent_start" })),
        Input::Message(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "done" }],
                "stopReason": "stop"
            }
        })),
        Input::Message(json!({ "type": "agent_settled", "aborted": false })),
        Input::Timeout,
    ]);

    let outcome = run(&turn, &mut ch).expect("turn should complete");
    assert_eq!(outcome, Outcome::Completed);
    assert_eq!(
        ch.sent_types(),
        vec![
            "get_state",
            "get_available_models",
            "set_model",
            "get_state",
            "set_thinking_level",
            "prompt",
            "get_session_stats",
        ]
    );
    assert_eq!(ch.sent[2]["provider"], json!("anthropic"));
    assert_eq!(ch.sent[2]["modelId"], json!("claude-sonnet-4"));
    assert_eq!(ch.sent[4]["level"], json!("high"));

    // Non-streamed fallback text from `message_end` is emitted once.
    let texts: Vec<&str> = ch
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["done"]);
}

#[test]
fn maps_tools_for_current_and_legacy_081_protocol() {
    let turn = base_turn();
    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-tools", "example", "small-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "small-model" }]),
        ),
        // Legacy Pi < 0.99 omits `disposition`.
        ok_response("k3", "prompt"),
        // Interleaved `agent_start` before `get_state` is needed.
        Input::Message(json!({ "type": "agent_start" })),
        // Pi 0.81 legacy `toolcall_start` with `partial.content[0]`.
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": {
                "type": "toolcall_start",
                "contentIndex": 0,
                "partial": {
                    "content": [{ "type": "toolCall", "id": "call_read", "name": "read" }]
                }
            }
        })),
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": {
                "type": "toolcall_end",
                "contentIndex": 0,
                "toolCall": { "id": "call_read", "name": "read", "arguments": { "path": "notes.txt" } }
            }
        })),
        Input::Message(json!({
            "type": "tool_execution_start",
            "toolCallId": "call_read",
            "toolName": "read",
            "args": { "path": "notes.txt" }
        })),
        Input::Message(json!({
            "type": "tool_execution_end",
            "toolCallId": "call_read",
            "toolName": "read",
            "result": { "content": [{ "type": "text", "text": "line 1\nline 2\n" }] },
            "isError": false
        })),
        // Modern Pi `toolcall_start` for bash + update + failed end.
        Input::Message(json!({
            "type": "message_update",
            "assistantMessageEvent": {
                "type": "toolcall_start",
                "contentIndex": 0,
                "id": "call_bash",
                "toolName": "bash"
            }
        })),
        Input::Message(json!({
            "type": "tool_execution_start",
            "toolCallId": "call_bash",
            "toolName": "bash",
            "args": { "command": "wc -l notes.txt" }
        })),
        Input::Message(json!({
            "type": "tool_execution_update",
            "toolCallId": "call_bash",
            "toolName": "bash",
            "partialResult": { "content": [{ "type": "text", "text": "2 notes.txt\n" }] }
        })),
        Input::Message(json!({
            "type": "tool_execution_end",
            "toolCallId": "call_bash",
            "toolName": "bash",
            "result": { "content": [{ "type": "text", "text": "Command failed" }] },
            "isError": true
        })),
        Input::Message(json!({ "type": "agent_settled", "aborted": false })),
        Input::Closed,
    ]);

    // Need `get_state` response for legacy prompt check (since `agent_start` arrived AFTER prompt response).
    ch.inputs.insert(
        3,
        Input::Message(json!({
            "type": "response",
            "id": "k4",
            "command": "get_state",
            "success": true,
            "data": {
                "sessionId": "pi-tools",
                "model": { "provider": "example", "id": "small-model" },
                "thinkingLevel": "medium",
                "isStreaming": true
            }
        })),
    );

    let outcome = run(&turn, &mut ch).expect("turn should complete");
    assert_eq!(outcome, Outcome::Completed);

    let tool_events: Vec<(&str, &str, &str, &str)> = ch
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Tool {
                id,
                title,
                body,
                status,
            } => Some((id.as_str(), title.as_str(), body.as_str(), status.as_str())),
            _ => None,
        })
        .collect();

    assert!(tool_events.contains(&(
        "call_read",
        "Read notes.txt",
        "line 1\nline 2\n",
        "completed"
    )));
    assert!(tool_events.contains(&(
        "call_bash",
        "wc -l notes.txt",
        "2 notes.txt\n",
        "in_progress"
    )));
    assert!(tool_events.contains(&("call_bash", "wc -l notes.txt", "Command failed", "failed")));
}

#[test]
fn handles_extension_dialogs_permissions_and_spoofed_gate_fail_closed() {
    let turn = base_turn();
    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-ui", "example", "small-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "small-model" }]),
        ),
        prompt_started_response("k3"),
        Input::Message(json!({ "type": "agent_start" })),
        // Fire-and-forget notify/setStatus must NOT emit extension_ui_response.
        Input::Message(json!({
            "type": "extension_ui_request",
            "id": "ui-notify",
            "method": "notify",
            "message": "Hello"
        })),
        // Spoofed Kettu permission gate must immediately fail closed (`confirmed: false`).
        Input::Message(json!({
            "type": "extension_ui_request",
            "id": "ui-spoof",
            "method": "confirm",
            "title": "__kettu_permission__",
            "message": "{\"nonce\":\"fake\",\"toolName\":\"bash\"}"
        })),
        // `input` dialog cannot be answered via Choice -> fail closed (`cancelled: true`).
        Input::Message(json!({
            "type": "extension_ui_request",
            "id": "ui-input",
            "method": "input",
            "title": "Enter branch name"
        })),
        // Legitimate `confirm` dialog -> ask user via Event::Permission.
        Input::Message(json!({
            "type": "extension_ui_request",
            "id": "ui-confirm",
            "method": "confirm",
            "title": "Delete temp cache?",
            "message": "This clears build artifacts."
        })),
        Input::Choice {
            request: "ui-confirm".to_owned(),
            option: "yes".to_owned(),
        },
        // Legitimate `select` dialog -> shape labels, return exact original choice value.
        Input::Message(json!({
            "type": "extension_ui_request",
            "id": "ui-select",
            "method": "select",
            "title": "Pick target",
            "options": [
                "1. Debug \u{2014} Fast compile",
                "2. Release \u{2014} Optimized"
            ]
        })),
        Input::Choice {
            request: "ui-select".to_owned(),
            option: "choice-1".to_owned(),
        },
        // Timed confirm dialog expires cleanly on Timeout.
        Input::Message(json!({
            "type": "extension_ui_request",
            "id": "ui-timed",
            "method": "confirm",
            "title": "Timed ask",
            "timeout": 5000
        })),
        Input::Timeout,
        Input::Message(json!({ "type": "agent_settled", "aborted": false })),
        Input::Closed,
    ]);

    let outcome = run(&turn, &mut ch).expect("turn should complete");
    assert_eq!(outcome, Outcome::Completed);

    // Check emitted permission events (spoofed gate & input must NOT emit Permission).
    let perms: Vec<(&str, &str, &Vec<Value>)> = ch
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Permission {
                request,
                title,
                options,
                ..
            } => Some((request.as_str(), title.as_str(), options)),
            _ => None,
        })
        .collect();
    assert_eq!(perms.len(), 3);
    assert_eq!(perms[0].0, "ui-confirm");
    assert_eq!(
        perms[0].2,
        &vec![
            json!({ "id": "yes", "name": "Yes", "kind": "allow_once" }),
            json!({ "id": "no", "name": "No", "kind": "reject_once" }),
        ]
    );
    assert_eq!(perms[1].0, "ui-select");
    assert_eq!(perms[1].2[0]["id"], json!("choice-0"));
    assert_eq!(perms[1].2[0]["name"], json!("Debug"));
    assert_eq!(perms[1].2[0]["description"], json!("Fast compile"));
    assert_eq!(perms[1].2[0]["kind"], json!("allow_once"));
    assert_eq!(perms[1].2[2]["id"], json!("cancel"));
    assert_eq!(perms[1].2[2]["kind"], json!("reject_once"));

    // Check exact `extension_ui_response` frames sent to Pi.
    let ui_responses: Vec<&Value> = ch
        .sent
        .iter()
        .filter(|v| v.get("type").and_then(Value::as_str) == Some("extension_ui_response"))
        .collect();
    assert_eq!(
        ui_responses,
        vec![
            &json!({ "type": "extension_ui_response", "id": "ui-spoof", "confirmed": false }),
            &json!({ "type": "extension_ui_response", "id": "ui-input", "cancelled": true }),
            &json!({ "type": "extension_ui_response", "id": "ui-confirm", "confirmed": true }),
            &json!({ "type": "extension_ui_response", "id": "ui-select", "value": "2. Release \u{2014} Optimized" }),
            &json!({ "type": "extension_ui_response", "id": "ui-timed", "cancelled": true }),
        ]
    );
}

#[test]
fn cancellation_cancels_pending_dialog_before_clear_queue_and_abort() {
    let turn = base_turn();
    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-cancel", "example", "small-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "small-model" }]),
        ),
        prompt_started_response("k3"),
        Input::Message(json!({ "type": "agent_start" })),
        Input::Message(json!({
            "type": "extension_ui_request",
            "id": "ui-block",
            "method": "confirm",
            "title": "Proceed?"
        })),
        Input::Cancel,
        ok_response("k4", "clear_queue"),
        ok_response("k5", "abort"),
        Input::Message(json!({ "type": "agent_settled", "aborted": true })),
    ]);

    let outcome = run(&turn, &mut ch).expect("cancel should settle cleanly");
    assert_eq!(outcome, Outcome::Cancelled);
    assert_eq!(
        ch.sent_types(),
        vec![
            "get_state",
            "get_available_models",
            "prompt",
            "extension_ui_response",
            "clear_queue",
            "abort",
        ]
    );
    assert_eq!(
        ch.sent[3],
        json!({ "type": "extension_ui_response", "id": "ui-block", "cancelled": true })
    );
}

#[test]
fn resume_verifies_session_id_and_aborts_before_prompt_on_mismatch() {
    let mut turn = base_turn();
    turn.resume = Some("expected-sess".to_owned());
    turn.args = vec![
        "--mode".to_owned(),
        "rpc".to_owned(),
        "--session".to_owned(),
        "/tmp/sessions/2026_expected-sess.jsonl".to_owned(),
    ];

    let mut ch = ScriptedChannel::new(vec![state_response(
        "k1",
        "different-sess",
        "example",
        "small-model",
    )]);

    let err = run(&turn, &mut ch).unwrap_err();
    assert_eq!(err, "pi_session_mismatch");
    assert_eq!(ch.sent_types(), vec!["get_state"]);
    assert!(ch.events.is_empty());
}

#[test]
fn preserves_agent_mandated_authentication_and_provider_error_codes() {
    // 1. Handshake with `unknown/unknown` model and empty model list -> `auth_required`.
    let turn = base_turn();
    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-no-auth", "unknown", "unknown"),
        models_response("k2", json!([])),
    ]);
    assert_eq!(run(&turn, &mut ch).unwrap_err(), "auth_required");
    assert_eq!(ch.sent_types(), vec!["get_state", "get_available_models"]);

    // 2. Provider error on `message_end` -> static error code, never retried.
    let mut ch_err = ScriptedChannel::new(vec![
        state_response("k1", "pi-err", "example", "small-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "small-model" }]),
        ),
        prompt_started_response("k3"),
        Input::Message(json!({ "type": "agent_start" })),
        Input::Message(json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [],
                "stopReason": "error",
                "errorMessage": "402: Insufficient Balance"
            }
        })),
        Input::Message(json!({ "type": "agent_settled", "aborted": false })),
    ]);
    assert_eq!(run(&turn, &mut ch_err).unwrap_err(), "pi_turn_failed");
    assert_eq!(
        ch_err
            .sent
            .iter()
            .filter(|v| v.get("type").and_then(Value::as_str) == Some("prompt"))
            .count(),
        1
    );

    // 3. Unauthorized error on `prompt` response -> `auth_required`.
    let mut ch_unauth = ScriptedChannel::new(vec![
        state_response("k1", "pi-unauth", "example", "small-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "small-model" }]),
        ),
        Input::Message(json!({
            "type": "response",
            "id": "k3",
            "command": "prompt",
            "success": false,
            "error": "No API key configured for provider. Run /login"
        })),
    ]);
    assert_eq!(run(&turn, &mut ch_unauth).unwrap_err(), "auth_required");
}

#[test]
fn encodes_valid_images_and_file_links_and_rejects_spoofed_images_before_send() {
    let dir = TempDir::new().expect("temp dir");
    let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
    let png_path = dir.path().join("red.png");
    std::fs::write(&png_path, png_bytes).expect("write png");
    let note_path = dir.path().join("my notes.txt");
    std::fs::write(&note_path, "hello").expect("write note");

    let mut turn = base_turn();
    turn.cwd = dir.path().to_path_buf();
    turn.text = "Inspect these".to_owned();
    turn.images = vec![png_path.clone()];
    turn.files = vec![PathBuf::from("my notes.txt")];

    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-attach", "example", "small-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "small-model" }]),
        ),
        Input::Message(json!({
            "type": "response",
            "id": "k3",
            "command": "prompt",
            "success": true,
            "data": { "disposition": "handled" }
        })),
    ]);

    let outcome = run(&turn, &mut ch).expect("turn with attachments should complete");
    assert_eq!(outcome, Outcome::Completed);
    let sent_prompt = &ch.sent[2];
    let message = sent_prompt["message"].as_str().expect("message string");
    assert!(message.starts_with("Inspect these\n[@my notes.txt](file://"));
    assert!(message.contains("my%20notes.txt)"));
    assert_eq!(
        sent_prompt["images"],
        json!([{
            "type": "image",
            "data": STANDARD.encode(png_bytes),
            "mimeType": "image/png"
        }])
    );

    // Spoofed image (plain text bytes with .png extension) must fail before sending any frame.
    let fake_png = dir.path().join("fake.png");
    std::fs::write(&fake_png, b"not actually a png").expect("write fake");
    turn.images = vec![fake_png];
    let mut ch_bad = ScriptedChannel::new(Vec::new());
    assert_eq!(
        run(&turn, &mut ch_bad).unwrap_err(),
        "unsupported_image_type"
    );
    assert!(ch_bad.sent.is_empty());
}

#[test]
fn closed_channel_mid_turn_never_fakes_success() {
    let turn = base_turn();
    let mut ch = ScriptedChannel::new(vec![
        state_response("k1", "pi-drop", "example", "small-model"),
        models_response(
            "k2",
            json!([{ "provider": "example", "id": "small-model" }]),
        ),
        prompt_started_response("k3"),
        Input::Message(json!({ "type": "agent_start" })),
        Input::Closed,
    ]);

    assert_eq!(run(&turn, &mut ch).unwrap_err(), "pi_closed");
}

#[test]
fn supports_validates_windows_node_runner_argv_and_rejects_batch_shims() {
    let cli_js = r"C:\Users\alice\AppData\Roaming\npm\node_modules\@earendil-works\pi-coding-agent\dist\cli.js";
    let mut turn = base_turn();
    turn.program = PathBuf::from(r"C:\Program Files\nodejs\node.exe");
    turn.cwd = PathBuf::from(r"C:\workspace\demo");
    turn.args = vec![
        cli_js.to_owned(),
        "--mode".to_owned(),
        "rpc".to_owned(),
        "--no-themes".to_owned(),
    ];
    assert!(supports_for_platform(&turn, true));

    // Resume matching --session-id after script path is accepted.
    turn.resume = Some("sess-99".to_owned());
    turn.args.push("--session-id".to_owned());
    turn.args.push("sess-99".to_owned());
    assert!(supports_for_platform(&turn, true));
    turn.resume = None;
    turn.args.truncate(4);

    // Reject node.exe without a script entrypoint or with node runtime flags before script.
    let mut no_script = turn.clone_for_test();
    no_script.args = vec!["--mode".to_owned(), "rpc".to_owned()];
    assert!(!supports_for_platform(&no_script, true));

    let mut node_eval = turn.clone_for_test();
    node_eval.args = vec![
        "--eval".to_owned(),
        "process.exit(0)".to_owned(),
        "--mode".to_owned(),
        "rpc".to_owned(),
    ];
    assert!(!supports_for_platform(&node_eval, true));

    // Reject non-JS, relative, traversal, and device-path scripts under node.exe.
    for bad_script in [
        r"C:\Users\alice\AppData\Roaming\npm\pi.cmd",
        r"dist\cli.js",
        r"C:\npm\..\evil.js",
        r"\\.\pipe\evil.js",
    ] {
        let mut bad = turn.clone_for_test();
        bad.args[0] = bad_script.to_owned();
        assert!(
            !supports_for_platform(&bad, true),
            "script {bad_script:?} must be rejected"
        );
    }

    // Reject positional `--` before `--mode rpc`.
    let mut after_double_dash = turn.clone_for_test();
    after_double_dash.args = vec![
        cli_js.to_owned(),
        "--".to_owned(),
        "--mode".to_owned(),
        "rpc".to_owned(),
    ];
    assert!(!supports_for_platform(&after_double_dash, true));

    // Reject Windows .cmd/.bat shims, direct .js program, and device paths.
    for bad_prog in [
        r"C:\Users\alice\AppData\Roaming\npm\pi.cmd",
        r"C:\Users\alice\AppData\Roaming\npm\pi.bat",
        r"C:\Users\alice\AppData\Roaming\npm\pi.cmd.",
        cli_js,
        r"\\.\pipe\pi",
    ] {
        let mut bad = base_turn();
        bad.program = PathBuf::from(bad_prog);
        bad.cwd = PathBuf::from(r"C:\workspace\demo");
        assert!(
            !supports_for_platform(&bad, true),
            "windows program {bad_prog:?} must be rejected"
        );
    }
}

trait TurnCloneForTest {
    fn clone_for_test(&self) -> Self;
}

impl TurnCloneForTest for Turn {
    fn clone_for_test(&self) -> Self {
        Self {
            agent: self.agent.clone(),
            program: self.program.clone(),
            args: self.args.clone(),
            cwd: self.cwd.clone(),
            resume: self.resume.clone(),
            model: self.model.clone(),
            mode: self.mode.clone(),
            effort: self.effort.clone(),
            text: self.text.clone(),
            images: self.images.clone(),
            files: self.files.clone(),
            environment: Default::default(),
            provider: None,
            mcp_servers: self.mcp_servers.clone(),
        }
    }
}
