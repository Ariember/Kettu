//! Focused behavioral tests for streaming GPUI thread projection.

use super::super::map_thread_entries;
use super::*;

#[test]
fn local_browser_consent_requires_an_explicit_bound_choice() {
    let mut entry = json!({
        "description":"https://example.test",
        "permission":{"requestId":"url-0123456789abcdef0123456789abcdef","options":[
            {"id":"open_browser_once","name":"Open in browser","kind":"allow_once"},
            {"id":"decline","name":"Decline","kind":"reject_once"}
        ]}
    });
    let project = |entry: &Value| {
        map_pending_permission_tool(
            "session",
            "entry",
            "anchor",
            entry.as_object().unwrap(),
            "other",
            "Open link from provider",
            &[],
            &[],
        )
    };
    let card = project(&entry).unwrap();
    assert_eq!(
        card["authorization"],
        json!({"server":"provider","origin":"https://example.test","canOpen":true})
    );
    assert!(card.get("quickActions").is_none());
    assert_eq!(card["binding"].as_str().unwrap().len(), 64);
    entry["description"] = json!("https://example.test/?secret");
    assert!(project(&entry).is_err());
    entry["description"] = json!("https://example.test");
    entry["permission"]["options"][0]["kind"] = json!("allow_always");
    assert!(project(&entry).is_err());
}

/// Mirrors GPUI's `RemoteSession::apply_thread` and `stream::validate_append`
/// invariants so every emitted frame is validated end-to-end.
struct GpuiReplica {
    id: usize,
    epoch: u32,
    messages: Vec<Value>,
    running: bool,
    more: bool,
    status: Option<String>,
}

impl GpuiReplica {
    fn with_prior(id: usize, epoch: u32, prior: Vec<Value>, more: bool) -> Self {
        Self {
            id,
            epoch,
            messages: prior,
            running: false,
            more,
            status: Some("ready".to_owned()),
        }
    }

    fn apply_frame(&mut self, frame: &Value) {
        let obj = frame.as_object().expect("thread frame must be object");
        assert_eq!(obj.get("v"), Some(&json!(1)));
        assert_eq!(obj.get("op"), Some(&json!("thread")));
        assert_eq!(obj.get("id"), Some(&json!(self.id)));
        assert_eq!(obj.get("epoch"), Some(&json!(self.epoch)));
        assert_eq!(obj.get("queue"), Some(&json!([])));
        assert_eq!(obj.get("paused"), Some(&json!(false)));

        let info = obj
            .get("info")
            .and_then(Value::as_object)
            .expect("live frame must include info");
        let status = info
            .get("status")
            .and_then(Value::as_str)
            .expect("live frame must include info.status");
        self.status = Some(status.to_owned());

        let from = obj
            .get("from")
            .and_then(Value::as_u64)
            .expect("frame must have from") as usize;
        let rows = obj
            .get("messages")
            .and_then(Value::as_array)
            .expect("frame must have messages");
        let running = obj
            .get("running")
            .and_then(Value::as_bool)
            .expect("frame must have running");
        let more = obj
            .get("more")
            .and_then(Value::as_bool)
            .expect("frame must have more");

        assert!(
            from <= self.messages.len(),
            "from ({from}) must not exceed current len ({})",
            self.messages.len()
        );

        if let Some(append) = obj.get("append") {
            let app = append.as_object().expect("append must be object");
            // ThreadAppend uses deny_unknown_fields with exact 5 keys.
            for key in app.keys() {
                assert!(
                    matches!(
                        key.as_str(),
                        "index" | "kind" | "anchor" | "baseBytes" | "text"
                    ),
                    "unexpected append field: {key}"
                );
            }
            let index = app["index"].as_u64().unwrap() as usize;
            let kind = app["kind"].as_str().unwrap();
            let anchor = app["anchor"].as_str().unwrap();
            let base_bytes = app["baseBytes"].as_u64().unwrap() as usize;
            let delta = app["text"].as_str().unwrap();

            assert!(!delta.is_empty(), "append text must be non-empty");
            assert!(
                index < from,
                "append index ({index}) must be strictly less than from ({from})"
            );
            let target = self.messages[index]
                .as_object_mut()
                .expect("append target must be object");
            assert_eq!(target.get("anchor").and_then(Value::as_str), Some(anchor));

            match kind {
                "assistant" => {
                    assert_eq!(
                        target.get("kind").and_then(Value::as_str),
                        Some("assistant")
                    );
                    let body = target
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap()
                        .to_owned();
                    assert_eq!(
                        body.len(),
                        base_bytes,
                        "assistant baseBytes must match UTF-8 byte length"
                    );
                    target.insert("text".to_owned(), Value::String(format!("{body}{delta}")));
                }
                "thinking" => {
                    assert_eq!(target.get("kind").and_then(Value::as_str), Some("tool"));
                    assert_eq!(
                        target.get("title").and_then(Value::as_str),
                        Some("Thinking")
                    );
                    assert!(
                        target.get("info").is_none(),
                        "thinking append target must have no tool info"
                    );
                    let body = target
                        .get("body")
                        .and_then(Value::as_str)
                        .unwrap()
                        .to_owned();
                    assert_eq!(
                        body.len(),
                        base_bytes,
                        "thinking baseBytes must match UTF-8 byte length"
                    );
                    target.insert("body".to_owned(), Value::String(format!("{body}{delta}")));
                }
                other => panic!("unexpected append kind: {other}"),
            }
        }

        self.messages.truncate(from);
        self.messages.extend(rows.iter().cloned());
        self.running = running;
        self.more = more;
    }
}

#[test]
fn roundtrip_full_native_turn_matches_history_projection_and_uses_utf8_appends() {
    let session = "sess-live-1";
    let prior = vec![
        json!({ "kind": "user", "text": "older prompt", "anchor": message_anchor(session, "e:0") }),
        json!({ "kind": "assistant", "text": "older reply", "anchor": message_anchor(session, "e:0b") }),
    ];
    let base = prior.len();
    let mut replica = GpuiReplica::with_prior(3, 7, prior.clone(), true);
    let mut proj = Projection::new(session, 3, 7, base, true);
    proj.set_model(Some("astra"), Some("high"));

    let user = json!({
        "kind": "user",
        "id": "e:1",
        "content": [{ "type": "text", "text": "Explain UTF-8" }],
        "at": 1_000,
    });
    let f1 = proj.apply(vec![user.clone()], true).unwrap().unwrap();
    assert_eq!(f1["from"], base);
    assert!(f1.get("append").is_none());
    assert_eq!(f1["info"]["status"], "running");
    assert_eq!(f1["info"]["model"], "astra");
    assert_eq!(f1["info"]["effort"], "high");
    assert_eq!(f1["more"], true);
    replica.apply_frame(&f1);
    assert!(replica.running);
    assert!(replica.more);
    assert_eq!(replica.messages.len(), base + 1);

    // Repeating identical state returns Ok(None).
    assert_eq!(proj.apply(vec![user.clone()], true).unwrap(), None);
    assert_eq!(proj.apply(vec![], true).unwrap(), None);

    // Multi-byte UTF-8 thought streams incrementally via append.
    let thought_1 = json!({
        "kind": "thought",
        "id": "e:2",
        "markdown": "先分析",
        "streaming": true,
    });
    let f2 = proj.apply(vec![thought_1], true).unwrap().unwrap();
    assert_eq!(f2["info"]["effort"], "high");
    assert_eq!(f2["from"], base + 1);
    assert!(f2.get("append").is_none());
    replica.apply_frame(&f2);

    let thought_2 = json!({
        "kind": "thought",
        "id": "e:2",
        "markdown": "先分析：🚀 UTF-8",
        "streaming": true,
    });
    let f3 = proj.apply(vec![thought_2], true).unwrap().unwrap();
    assert_eq!(f3["from"], base + 2);
    assert_eq!(f3["messages"], json!([]));
    assert_eq!(
        f3["append"],
        json!({
            "index": base + 1,
            "kind": "thinking",
            "anchor": message_anchor(session, "e:2"),
            "baseBytes": "先分析".len(),
            "text": "：🚀 UTF-8",
        })
    );
    replica.apply_frame(&f3);

    // Closing the thought with identical text plus opening a tool only sends the new tool row.
    let thought_closed = json!({
        "kind": "thought",
        "id": "e:2",
        "markdown": "先分析：🚀 UTF-8",
        "streaming": false,
        "durationMs": 42,
    });
    let tool_running = json!({
        "kind": "tool",
        "id": "e:3",
        "title": "Run cargo test",
        "toolKind": "execute",
        "status": "in_progress",
        "content": [],
        "locations": [],
        "permission": null,
        "permissionResult": null,
    });
    let f4 = proj
        .apply(vec![thought_closed.clone(), tool_running], true)
        .unwrap()
        .unwrap();
    assert_eq!(f4["from"], base + 2);
    assert!(f4.get("append").is_none());
    assert_eq!(f4["messages"].as_array().unwrap().len(), 1);
    assert_eq!(f4["messages"][0]["info"]["status"], "in_progress");
    assert_eq!(f4["messages"][0]["body"], "Running...");
    replica.apply_frame(&f4);

    // Tool completes with diff output.
    let tool_done = json!({
        "kind": "tool",
        "id": "e:3",
        "title": "Edit lib.rs",
        "toolKind": "edit",
        "status": "completed",
        "content": [{
            "type": "diff",
            "path": "src/lib.rs",
            "oldText": "fn a() {}\n",
            "newText": "fn a() {}\nfn b() {}\n",
        }],
        "locations": [{ "path": "src/lib.rs", "line": 1 }],
        "permission": null,
        "permissionResult": null,
    });
    let f5 = proj.apply(vec![tool_done.clone()], true).unwrap().unwrap();
    assert_eq!(f5["from"], base + 2);
    assert_eq!(f5["messages"][0]["info"]["status"], "completed");
    assert_eq!(f5["messages"][0]["info"]["changes"][0]["additions"], 1);
    replica.apply_frame(&f5);

    // Pending permission request transitions status to awaiting_permission.
    let perm_pending = json!({
        "kind": "tool",
        "id": "e:4",
        "title": "Run git status",
        "toolKind": "execute",
        "status": "pending",
        "description": "git status --short",
        "content": [],
        "locations": [],
        "permission": {
            "requestId": "req-1",
            "options": [
                { "id": "allow", "name": "Allow once", "kind": "allow_once" },
                { "id": "deny", "name": "Deny", "kind": "reject_once" }
            ]
        },
        "permissionResult": null,
    });
    let f6 = proj.apply(vec![perm_pending], true).unwrap().unwrap();
    assert_eq!(f6["from"], base + 3);
    assert_eq!(f6["info"]["status"], "awaiting_permission");
    let card = &f6["messages"][0];
    assert_eq!(card["kind"], "permission");
    assert_eq!(card["entry"], "e:4");
    assert_eq!(card["request"], "req-1");
    assert_eq!(card["approved"], Value::Null);
    assert_eq!(card["risk"], "risky");
    assert_eq!(card["quickActions"], true);
    assert_eq!(card["binding"].as_str().unwrap().len(), 64);
    let binding = card["binding"].as_str().unwrap();
    assert!(proj.permits("e:4", "req-1", binding, "allow"));
    assert!(!proj.permits("e:4", "req-1", "stale", "allow"));
    assert!(!proj.permits("e:4", "other", binding, "allow"));
    assert!(!proj.permits("e:4", "req-1", binding, "invalid"));
    assert_eq!(card["options"].as_array().unwrap().len(), 2);
    replica.apply_frame(&f6);

    // Answering the permission settles the card and restores running status.
    let perm_answered = json!({
        "kind": "tool",
        "id": "e:4",
        "title": "Run git status",
        "toolKind": "execute",
        "status": "completed",
        "description": "git status --short",
        "content": [],
        "locations": [],
        "permission": null,
        "permissionResult": {
            "optionId": "allow",
            "kind": "allow_once",
            "name": "Allow once",
        },
    });
    let f7 = proj
        .apply(vec![perm_answered.clone()], true)
        .unwrap()
        .unwrap();
    assert_eq!(f7["from"], base + 3);
    assert_eq!(f7["info"]["status"], "running");
    assert_eq!(f7["messages"][0]["approved"], true);
    assert_eq!(f7["messages"][0]["result"], "allow_once");
    assert_eq!(f7["messages"][0]["answer"], "Allow once");
    assert!(f7["messages"][0].get("binding").is_none());
    replica.apply_frame(&f7);

    // Assistant reply streams multi-byte UTF-8 via incremental appends.
    let agent_1 = json!({
        "kind": "agent",
        "id": "e:5",
        "markdown": "Hello ",
        "attachments": [],
        "streaming": true,
        "at": 1_500,
    });
    let f8 = proj.apply(vec![agent_1], true).unwrap().unwrap();
    assert_eq!(f8["from"], base + 4);
    assert!(f8.get("append").is_none());
    replica.apply_frame(&f8);

    let agent_2 = json!({
        "kind": "agent",
        "id": "e:5",
        "markdown": "Hello 世界",
        "attachments": [],
        "streaming": true,
        "at": 1_500,
    });
    let f9 = proj.apply(vec![agent_2], true).unwrap().unwrap();
    assert_eq!(f9["from"], base + 5);
    assert_eq!(f9["messages"], json!([]));
    assert_eq!(
        f9["append"],
        json!({
            "index": base + 4,
            "kind": "assistant",
            "anchor": message_anchor(session, "e:5"),
            "baseBytes": "Hello ".len(),
            "text": "世界",
        })
    );
    replica.apply_frame(&f9);

    let agent_3 = json!({
        "kind": "agent",
        "id": "e:5",
        "markdown": "Hello 世界 🚀\u{2028}é",
        "attachments": [],
        "streaming": true,
        "at": 1_500,
    });
    let f10 = proj.apply(vec![agent_3], true).unwrap().unwrap();
    assert_eq!(f10["from"], base + 5);
    assert_eq!(f10["messages"], json!([]));
    assert_eq!(
        f10["append"],
        json!({
            "index": base + 4,
            "kind": "assistant",
            "anchor": message_anchor(session, "e:5"),
            "baseBytes": "Hello 世界".len(),
            "text": " 🚀\u{2028}é",
        })
    );
    replica.apply_frame(&f10);

    // Finish turn with settled agent + turn_end with usage.
    let agent_done = json!({
        "kind": "agent",
        "id": "e:5",
        "markdown": "Hello 世界 🚀\u{2028}é",
        "attachments": [],
        "streaming": false,
        "at": 1_500,
    });
    let turn_end = json!({
        "kind": "turn_end",
        "id": "e:6",
        "stopReason": "end_turn",
        "durationMs": 750,
        "after": "e:5",
        "usage": {
            "models": [{
                "model": "gpt-5.4",
                "input": 100,
                "output": 40,
                "cacheRead": 20,
                "cacheWrite": 0,
                "costUsd": 0.01
            }],
            "costUsd": 0.01
        }
    });
    proj.set_model(Some("gpt-5.4"), Some("medium"));
    let f11 = proj
        .apply(vec![agent_done.clone(), turn_end.clone()], false)
        .unwrap()
        .unwrap();
    assert_eq!(f11["from"], base + 4);
    assert!(f11.get("append").is_none());
    assert_eq!(f11["running"], false);
    assert_eq!(f11["info"]["status"], "ready");
    assert_eq!(f11["info"]["model"], "gpt-5.4");
    assert_eq!(f11["info"]["effort"], "medium");
    assert_eq!(f11["messages"][0]["turnEnd"]["stopReason"], "end_turn");
    assert_eq!(f11["messages"][0]["turnEnd"]["durationMs"], 750.0);
    replica.apply_frame(&f11);
    assert!(!replica.running);
    assert!(replica.more);

    // Prior prefix was never touched; new turn messages match history.rs projection exactly.
    assert_eq!(&replica.messages[..base], &prior[..]);
    let settled_entries = vec![
        user,
        thought_closed,
        tool_done,
        perm_answered,
        agent_done,
        turn_end,
    ];
    let (expected_turn, _, _) =
        map_thread_entries(session, &settled_entries, None, &HashSet::new()).unwrap();
    assert_eq!(&replica.messages[base..], &expected_turn[..]);
}

#[test]
fn combined_append_and_trailing_row_plus_non_prefix_rewrite_fallback() {
    let session = "sess-combined";
    let mut replica = GpuiReplica::with_prior(1, 2, Vec::new(), false);
    let mut proj = Projection::new(session, 1, 2, 0, false);

    let f1 = proj
        .apply(
            vec![json!({
                "kind": "thought",
                "id": "t:1",
                "markdown": "step 1",
                "streaming": true,
            })],
            true,
        )
        .unwrap()
        .unwrap();
    replica.apply_frame(&f1);

    // Simultaneous suffix append on thought + new assistant reply in one frame.
    let f2 = proj
        .apply(
            vec![
                json!({
                    "kind": "thought",
                    "id": "t:1",
                    "markdown": "step 1 -> 完成",
                    "streaming": false,
                }),
                json!({
                    "kind": "agent",
                    "id": "a:1",
                    "markdown": "Answer\n<!--kettu-next: follow up-->",
                    "attachments": [],
                    "streaming": true,
                }),
            ],
            true,
        )
        .unwrap()
        .unwrap();
    assert_eq!(f2["from"], 1);
    assert_eq!(
        f2["append"],
        json!({
            "index": 0,
            "kind": "thinking",
            "anchor": message_anchor(session, "t:1"),
            "baseBytes": "step 1".len(),
            "text": " -> 完成",
        })
    );
    assert_eq!(f2["messages"].as_array().unwrap().len(), 1);
    assert_eq!(f2["messages"][0]["text"], "Answer");
    replica.apply_frame(&f2);

    // Non-prefix rewrite (e.g. NFC -> NFD) falls back cleanly to tail replacement without append.
    let f3 = proj
        .apply(
            vec![json!({
                "kind": "agent",
                "id": "a:1",
                "markdown": "Rewritten café",
                "attachments": [],
                "streaming": true,
            })],
            true,
        )
        .unwrap()
        .unwrap();
    assert!(f3.get("append").is_none());
    assert_eq!(f3["from"], 1);
    assert_eq!(f3["messages"][0]["text"], "Rewritten café");
    replica.apply_frame(&f3);

    let f4 = proj
        .apply(
            vec![json!({
                "kind": "agent",
                "id": "a:1",
                "markdown": "Rewritten cafe\u{0301}",
                "attachments": [],
                "streaming": false,
            })],
            false,
        )
        .unwrap()
        .unwrap();
    assert!(f4.get("append").is_none());
    assert_eq!(f4["from"], 1);
    assert_eq!(f4["messages"][0]["text"], "Rewritten cafe\u{0301}");
    replica.apply_frame(&f4);
    assert_eq!(replica.messages[0]["body"], "step 1 -> 完成");
    assert_eq!(replica.messages[1]["text"], "Rewritten cafe\u{0301}");
}

#[test]
fn pending_permission_validation_and_stop_settle_behavior() {
    let session = "sess-perm";
    let mut replica = GpuiReplica::with_prior(0, 1, Vec::new(), false);
    let mut proj = Projection::new(session, 0, 1, 0, false);

    // Valid options with note: binding present, quickActions omitted; extra metadata stripped.
    let f1 = proj
        .apply(
            vec![json!({
                "kind": "tool",
                "id": "p:1",
                "title": "Delete folder",
                "toolKind": "delete",
                "status": "pending",
                "content": [],
                "locations": [],
                "permission": {
                    "requestId": "req-note",
                    "risk": "destructive",
                    "reason": "Permanent removal",
                    "options": [
                        { "id": "yes", "name": "Allow once", "kind": "allow_once", "extra": "secret" },
                        { "id": "no", "name": "Revise", "kind": "reject_once", "note": true }
                    ]
                },
                "permissionResult": null,
            })],
            true,
        )
        .unwrap()
        .unwrap();
    let card = &f1["messages"][0];
    assert_eq!(card["risk"], "destructive");
    assert_eq!(card["detail"], "Permanent removal");
    assert!(card.get("quickActions").is_none());
    assert_eq!(card["binding"].as_str().unwrap().len(), 64);
    assert!(card["options"][0].get("extra").is_none());
    assert_eq!(card["options"][1]["note"], true);
    assert_eq!(f1["info"]["status"], "awaiting_permission");
    replica.apply_frame(&f1);

    // Invalid option kind or duplicate option ids fail closed as unsupported with empty options.
    let f2 = proj
        .apply(
            vec![
                json!({
                    "kind": "tool",
                    "id": "p:bad-kind",
                    "title": "Unknown action",
                    "toolKind": "other",
                    "status": "pending",
                    "content": [],
                    "locations": [],
                    "permission": {
                        "requestId": "req-bad-1",
                        "options": [
                            { "id": "x", "name": "Mystery", "kind": "custom_grant" }
                        ]
                    },
                    "permissionResult": null,
                }),
                json!({
                    "kind": "tool",
                    "id": "p:dup-id",
                    "title": "Duplicate option",
                    "toolKind": "other",
                    "status": "pending",
                    "content": [],
                    "locations": [],
                    "permission": {
                        "requestId": "req-bad-2",
                        "options": [
                            { "id": "same", "name": "Yes", "kind": "allow_once" },
                            { "id": "same", "name": "No", "kind": "reject_once" }
                        ]
                    },
                    "permissionResult": null,
                }),
                json!({
                    "kind": "tool",
                    "id": "p:structured",
                    "title": "Structured ask",
                    "toolKind": "other",
                    "status": "pending",
                    "content": [],
                    "locations": [],
                    "permission": {
                        "requestId": "req-bad-3",
                        "questions": [{ "header": "Q", "question": "Pick?", "options": [], "multiSelect": false, "allowsText": true, "secret": false }],
                        "options": [
                            { "id": "ok", "name": "OK", "kind": "allow_once" }
                        ]
                    },
                    "permissionResult": null,
                }),
                json!({
                    "kind": "tool",
                    "id": "t:open",
                    "title": "Running tool",
                    "toolKind": "execute",
                    "status": "in_progress",
                    "content": [],
                    "locations": [],
                    "permission": null,
                    "permissionResult": null,
                }),
                json!({
                    "kind": "agent",
                    "id": "a:empty",
                    "markdown": "",
                    "attachments": [],
                    "streaming": true,
                }),
            ],
            true,
        )
        .unwrap()
        .unwrap();
    for i in 0..3 {
        let bad = &f2["messages"][i];
        assert_eq!(bad["unsupported"], true);
        assert_eq!(bad["options"], json!([]));
        assert!(bad.get("binding").is_none());
        assert!(bad.get("quickActions").is_none());
    }
    assert_eq!(f2["messages"][3]["info"]["status"], "in_progress");
    assert_eq!(f2["messages"][4]["kind"], "assistant");
    assert_eq!(f2["messages"][4]["text"], "");
    replica.apply_frame(&f2);

    // Stopping with empty entries settles pending permissions -> withdrawn,
    // in_progress tool -> cancelled, and omits empty streaming assistant.
    let f3 = proj.apply(vec![], false).unwrap().unwrap();
    assert_eq!(f3["running"], false);
    assert_eq!(f3["info"]["status"], "ready");
    replica.apply_frame(&f3);
    assert_eq!(replica.messages.len(), 5);
    for i in 0..4 {
        assert_eq!(replica.messages[i]["kind"], "permission");
        assert_eq!(replica.messages[i]["approved"], false);
        assert_eq!(replica.messages[i]["result"], "withdrawn");
    }
    assert_eq!(replica.messages[4]["kind"], "tool");
    assert_eq!(replica.messages[4]["info"]["status"], "cancelled");
}

#[test]
fn cancellation_before_reply_and_failure_notices_set_expected_wire_state() {
    let session = "sess-end";
    let mut replica = GpuiReplica::with_prior(2, 5, Vec::new(), false);
    let mut proj = Projection::new(session, 2, 5, 0, false);

    let f1 = proj
        .apply(
            vec![json!({
                "kind": "user",
                "id": "u:1",
                "content": [{ "type": "text", "text": "Stop me" }],
            })],
            true,
        )
        .unwrap()
        .unwrap();
    replica.apply_frame(&f1);

    // Cancelled turn with no assistant reply attaches turnEnd to the user message.
    let f2 = proj
        .apply(
            vec![json!({
                "kind": "turn_end",
                "id": "end:1",
                "stopReason": "cancelled",
                "durationMs": 120,
            })],
            false,
        )
        .unwrap()
        .unwrap();
    replica.apply_frame(&f2);
    assert_eq!(replica.messages[0]["turnEnd"]["stopReason"], "cancelled");
    assert_eq!(replica.status.as_deref(), Some("ready"));

    // Auth failure notice sets status to auth_required; generic turn failure sets failed.
    let mut auth_proj = Projection::new(session, 2, 5, 0, false);
    let fa = auth_proj
        .apply(
            vec![json!({
                "kind": "notice",
                "id": "n:1",
                "severity": "error",
                "title": "Sign in required",
                "description": "auth_required",
                "cause": "turn_failed",
            })],
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(fa["info"]["status"], "auth_required");
    assert_eq!(fa["messages"][0]["kind"], "assistant");
    assert_eq!(
        fa["messages"][0]["text"],
        "Sign in required\n\nauth_required"
    );

    let mut fail_proj = Projection::new(session, 2, 5, 0, false);
    let ff = fail_proj
        .apply(
            vec![json!({
                "kind": "notice",
                "id": "n:2",
                "severity": "error",
                "title": "Turn failed",
                "description": "timeout",
                "cause": "turn_failed",
            })],
            false,
        )
        .unwrap()
        .unwrap();
    assert_eq!(ff["info"]["status"], "failed");
    assert_eq!(ff["messages"][0]["text"], "Turn failed\n\ntimeout");
}

#[test]
fn validation_failures_reject_atomically_without_corrupting_state() {
    let mut bad_epoch = Projection::new("sess-1", 0, 0, 0, false);
    assert_eq!(bad_epoch.apply(vec![], true), Err("invalid_request"));

    let mut bad_id = Projection::new("sess-1", MAX_SESSION_INDEX + 1, 1, 0, false);
    assert_eq!(bad_id.apply(vec![], true), Err("invalid_request"));

    let mut bad_session = Projection::new("   ", 0, 1, 0, false);
    assert_eq!(bad_session.apply(vec![], true), Err("invalid_request"));

    let mut proj = Projection::new("sess-1", 0, 1, 0, false);
    let ok = proj
        .apply(
            vec![json!({
                "kind": "agent",
                "id": "a:1",
                "markdown": "Hi",
                "attachments": [],
                "streaming": true,
            })],
            true,
        )
        .unwrap()
        .unwrap();
    assert_eq!(ok["messages"][0]["text"], "Hi");

    // Batch with one valid update + one malformed entry rejects atomically without mutating state.
    let err = proj.apply(
        vec![
            json!({
                "kind": "agent",
                "id": "a:1",
                "markdown": "Hi there",
                "attachments": [],
                "streaming": true,
            }),
            json!({ "kind": "tool", "id": "t:bad", "status": "bogus" }),
        ],
        true,
    );
    assert_eq!(err, Err("invalid_request"));

    // Subsequent valid append still sees original "Hi" baseBytes (state stayed intact).
    let next = proj
        .apply(
            vec![json!({
                "kind": "agent",
                "id": "a:1",
                "markdown": "Hi!",
                "attachments": [],
                "streaming": true,
            })],
            true,
        )
        .unwrap()
        .unwrap();
    assert_eq!(next["append"]["baseBytes"], 2);
    assert_eq!(next["append"]["text"], "!");
}

#[test]
fn reattach_preserves_pending_approval_and_reports_distinct_errors_atomically() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let state = root.join("state");
    std::fs::create_dir_all(&state).unwrap();

    std::fs::write(
        state.join("sessions.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "sessions": [{
                "id": "sess-live-reattach",
                "agentId": "claude-code",
                "acpSessionId": "acp-live",
                "projectPath": "C:/repo",
                "title": "Live session",
                "createdAt": 1_700_000_000_000i64,
                "updatedAt": 1_700_000_010_000i64,
                "parentId": null,
                "origin": "user"
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    let conn = rusqlite::Connection::open(state.join("threads.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE threads (
            session_id TEXT PRIMARY KEY,
            agent_id TEXT NOT NULL,
            acp_session_id TEXT NOT NULL,
            session_json TEXT NOT NULL,
            next_pos INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        ) STRICT;
        CREATE TABLE entries (
            session_id TEXT NOT NULL,
            pos INTEGER NOT NULL,
            turn INTEGER NOT NULL,
            entry_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            json TEXT NOT NULL,
            PRIMARY KEY (session_id, pos)
        ) STRICT, WITHOUT ROWID;",
    )
    .unwrap();
    let stored = json!({
        "title": null,
        "config": [],
        "commands": [],
        "usage": null,
        "subagent": null,
        "context": null,
        "sideChat": null,
        "speed": null,
        "lastRequest": null,
        "turnCache": null
    });
    conn.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at)
         VALUES ('sess-live-reattach', 'claude-code', 'acp-live', ?1, 1, 1700000010000)",
        rusqlite::params![stored.to_string()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json)
         VALUES ('sess-live-reattach', 0, 0, 'e:0', 'user', ?1)",
        rusqlite::params![
            json!({
                "kind": "user",
                "id": "e:0",
                "content": [{ "type": "text", "text": "Settled prefix" }]
            })
            .to_string()
        ],
    )
    .unwrap();
    drop(conn);

    let mut proj = Projection::new("sess-live-reattach", 2, 3, 1, false);
    let perm_frame = proj
        .apply(
            vec![json!({
                "kind": "tool",
                "id": "e:live-perm",
                "title": "Run command",
                "toolKind": "execute",
                "status": "pending",
                "content": [],
                "locations": [],
                "permission": {
                    "requestId": "req-live-1",
                    "options": [
                        { "id": "allow", "name": "Allow once", "kind": "allow_once" },
                        { "id": "deny", "name": "Deny", "kind": "reject_once" }
                    ]
                },
                "permissionResult": null,
            })],
            true,
        )
        .unwrap()
        .unwrap();
    let binding = perm_frame["messages"][0]["binding"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(proj.permits("e:live-perm", "req-live-1", &binding, "allow"));

    // Distinct errors on invalid args, restricted paths, and stale state leave projection intact.
    assert_eq!(proj.reattach(&root, 4, 5, -1, None), Err("invalid_request"));
    assert_eq!(
        proj.reattach(&root, 4, 5, 1, Some(2)),
        Err("invalid_request")
    );
    assert_eq!(
        proj.reattach(&root.join("..").join("escape"), 4, 5, 1, None),
        Err("restricted_path")
    );
    std::fs::write(root.join("update-resume.json"), b"{}").unwrap();
    assert_eq!(proj.reattach(&root, 4, 5, 1, None), Err("stale_state"));
    let _ = std::fs::remove_file(root.join("update-resume.json"));
    assert!(proj.permits("e:live-perm", "req-live-1", &binding, "allow"));

    // Valid reattach merges settled prefix and live pending approval with awaiting_permission.
    let reattached = proj.reattach(&root, 4, 5, 1, None).expect("reattach ok");
    let frame = &reattached.frames[0];
    assert_eq!(frame["id"], 4);
    assert_eq!(frame["epoch"], 5);
    assert_eq!(frame["running"], true);
    assert_eq!(frame["info"]["status"], "awaiting_permission");
    let msgs = frame["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["text"], "Settled prefix");
    assert_eq!(msgs[1]["kind"], "permission");
    assert_eq!(msgs[1]["binding"], binding);
    assert!(proj.permits("e:live-perm", "req-live-1", &binding, "allow"));
}
