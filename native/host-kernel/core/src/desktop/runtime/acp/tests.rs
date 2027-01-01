//! Scripted-channel tests for the pure-Rust ACP stdio JSON-RPC protocol driver.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::{Channel, DriverResult, Event, Input, Outcome, Turn};
use super::{run, supports};

#[test]
fn gateway_effort_suffix_requires_an_offered_base_and_no_exact_model() {
    let offers = |model: &str| model == "vendor/model";
    assert_eq!(
        super::grouped_gateway_model("vendor/model-high", offers),
        Some(("vendor/model", "high"))
    );
    assert_eq!(
        super::grouped_gateway_model("vendor/model-extra", offers),
        None
    );
    assert_eq!(super::grouped_gateway_model("other-high", offers), None);
    assert_eq!(
        super::grouped_gateway_model("vendor/model-high", |_| true),
        None
    );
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

    fn req_id_at(&self, index: usize) -> Value {
        self.sent[index]["id"].clone()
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

fn base_agy_turn() -> Turn {
    Turn {
        agent: "antigravity".to_string(),
        program: PathBuf::from("agy"),
        args: vec!["acp".to_string()],
        cwd: PathBuf::from("/workspace/project"),
        resume: None,
        model: None,
        mode: None,
        effort: None,
        text: "Hello agent".to_string(),
        images: Vec::new(),
        files: Vec::new(),
        environment: Default::default(),
        provider: None,
        mcp_servers: Vec::new(),
    }
}

fn v1_init_response(id: u64, version: &str) -> Input {
    Input::Message(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "protocolVersion": 1,
            "agentInfo": { "name": "agy", "version": version },
            "agentCapabilities": {
                "loadSession": true,
                "sessionCapabilities": { "resume": {} },
                "mcpCapabilities": { "http": true, "sse": false },
                "promptCapabilities": { "image": true, "embeddedContext": true }
            }
        }
    }))
}

#[test]
fn supports_accepts_acp_agents_and_rejects_non_acp_or_widening() {
    let agy = base_agy_turn();
    assert!(supports(&agy));

    let mut agy_added = base_agy_turn();
    agy_added.agent = "antigravity~work".to_string();
    assert!(supports(&agy_added));

    let mut gemini = base_agy_turn();
    gemini.agent = "gemini".to_string();
    gemini.program = PathBuf::from("gemini");
    gemini.args = vec!["--acp".to_string()];
    assert!(supports(&gemini));

    // Wrong args for gemini (`acp` instead of `--acp`).
    gemini.args = vec!["acp".to_string()];
    assert!(!supports(&gemini));

    // Non-ACP harnesses must be rejected.
    for non_acp in [
        "codex",
        "claude-code",
        "pi",
        "deepseek",
        "zcode",
        "external",
    ] {
        let mut t = base_agy_turn();
        t.agent = non_acp.to_string();
        assert!(!supports(&t), "expected {non_acp} to be rejected");
    }

    // OpenCode and Cline require explicit ACP fallback args.
    let mut opencode = base_agy_turn();
    opencode.agent = "opencode".to_string();
    opencode.program = PathBuf::from("opencode");
    opencode.args = vec!["serve".to_string()];
    assert!(!supports(&opencode));
    opencode.args = vec!["acp".to_string()];
    assert!(supports(&opencode));

    let mut cline = base_agy_turn();
    cline.agent = "cline".to_string();
    cline.program = PathBuf::from("cline");
    cline.args = vec![];
    assert!(!supports(&cline));
    cline.args = vec!["--acp".to_string()];
    assert!(supports(&cline));

    // Permission widening: dangerous bypass flag without full-access mode is rejected.
    let mut widened = base_agy_turn();
    widened.args = vec![
        "acp".to_string(),
        "--dangerously-skip-permissions".to_string(),
    ];
    widened.mode = Some("default".to_string());
    assert!(!supports(&widened));

    // Antigravity full access without launch flag delegates (unsupported here).
    let mut missing_flag = base_agy_turn();
    missing_flag.mode = Some("dangerously-skip-permissions".to_string());
    assert!(!supports(&missing_flag));

    // Antigravity full access WITH explicit launch flag is accepted.
    let mut matched_full = base_agy_turn();
    matched_full.args = vec![
        "acp".to_string(),
        "--dangerously-skip-permissions".to_string(),
    ];
    matched_full.mode = Some("dangerously-skip-permissions".to_string());
    assert!(supports(&matched_full));
}

#[test]
fn agy_v1_turn_streams_text_reasoning_tool_permission_and_usage() {
    let mut turn = base_agy_turn();
    turn.mode = Some("accept-edits".to_string());
    turn.model = Some("gemini-pro".to_string());
    turn.effort = Some("high".to_string());

    let mut channel = ScriptedChannel::new(vec![
        // 1. initialize (id=1) -> v1
        v1_init_response(1, "1.6.1"),
        // 2. session/new (id=2)
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "sessionId": "sess-agy-1",
                "configOptions": [
                    {
                        "id": "mode",
                        "category": "mode",
                        "type": "select",
                        "currentValue": "default",
                        "options": [
                            { "value": "default", "name": "Default" },
                            { "value": "accept-edits", "name": "Accept edits" },
                            { "value": "plan", "name": "Plan" }
                        ]
                    },
                    {
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "gemini-flash",
                        "options": [
                            { "value": "gemini-flash", "name": "Flash" },
                            { "value": "gemini-pro", "name": "Pro" }
                        ]
                    },
                    {
                        "id": "thought_level",
                        "category": "thought_level",
                        "type": "select",
                        "currentValue": "medium",
                        "options": [
                            { "value": "low", "name": "Low" },
                            { "value": "medium", "name": "Medium" },
                            { "value": "high", "name": "High" }
                        ]
                    }
                ]
            }
        })),
        // 3. session/set_config_option mode (id=3)
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "configOptions": [
                    {
                        "id": "mode",
                        "category": "mode",
                        "type": "select",
                        "currentValue": "accept-edits",
                        "options": [
                            { "value": "default", "name": "Default" },
                            { "value": "accept-edits", "name": "Accept edits" }
                        ]
                    }
                ]
            }
        })),
        // 4. session/set_config_option model (id=4)
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "result": { "configOptions": [] }
        })),
        // 5. session/set_config_option effort (id=5)
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "result": { "configOptions": [] }
        })),
        // 6. Streaming updates during session/prompt (id=6)
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-agy-1",
                "update": {
                    "sessionUpdate": "agent_thought_chunk",
                    "content": { "type": "text", "text": "Checking files..." }
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-agy-1",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-1",
                    "title": "Run tests",
                    "status": "in_progress",
                    "rawInput": { "command": "cargo test" }
                }
            }
        })),
        // Server-to-client permission request
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-agy-1",
                "toolCall": {
                    "toolCallId": "tc-1",
                    "title": "Run tests",
                    "status": "pending",
                    "rawInput": { "command": "cargo test" }
                },
                "options": [
                    { "optionId": "allow-1", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "reject-1", "name": "Reject", "kind": "reject_once" }
                ]
            }
        })),
        // User approves via Input::Choice
        Input::Choice {
            request: "99".to_string(),
            option: "allow-1".to_string(),
        },
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-agy-1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc-1",
                    "status": "completed",
                    "content": [
                        { "type": "content", "content": { "type": "text", "text": "ok" } }
                    ]
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-agy-1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "All tests pass." }
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 6,
            "result": {
                "stopReason": "end_turn",
                "usage": {
                    "totalTokens": 150,
                    "inputTokens": 100,
                    "outputTokens": 50,
                    "cachedReadTokens": 20
                }
            }
        })),
    ]);

    let outcome = run(&turn, &mut channel).expect("turn should complete");
    assert_eq!(outcome, Outcome::Completed);

    // Verify exact JSON-RPC permission answer sent back to the agent with numeric id 99.
    let perm_reply = channel
        .sent
        .iter()
        .find(|f| f.get("id") == Some(&json!(99)))
        .expect("permission reply sent");
    assert_eq!(
        perm_reply["result"],
        json!({ "outcome": { "outcome": "selected", "optionId": "allow-1" } })
    );

    // Verify emitted events include Session, Reasoning, Tool, Permission with [{id,name,kind}], Text, Usage.
    assert!(
        channel
            .events
            .iter()
            .any(|e| matches!(e, Event::Session(id) if id == "sess-agy-1"))
    );
    assert!(
        channel
            .events
            .iter()
            .any(|e| matches!(e, Event::Reasoning(r) if r == "Checking files..."))
    );
    assert!(channel.events.iter().any(|e| matches!(
        e,
        Event::Permission { request, options, .. }
            if request == "99"
                && options.len() == 2
                && options[0]["id"] == "allow-1"
                && options[0]["kind"] == "allow_once"
                && options[1]["id"] == "reject-1"
                && options[1]["kind"] == "reject_once"
    )));
    assert!(
        channel
            .events
            .iter()
            .any(|e| matches!(e, Event::Text(t) if t == "All tests pass."))
    );
    assert!(channel.events.iter().any(|e| matches!(
        e,
        Event::Usage(u) if u["total"] == 150 && u["input"] == 80 && u["output"] == 50 && u["cacheRead"] == 20
    )));
}

#[test]
fn rejects_unadvertised_mode_before_sending_prompt() {
    let mut turn = base_agy_turn();
    turn.mode = Some("nonexistent-mode".to_string());

    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "sessionId": "sess-1",
                "configOptions": [
                    {
                        "id": "mode",
                        "category": "mode",
                        "type": "select",
                        "currentValue": "default",
                        "options": [
                            { "value": "default", "name": "Default" },
                            { "value": "plan", "name": "Plan" }
                        ]
                    }
                ]
            }
        })),
    ]);

    assert_eq!(run(&turn, &mut channel), Err("unsupported_mode"));
    assert!(
        !channel
            .sent
            .iter()
            .any(|f| f.get("method") == Some(&json!("session/prompt")))
    );
}

#[test]
fn preserves_agent_mandated_auth_required() {
    let turn = base_agy_turn();
    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "error": {
                "code": -32000,
                "message": "Authentication required"
            }
        })),
    ]);

    assert_eq!(run(&turn, &mut channel), Err("auth_required"));
}

#[test]
fn resume_falls_back_from_session_resume_to_muted_session_load() {
    let mut turn = base_agy_turn();
    turn.resume = Some("sess-existing".to_string());

    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        // session/resume (id=2) asks to reload via session/load
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "error": {
                "code": -32603,
                "message": "Failed to read session sess-existing; retry, or load it with session/load"
            }
        })),
        // Historical replay during session/load (id=3) MUST NOT emit as live turn text
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-existing",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Old replayed text" }
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "configOptions": [] }
        })),
        // Live turn output during session/prompt (id=4)
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-existing",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Fresh reply" }
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "result": { "stopReason": "end_turn" }
        })),
    ]);

    assert_eq!(run(&turn, &mut channel), Ok(Outcome::Completed));
    assert_eq!(channel.sent[1]["method"], "session/resume");
    assert_eq!(channel.sent[2]["method"], "session/load");
    assert_eq!(channel.sent[3]["method"], "session/prompt");

    let texts: Vec<&str> = channel
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["Fresh reply"]);
}

#[test]
fn cancellation_cancels_pending_permission_and_notifies_session_cancel() {
    let turn = base_agy_turn();
    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-cancel", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": "perm-rpc-1",
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-cancel",
                "toolCall": { "toolCallId": "tc-2", "title": "Delete file" },
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
                ]
            }
        })),
        Input::Cancel,
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "stopReason": "cancelled" }
        })),
    ]);

    assert_eq!(run(&turn, &mut channel), Ok(Outcome::Cancelled));

    let perm_cancel = channel
        .sent
        .iter()
        .find(|f| f.get("id") == Some(&json!("perm-rpc-1")))
        .expect("pending permission cancelled");
    assert_eq!(
        perm_cancel["result"],
        json!({ "outcome": { "outcome": "cancelled" } })
    );

    let cancel_notif = channel
        .sent
        .iter()
        .find(|f| f.get("method") == Some(&json!("session/cancel")))
        .expect("session/cancel sent");
    assert!(cancel_notif.get("id").is_none());
    assert_eq!(cancel_notif["params"]["sessionId"], "sess-cancel");
}

#[test]
fn rejects_forged_permission_option_and_never_widens() {
    let turn = base_agy_turn();
    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-perm", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-perm",
                "toolCall": { "toolCallId": "tc-1", "title": "Edit" },
                "options": [
                    { "optionId": "allow_once_id", "name": "Allow", "kind": "allow_once" }
                ]
            }
        })),
        Input::Choice {
            request: "7".to_string(),
            option: "forged_allow_always".to_string(),
        },
    ]);

    assert_eq!(run(&turn, &mut channel), Err("invalid_permission_choice"));
    let reply = channel
        .sent
        .iter()
        .find(|f| f.get("id") == Some(&json!(7)))
        .expect("cancelled reply sent");
    assert_eq!(
        reply["result"],
        json!({ "outcome": { "outcome": "cancelled" } })
    );
}

#[test]
fn acp_v2_negotiation_and_idle_state_update_completion() {
    let mut turn = base_agy_turn();
    turn.agent = "fake-agent".to_string();
    turn.program = PathBuf::from("fake-agent");
    turn.args = Vec::new();

    let mut channel = ScriptedChannel::new(vec![
        // Dual probe accepted as ACP v2
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": 2,
                "info": { "name": "fake-agent", "version": "2.0.0" },
                "capabilities": {
                    "session": { "resume": {} },
                    "prompt": { "image": false, "embeddedContext": false }
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "v2-sess-1", "configOptions": [] }
        })),
        // v2 session/prompt returns messageId immediately
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "messageId": "msg-1" }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "v2-sess-1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "v2 delta" }
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "v2-sess-1",
                "update": {
                    "sessionUpdate": "state_update",
                    "state": {
                        "state": "idle",
                        "stopReason": "end_turn",
                        "usage": { "totalTokens": 30, "inputTokens": 20, "outputTokens": 10 }
                    }
                }
            }
        })),
    ]);

    assert_eq!(run(&turn, &mut channel), Ok(Outcome::Completed));
    assert_eq!(channel.req_id_at(0), json!(1));
    assert!(
        channel
            .events
            .iter()
            .any(|e| matches!(e, Event::Text(t) if t == "v2 delta"))
    );
    assert!(channel.events.iter().any(|e| matches!(
        e,
        Event::Usage(u) if u["total"] == 30 && u["input"] == 20 && u["output"] == 10
    )));
}

#[test]
fn sends_bounded_images_and_files_and_rejects_unsupported_images() {
    let dir = tempfile::tempdir().expect("tempdir");
    let png_path = dir.path().join("sample.png");
    let png_bytes = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
    std::fs::write(&png_path, png_bytes).expect("write png");

    let txt_path = dir.path().join("notes.txt");
    std::fs::write(&txt_path, "hello file").expect("write txt");

    // 1. Agent without image capability rejects before opening session.
    let mut no_img_turn = base_agy_turn();
    no_img_turn.images = vec![png_path.clone()];
    let mut ch_reject = ScriptedChannel::new(vec![Input::Message(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "protocolVersion": 1,
            "agentInfo": { "name": "agy", "version": "1.6.1" },
            "agentCapabilities": {
                "promptCapabilities": { "image": false, "embeddedContext": false }
            }
        }
    }))]);
    assert_eq!(run(&no_img_turn, &mut ch_reject), Err("images_unsupported"));
    assert_eq!(ch_reject.sent.len(), 1); // Only initialize was sent.

    // 2. Agent with image + embeddedContext receives image base64 and embedded text resource.
    let mut ok_turn = base_agy_turn();
    ok_turn.images = vec![png_path];
    ok_turn.files = vec![txt_path];
    let mut ch_ok = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-media", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "stopReason": "end_turn" }
        })),
    ]);
    assert_eq!(run(&ok_turn, &mut ch_ok), Ok(Outcome::Completed));
    let prompt_blocks = ch_ok.sent[2]["params"]["prompt"]
        .as_array()
        .expect("prompt blocks");
    assert_eq!(prompt_blocks.len(), 3);
    assert_eq!(prompt_blocks[0]["type"], "text");
    assert_eq!(prompt_blocks[1]["type"], "image");
    assert_eq!(prompt_blocks[1]["mimeType"], "image/png");
    assert_eq!(prompt_blocks[2]["type"], "resource");
    assert_eq!(prompt_blocks[2]["resource"]["text"], "hello file");
}

#[test]
fn enforces_agy_minimum_version_and_invalid_model_guard() {
    // Old agy version rejected on initialize before opening a session.
    let turn = base_agy_turn();
    let mut ch_old = ScriptedChannel::new(vec![v1_init_response(1, "1.5.8")]);
    assert_eq!(run(&turn, &mut ch_old), Err("unsupported_agent_version"));
    assert_eq!(ch_old.sent.len(), 1);

    // Invalid placeholder model rejected in preflight before any RPC.
    let mut bad_model = base_agy_turn();
    bad_model.model = Some("MODEL_PLACEHOLDER_M532".to_string());
    let mut ch_model = ScriptedChannel::new(vec![]);
    assert_eq!(run(&bad_model, &mut ch_model), Err("invalid_model"));
    assert!(ch_model.sent.is_empty());
}

#[test]
fn dual_probe_error_falls_back_to_strict_v1_and_legacy_set_mode_and_set_model() {
    let mut turn = base_agy_turn();
    turn.agent = "hermes".to_string();
    turn.program = PathBuf::from("hermes");
    turn.args = vec!["acp".to_string()];
    turn.mode = Some("plan".to_string());
    turn.model = Some("hermes-4".to_string());

    let mut channel = ScriptedChannel::new(vec![
        // Dual probe (id=1) rejected with invalid params by legacy v1 agent
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "error": { "code": -32602, "message": "unknown field capabilities" }
        })),
        // Strict v1 retry (id=2) succeeds
        v1_init_response(2, "1.0.0"),
        // session/new (id=3) returns legacy modes & models
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "sessionId": "sess-legacy",
                "modes": {
                    "currentModeId": "ask",
                    "availableModes": [
                        { "id": "ask", "name": "Ask" },
                        { "id": "plan", "name": "Plan" }
                    ]
                },
                "models": {
                    "currentModelId": "hermes-3",
                    "availableModels": [
                        { "modelId": "hermes-3", "name": "Hermes 3" },
                        { "modelId": "hermes-4", "name": "Hermes 4" }
                    ]
                }
            }
        })),
        // session/set_mode (id=4)
        Input::Message(json!({ "jsonrpc": "2.0", "id": 4, "result": {} })),
        // session/set_model (id=5)
        Input::Message(json!({ "jsonrpc": "2.0", "id": 5, "result": {} })),
        // session/prompt (id=6)
        Input::Message(
            json!({ "jsonrpc": "2.0", "id": 6, "result": { "stopReason": "end_turn" } }),
        ),
    ]);

    assert_eq!(run(&turn, &mut channel), Ok(Outcome::Completed));
    assert_eq!(channel.sent[0]["method"], "initialize");
    assert_eq!(channel.sent[0]["params"]["protocolVersion"], 2);
    assert_eq!(channel.sent[1]["method"], "initialize");
    assert_eq!(channel.sent[1]["params"]["protocolVersion"], 1);
    assert_eq!(channel.sent[3]["method"], "session/set_mode");
    assert_eq!(channel.sent[3]["params"]["modeId"], "plan");
    assert_eq!(channel.sent[4]["method"], "session/set_model");
    assert_eq!(channel.sent[4]["params"]["modelId"], "hermes-4");
}

#[test]
fn agy_full_access_holds_default_mode_and_never_auto_grants_permission() {
    let mut turn = base_agy_turn();
    turn.args = vec![
        "acp".to_string(),
        "--dangerously-skip-permissions".to_string(),
    ];
    turn.mode = Some("dangerously-skip-permissions".to_string());

    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        // Session opens in plan mode; driver must hold underlying mode at `default`.
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "sessionId": "sess-full",
                "configOptions": [
                    {
                        "id": "mode",
                        "category": "mode",
                        "type": "select",
                        "currentValue": "plan",
                        "options": [
                            { "value": "default", "name": "Default" },
                            { "value": "plan", "name": "Plan" }
                        ]
                    }
                ]
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "configOptions": [
                    {
                        "id": "mode",
                        "category": "mode",
                        "type": "select",
                        "currentValue": "default",
                        "options": [
                            { "value": "default", "name": "Default" },
                            { "value": "plan", "name": "Plan" }
                        ]
                    }
                ]
            }
        })),
        // Even with full access flag, if agent asks permission, driver MUST surface Event::Permission
        // and wait for explicit Input::Choice rather than auto-granting.
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 50,
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-full",
                "toolCall": { "toolCallId": "tc-50", "title": "Confirm" },
                "options": [
                    { "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" },
                    { "optionId": "reject-once", "name": "Reject", "kind": "reject_once" }
                ]
            }
        })),
        Input::Choice {
            request: "50".to_string(),
            option: "reject-once".to_string(),
        },
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "result": { "stopReason": "end_turn" }
        })),
    ]);

    assert_eq!(run(&turn, &mut channel), Ok(Outcome::Completed));
    assert_eq!(channel.sent[2]["method"], "session/set_config_option");
    assert_eq!(channel.sent[2]["params"]["value"], "default");
    let perm_reply = channel
        .sent
        .iter()
        .find(|f| f.get("id") == Some(&json!(50)))
        .expect("explicit choice sent");
    assert_eq!(
        perm_reply["result"],
        json!({ "outcome": { "outcome": "selected", "optionId": "reject-once" } })
    );
}

#[test]
fn forwards_explicit_mcp_servers_only_and_rejects_unsupported_transport() {
    // 1. Empty mcp_servers never invents tools.
    let turn_empty = base_agy_turn();
    let mut ch_empty = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-mcp-0", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "stopReason": "end_turn" }
        })),
    ]);
    assert_eq!(run(&turn_empty, &mut ch_empty), Ok(Outcome::Completed));
    assert_eq!(ch_empty.sent[1]["params"]["mcpServers"], json!([]));

    // 2. Explicit stdio + HTTP servers forwarded to agy >= 1.5.9 even when mcpCapabilities omitted.
    let mut turn_http = base_agy_turn();
    turn_http.mcp_servers = vec![json!({
        "type": "http",
        "name": "local-api",
        "url": "http://127.0.0.1:9000/mcp",
        "headers": [{ "name": "X-Test", "value": "1" }]
    })];
    let mut ch_http = ScriptedChannel::new(vec![
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": 1,
                "agentInfo": { "name": "agy", "version": "1.5.9" },
                "agentCapabilities": {}
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-mcp-1", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "stopReason": "end_turn" }
        })),
    ]);
    assert_eq!(run(&turn_http, &mut ch_http), Ok(Outcome::Completed));
    assert_eq!(
        ch_http.sent[1]["params"]["mcpServers"][0]["name"],
        "local-api"
    );

    // 3. Unsupported SSE transport rejected before session/new.
    let mut turn_sse = base_agy_turn();
    turn_sse.mcp_servers = vec![json!({
        "type": "sse",
        "name": "legacy-sse",
        "url": "http://127.0.0.1:9000/sse"
    })];
    let mut ch_sse = ScriptedChannel::new(vec![v1_init_response(1, "1.6.1")]);
    assert_eq!(
        run(&turn_sse, &mut ch_sse),
        Err("unsupported_mcp_transport")
    );
    assert_eq!(ch_sse.sent.len(), 1);
}

#[test]
fn cancels_cross_session_permission_and_redacts_secrets_in_tool_detail() {
    let turn = base_agy_turn();
    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-main", "configOptions": [] }
        })),
        // Permission request for a different session must be cancelled immediately without emitting.
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-other",
                "toolCall": { "toolCallId": "tc-other", "title": "Other" },
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" }
                ]
            }
        })),
        // Tool call with credential fields in rawInput must redact secret values.
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "sess-main",
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc-sec",
                    "title": "API call",
                    "status": "in_progress",
                    "rawInput": {
                        "endpoint": "https://api.example.com",
                        "api_key": "sk-super-secret-value",
                        "authorization": "Bearer secret-token"
                    }
                }
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "stopReason": "end_turn" }
        })),
    ]);

    assert_eq!(run(&turn, &mut channel), Ok(Outcome::Completed));
    let other_reply = channel
        .sent
        .iter()
        .find(|f| f.get("id") == Some(&json!(77)))
        .expect("cross-session permission cancelled");
    assert_eq!(
        other_reply["result"],
        json!({ "outcome": { "outcome": "cancelled" } })
    );
    assert!(
        !channel
            .events
            .iter()
            .any(|e| matches!(e, Event::Permission { .. }))
    );

    let tool_body = channel
        .events
        .iter()
        .find_map(|e| match e {
            Event::Tool { id, body, .. } if id == "tc-sec" => Some(body.as_str()),
            _ => None,
        })
        .expect("tool event emitted");
    assert!(!tool_body.contains("sk-super-secret-value"));
    assert!(!tool_body.contains("Bearer secret-token"));
    assert!(tool_body.contains("[redacted]"));
}

#[test]
fn does_not_retry_after_prompt_error() {
    let turn = base_agy_turn();
    let mut channel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-err", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "error": { "code": -32603, "message": "Internal model error" }
        })),
    ]);

    let result = run(&turn, &mut channel);
    assert_eq!(result, Err("agent_error"));
    let prompt_count = channel
        .sent
        .iter()
        .filter(|f| f.get("method") == Some(&json!("session/prompt")))
        .count();
    assert_eq!(prompt_count, 1);
}

#[test]
fn detects_deveco_signed_out_and_unauthenticated_status_notification() {
    // 1. DevEco Code returns empty model choices when signed out.
    let mut deveco = base_agy_turn();
    deveco.agent = "deveco".to_string();
    deveco.program = PathBuf::from("deveco");
    deveco.args = vec!["acp".to_string()];

    let mut ch_deveco = ScriptedChannel::new(vec![
        v1_init_response(1, "0.3.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {
                "sessionId": "deveco-1",
                "configOptions": [
                    {
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "",
                        "options": []
                    }
                ]
            }
        })),
    ]);
    assert_eq!(run(&deveco, &mut ch_deveco), Err("auth_required"));

    // 2. Push notification `auth/status_update` with `unauthenticated` before prompt.
    let turn = base_agy_turn();
    let mut ch_unauth = ScriptedChannel::new(vec![
        Input::Message(json!({
            "jsonrpc": "2.0",
            "method": "auth/status_update",
            "params": { "state": "unauthenticated", "accounts": [] }
        })),
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-unauth", "configOptions": [] }
        })),
    ]);
    assert_eq!(run(&turn, &mut ch_unauth), Err("auth_required"));
}

#[test]
fn handles_parallel_permissions_out_of_order_and_timeout() {
    // 1. Parallel permissions answered out of order.
    let turn = base_agy_turn();
    let mut ch_parallel = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-par", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": "p1",
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-par",
                "toolCall": { "toolCallId": "tc-1", "title": "First" },
                "options": [{ "optionId": "ok1", "name": "Allow", "kind": "allow_once" }]
            }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": "p2",
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-par",
                "toolCall": { "toolCallId": "tc-2", "title": "Second" },
                "options": [{ "optionId": "no2", "name": "Reject", "kind": "reject_once" }]
            }
        })),
        Input::Choice {
            request: "p2".to_string(),
            option: "no2".to_string(),
        },
        Input::Choice {
            request: "p1".to_string(),
            option: "ok1".to_string(),
        },
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "stopReason": "end_turn" }
        })),
    ]);
    assert_eq!(run(&turn, &mut ch_parallel), Ok(Outcome::Completed));
    assert_eq!(
        ch_parallel
            .sent
            .iter()
            .find(|f| f.get("id") == Some(&json!("p2")))
            .unwrap()["result"]["outcome"]["optionId"],
        "no2"
    );
    assert_eq!(
        ch_parallel
            .sent
            .iter()
            .find(|f| f.get("id") == Some(&json!("p1")))
            .unwrap()["result"]["outcome"]["optionId"],
        "ok1"
    );

    // 2. Timeout cancels pending permission and returns Err("timeout").
    let mut ch_timeout = ScriptedChannel::new(vec![
        v1_init_response(1, "1.6.1"),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "sessionId": "sess-to", "configOptions": [] }
        })),
        Input::Message(json!({
            "jsonrpc": "2.0",
            "id": 88,
            "method": "session/request_permission",
            "params": {
                "sessionId": "sess-to",
                "toolCall": { "toolCallId": "tc-to", "title": "Wait" },
                "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
            }
        })),
        Input::Timeout,
    ]);
    assert_eq!(run(&turn, &mut ch_timeout), Err("timeout"));
    assert_eq!(
        ch_timeout
            .sent
            .iter()
            .find(|f| f.get("id") == Some(&json!(88)))
            .unwrap()["result"],
        json!({ "outcome": { "outcome": "cancelled" } })
    );
}
