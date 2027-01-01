use super::readers::{
    ModelRequest, ModelRequestsOverview, ModelRequestsPage, RequestAction, RequestPart,
    RequestTokens, RequestTurn, read_context_disk_snapshot, read_overview, read_page,
};
use super::redact::{prompt_prefix, redact_with_home};
use super::requests::LiveRequestPages;
use super::session::load_session_meta;
use super::*;
use std::collections::HashSet;
use std::fs;

fn make_local(profile: &Path) -> (Local, Resume, Sender<Event>, Receiver<Event>) {
    let (tx, rx) = async_channel::unbounded();
    let local = Local::load(Target::Live { zh: false }, profile).expect("load local");
    let resume = Resume::new(None);
    (local, resume, tx, rx)
}

fn write_sessions_json(profile: &Path, sessions: Value) {
    let state = profile.join("state");
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("sessions.json"),
        serde_json::to_vec(&json!({ "version": 1, "sessions": sessions })).unwrap(),
    )
    .unwrap();
}

fn bind_row(resume: &mut Resume, id: usize, epoch: u32, session_id: &str) {
    if !resume.has_session(session_id) {
        resume
            .sessions
            .push((session_id.to_owned(), format!("handle-{session_id}")));
    }
    resume.rows.insert(
        id.to_string(),
        json!({ "v": VERSION, "id": id, "op": "open", "epoch": epoch, "session": session_id }),
    );
}

fn cmd(id: usize, request: Request) -> CommandLine {
    CommandLine {
        v: VERSION,
        id,
        request,
    }
}

fn sample_request(turn_id: &str, id: &str, model: &str) -> ModelRequest {
    ModelRequest {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        sent_at: Some(100),
        ended_at: Some(200),
        model: Some(model.to_owned()),
        tokens: RequestTokens {
            input: Some(4),
            cache_read: Some(3),
            cache_write: None,
            output: Some(10),
            reasoning: Some(5),
        },
        actions: vec![RequestAction {
            kind: "read",
            label: "private-provider-field".to_owned(),
            count: 2,
        }],
        sent: vec![RequestPart {
            kind: "prompt",
            count: 1,
            error: false,
        }],
        received: vec![
            RequestPart {
                kind: "tool-call",
                count: 1,
                error: false,
            },
            RequestPart {
                kind: "tool-call",
                count: 3,
                error: false,
            },
        ],
        status: "done",
        records: 3,
        dropped: 0,
    }
}

#[test]
fn live_panels_never_expose_raw_records() {
    let dir = tempfile::tempdir().unwrap();
    let (mut local, mut resume, tx, _rx) = make_local(dir.path());
    bind_row(&mut resume, 0, 1, "saved");
    for turn in ["turn-0", "../turn-1", "turn-1"] {
        let request = cmd(
            0,
            Request::Records {
                token: 1,
                turn: turn.into(),
            },
        );
        assert_eq!(
            local
                .panel_request(dir.path(), &resume, &request, &tx)
                .err(),
            Some("unsupported_op")
        );
    }
}

#[test]
fn context_rejects_unbound_restricted_archived_and_missing_threads() {
    let dir = tempfile::tempdir().unwrap();
    let (mut local, mut resume, tx, _rx) = make_local(dir.path());

    let unbound = local
        .panel_request(dir.path(), &resume, &cmd(0, Request::Context), &tx)
        .unwrap();
    assert_eq!(unbound.len(), 1);
    assert!(matches!(unbound[0].update, Update::Failure(_)));

    write_sessions_json(
        dir.path(),
        json!([
            {
                "id": "ready-codex",
                "origin": "user",
                "agentId": "codex",
                "acpSessionId": "",
                "projectPath": dir.path().to_string_lossy(),
                "status": "ready"
            },
            {
                "id": "sub-1",
                "origin": "subagent",
                "agentId": "codex",
                "acpSessionId": "",
                "projectPath": dir.path().to_string_lossy(),
                "status": "ready"
            },
            {
                "id": "archived-1",
                "origin": "user",
                "agentId": "codex",
                "acpSessionId": "",
                "projectPath": dir.path().to_string_lossy(),
                "archivedAt": 12345,
                "status": "ready"
            },
            {
                "id": "fake-1",
                "origin": "user",
                "agentId": "fake-agent",
                "acpSessionId": "",
                "projectPath": dir.path().to_string_lossy(),
                "status": "ready"
            }
        ]),
    );

    bind_row(&mut resume, 0, 1, "ready-codex");
    // A ready row without a backing thread cannot report a successful refresh.
    let missing = local
        .panel_request(dir.path(), &resume, &cmd(0, Request::Context), &tx)
        .unwrap();
    assert_eq!(missing.len(), 1);
    assert!(matches!(
        missing[0].update,
        Update::Context {
            id: 0,
            epoch: Some(1),
            failed: true
        }
    ));

    for (row_id, sid) in [(1, "sub-1"), (2, "archived-1"), (3, "fake-1")] {
        bind_row(&mut resume, row_id, 2, sid);
        let reply = local
            .panel_request(dir.path(), &resume, &cmd(row_id, Request::Context), &tx)
            .unwrap();
        assert_eq!(reply.len(), 1);
        assert!(matches!(
            reply[0].update,
            Update::Context {
                id,
                epoch: Some(2),
                failed: true
            } if id == row_id
        ));
    }
}

#[test]
fn requests_validates_protocol_and_reads_on_disk_logs_across_harnesses() {
    let dir = tempfile::tempdir().unwrap();
    let (mut local, mut resume, tx, _rx) = make_local(dir.path());

    assert_eq!(
        local
            .panel_request(
                dir.path(),
                &resume,
                &cmd(
                    0,
                    Request::Requests {
                        token: 1,
                        older: Some(1),
                        refresh: Some(2),
                    },
                ),
                &tx,
            )
            .err(),
        Some("unexpected_field")
    );

    let unbound = local
        .panel_request(
            dir.path(),
            &resume,
            &cmd(
                0,
                Request::Requests {
                    token: 18,
                    older: None,
                    refresh: None,
                },
            ),
            &tx,
        )
        .unwrap();
    assert_eq!(unbound.len(), 1);
    assert!(matches!(unbound[0].update, Update::Failure(_)));

    let private_text = "private-provider-secret-value";

    // Claude Code transcript fixture.
    let claude_cfg = dir.path().join("claude-cfg");
    let proj_dir = claude_cfg.join("projects").join("work-proj");
    fs::create_dir_all(&proj_dir).unwrap();
    let claude_lines = [
        json!({
            "type": "api-request-shape",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "shape": {
                "system": [{ "text": "a".repeat(400) }],
                "tools": [
                    { "name": "Read", "description": "Read a file" },
                    { "name": "mcp__srv__lookup", "description": "Lookup" }
                ]
            }
        }),
        json!({
            "type": "user",
            "promptId": "p1",
            "turnPosition": { "turnIndex": 1 },
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": { "role": "user", "content": private_text }
        }),
        json!({
            "type": "api-request",
            "id": "req-1",
            "timestamp": "2026-01-01T00:00:01.000Z",
            "params": { "model": "claude-sonnet-4-6" }
        }),
        json!({
            "type": "assistant",
            "requestRef": "req-1",
            "timestamp": "2026-01-01T00:00:02.500Z",
            "message": {
                "id": "msg-1",
                "model": "claude-sonnet-4-6",
                "stop_reason": "end_turn",
                "usage": {
                    "input_tokens": 120,
                    "cache_read_input_tokens": 80,
                    "cache_creation_input_tokens": 20,
                    "output_tokens": 45
                },
                "content": [
                    { "type": "thinking", "thinking": private_text },
                    { "type": "tool_use", "name": "Read", "input": { "file_path": "/secret/file" } },
                    { "type": "text", "text": private_text }
                ]
            }
        }),
        json!({ "type": "cost-state", "totalCostUSD": 0.0125 }),
    ];
    fs::write(
        proj_dir.join("claude-sess-1.jsonl"),
        claude_lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    // Codex rollout fixture.
    let codex_cfg = dir.path().join("codex-cfg");
    let codex_day = codex_cfg
        .join("sessions")
        .join("2026")
        .join("01")
        .join("01");
    fs::create_dir_all(&codex_day).unwrap();
    let codex_uuid = "01950000-0000-7000-8000-000000000001";
    let codex_lines = [
        json!({
            "type": "turn_context",
            "timestamp": "2026-01-01T00:01:00.000Z",
            "payload": { "turn_id": "turn-codex-1", "model": "gpt-5.4" }
        }),
        json!({
            "type": "event_msg",
            "timestamp": "2026-01-01T00:01:00.100Z",
            "payload": { "type": "user_message", "message": private_text }
        }),
        json!({
            "type": "response_item",
            "timestamp": "2026-01-01T00:01:00.500Z",
            "payload": { "type": "function_call", "name": "exec_command", "arguments": "{\"cmd\":\"ls\"}" }
        }),
        json!({
            "type": "token_usage_record",
            "timestamp": "2026-01-01T00:01:01.000Z",
            "payload": {
                "response_id": "resp-1",
                "turn_id": "turn-codex-1",
                "usage": {
                    "input_tokens": 500,
                    "cached_input_tokens": 200,
                    "output_tokens": 40,
                    "reasoning_output_tokens": 12
                },
                "thread_token_usage": {
                    "input_tokens": 500,
                    "cached_input_tokens": 200,
                    "output_tokens": 40,
                    "reasoning_output_tokens": 12
                }
            }
        }),
    ];
    fs::write(
        codex_day.join(format!("rollout-2026-01-01T00-01-00-{codex_uuid}.jsonl")),
        codex_lines
            .iter()
            .map(|v| serde_json::to_string(v).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    // Cline messages.json fixture.
    let cline_cfg = dir.path().join("cline-cfg");
    let cline_sess = cline_cfg.join("data").join("sessions").join("cline-sess-1");
    fs::create_dir_all(&cline_sess).unwrap();
    fs::write(
        cline_sess.join("cline-sess-1.messages.json"),
        serde_json::to_vec(&json!({
            "messages": [
                {
                    "id": "u1",
                    "role": "user",
                    "ts": 1000,
                    "content": [{ "type": "text", "text": "Check the files" }]
                },
                {
                    "id": "a1",
                    "role": "assistant",
                    "ts": 1500,
                    "modelInfo": { "id": "claude-sonnet-4" },
                    "metrics": { "inputTokens": 300, "cacheReadTokens": 100, "outputTokens": 50, "cost": 0.02 },
                    "content": [{ "type": "text", "text": "Done" }]
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // Antigravity transcript.jsonl fixture.
    let agy_cfg = dir.path().join("agy-cfg");
    let agy_logs = agy_cfg
        .join("brain")
        .join("agy-sess-1")
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&agy_logs).unwrap();
    fs::write(
        agy_logs.join("transcript.jsonl"),
        [
            json!({
                "step_index": 1,
                "type": "USER_INPUT",
                "created_at": "2026-01-01T00:02:00.000Z",
                "content": "<USER_REQUEST>Check the files</USER_REQUEST>"
            }),
            json!({
                "step_index": 2,
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-01-01T00:02:01.000Z",
                "status": "DONE",
                "model": "gemini-3-pro",
                "input_tokens": 200,
                "output_tokens": 30,
                "thinking_tokens": 10,
                "tool_calls": [{ "name": "read_file", "args": { "Path": "/secret" } }]
            }),
        ]
        .iter()
        .map(|v| serde_json::to_string(v).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
            + "\n",
    )
    .unwrap();

    write_sessions_json(
        dir.path(),
        json!([
            {
                "id": "s-claude",
                "origin": "user",
                "agentId": "claude-code",
                "acpSessionId": "claude-sess-1",
                "projectPath": dir.path().to_string_lossy(),
                "configDir": claude_cfg.to_string_lossy(),
                "status": "ready"
            },
            {
                "id": "s-codex",
                "origin": "user",
                "agentId": "codex",
                "acpSessionId": codex_uuid,
                "projectPath": dir.path().to_string_lossy(),
                "configDir": codex_cfg.to_string_lossy(),
                "status": "ready"
            },
            {
                "id": "s-cline",
                "origin": "user",
                "agentId": "cline",
                "acpSessionId": "cline-sess-1",
                "projectPath": dir.path().to_string_lossy(),
                "configDir": cline_cfg.to_string_lossy(),
                "status": "ready"
            },
            {
                "id": "s-agy",
                "origin": "user",
                "agentId": "antigravity",
                "acpSessionId": "agy-sess-1",
                "projectPath": dir.path().to_string_lossy(),
                "configDir": agy_cfg.to_string_lossy(),
                "status": "ready"
            }
        ]),
    );

    // Verify disk context snapshot for Claude transcript.
    let claude_meta = load_session_meta(dir.path(), "s-claude").unwrap();
    let ctx_snap = read_context_disk_snapshot(&claude_meta).expect("claude context snapshot");
    assert_eq!(ctx_snap.used, 220);
    assert!(
        ctx_snap
            .categories
            .iter()
            .any(|c| c.name == "System prompt")
    );

    // Verify full wire projection and data minimization on Claude, Codex, Cline, and Antigravity.
    for (row_id, sid, expected_source, expected_model) in [
        (0usize, "s-claude", "claude", "claude-sonnet-4-6"),
        (1usize, "s-codex", "codex", "gpt-5.4"),
        (2usize, "s-cline", "cline", "claude-sonnet-4"),
        (3usize, "s-agy", "antigravity", "gemini-3-pro"),
    ] {
        let meta = load_session_meta(dir.path(), sid).unwrap();
        let mut lp = LiveRequestPages::default();
        let mut visible = HashSet::new();
        visible.insert(prompt_prefix("Check the files"));
        let val = lp
            .read_value_with(
                10,
                None,
                None,
                &visible,
                false,
                |before| read_page(&meta, before),
                || read_overview(&meta),
            )
            .unwrap()
            .expect("wire page value");
        let serialized = serde_json::to_string(&val).unwrap();
        assert!(!serialized.contains(private_text));
        assert_eq!(val["source"], expected_source);
        assert_eq!(val["rows"][0]["prompt"], expected_model);
        assert!(val["rows"][0]["stop"].is_null());

        bind_row(&mut resume, row_id, 1, sid);
        let res = local
            .panel_request(
                dir.path(),
                &resume,
                &cmd(
                    row_id,
                    Request::Requests {
                        token: 10,
                        older: None,
                        refresh: None,
                    },
                ),
                &tx,
            )
            .unwrap();
        assert_eq!(res.len(), 1);
        assert!(matches!(
            res[0].update,
            Update::Requests {
                id,
                epoch: Some(1),
                token: 10,
                page: Some(_)
            } if id == row_id
        ));
    }

    // Rebinding with a new epoch resets cursor state so stale older token yields page: None.
    bind_row(&mut resume, 0, 2, "s-claude");
    let stale_older = local
        .panel_request(
            dir.path(),
            &resume,
            &cmd(
                0,
                Request::Requests {
                    token: 12,
                    older: Some(10),
                    refresh: None,
                },
            ),
            &tx,
        )
        .unwrap();
    assert!(matches!(
        stale_older[0].update,
        Update::Requests {
            id: 0,
            epoch: Some(2),
            token: 12,
            page: None
        }
    ));
}

#[test]
fn live_request_pages_pagination_split_merge_and_acp_retention() {
    let mut pages = LiveRequestPages::default();
    let mut visible = HashSet::new();
    visible.insert(prompt_prefix("Check the files"));
    let private_text = "private-provider-field";

    let make_split_page =
        |before: Option<&str>| -> Result<Option<ModelRequestsPage>, &'static str> {
            if before == Some(private_text) {
                Ok(Some(ModelRequestsPage {
                    source: "codex",
                    turns: vec![RequestTurn {
                        id: "earlier".into(),
                        index: Some(3),
                        prompt: private_text.into(),
                        started_at: Some(50),
                        requests: vec![sample_request("earlier", "old", "model-1")],
                    }],
                    before: None,
                    whole: false,
                    latest: false,
                }))
            } else {
                let mut reqs = Vec::with_capacity(51);
                for i in 0..51 {
                    let mut r = sample_request(private_text, &i.to_string(), "model-1");
                    r.actions = vec![
                        RequestAction {
                            kind: "thinking",
                            label: "Thinking".into(),
                            count: 1,
                        },
                        RequestAction {
                            kind: "tool",
                            label: "manage_task".into(),
                            count: 3,
                        },
                        RequestAction {
                            kind: "reply",
                            label: "Reply".into(),
                            count: 1,
                        },
                    ];
                    reqs.push(r);
                }
                Ok(Some(ModelRequestsPage {
                    source: "codex",
                    turns: vec![RequestTurn {
                        id: private_text.into(),
                        index: None,
                        prompt: "Check the files".into(),
                        started_at: Some(100),
                        requests: reqs,
                    }],
                    before: Some(private_text.into()),
                    whole: false,
                    latest: false,
                }))
            }
        };

    let make_overview = || -> Result<Option<ModelRequestsOverview>, &'static str> {
        let mut turns = HashMap::new();
        turns.insert(private_text.to_owned(), 4);
        Ok(Some(ModelRequestsOverview {
            source: "codex",
            requests: Some(109),
            cost_usd: None,
            tokens: Some(RequestTokens {
                input: Some(4),
                cache_read: Some(3),
                cache_write: None,
                output: Some(10),
                reasoning: Some(5),
            }),
            turns: Some(turns),
        }))
    };

    let p1 = pages
        .read_value_with(
            18,
            None,
            None,
            &visible,
            false,
            make_split_page,
            make_overview,
        )
        .unwrap()
        .expect("page 1");
    assert!(!serde_json::to_string(&p1).unwrap().contains(private_text));
    assert_eq!(p1["rows"].as_array().unwrap().len(), 50);
    assert_eq!(p1["more"], true);
    assert_eq!(p1["rows"][0]["turnIndex"], 4);
    assert_eq!(p1["rows"][0]["turnPrompt"], "Check the files");
    assert_eq!(p1["rows"][0]["toolName"], "manage_task");
    assert_eq!(p1["rows"][0]["tools"], 3);
    assert_eq!(
        p1["rows"][0]["actions"],
        json!(["thinking", "tool", "reply"])
    );
    assert_eq!(p1["summary"]["requests"], 109);
    assert!(serde_json::from_value::<crate::requests::RequestPage>(p1.clone()).is_ok());

    let p2 = pages
        .read_value_with(
            19,
            Some(18),
            None,
            &visible,
            false,
            make_split_page,
            make_overview,
        )
        .unwrap()
        .expect("page 2");
    assert_eq!(p2["rows"].as_array().unwrap().len(), 1);
    assert_eq!(p2["rows"][0]["turn"], p1["rows"][0]["turn"]);
    assert_ne!(p2["rows"][0]["id"], p1["rows"][0]["id"]);
    assert_eq!(p2["more"], true);

    assert!(
        pages
            .read_value_with(
                20,
                Some(18),
                None,
                &visible,
                false,
                make_split_page,
                make_overview,
            )
            .is_err()
    );

    let p3 = pages
        .read_value_with(
            21,
            Some(19),
            None,
            &visible,
            false,
            make_split_page,
            make_overview,
        )
        .unwrap()
        .expect("page 3");
    assert_eq!(p3["rows"][0]["turnIndex"], 3);
    assert_eq!(p3["rows"][0]["turnPrompt"], "");
    assert_ne!(p3["rows"][0]["turn"], p2["rows"][0]["turn"]);
    assert_eq!(p3["more"], false);

    let refreshed = pages
        .read_value_with(
            22,
            None,
            Some(21),
            &visible,
            false,
            make_split_page,
            make_overview,
        )
        .unwrap()
        .expect("refreshed");
    assert_eq!(refreshed["merge"], true);
    assert_eq!(refreshed["more"], false);

    let reopened = pages
        .read_value_with(
            23,
            None,
            None,
            &visible,
            false,
            make_split_page,
            make_overview,
        )
        .unwrap()
        .expect("reopened");
    assert_eq!(reopened["merge"], false);
    assert_eq!(reopened["more"], true);

    // Growing last turn pushes partially loaded previous turn A to predecessor page.
    let make_turn = |tid: &str, count: usize| RequestTurn {
        id: tid.into(),
        index: None,
        prompt: private_text.into(),
        started_at: Some(100),
        requests: (0..count)
            .map(|i| sample_request(tid, &i.to_string(), "model-1"))
            .collect(),
    };
    let turn_a = make_turn("A", 30);
    let turn_b_30 = make_turn("B", 30);
    let turn_b_50 = make_turn("B", 50);

    let orig = pages
        .read_value_with(
            24,
            None,
            None,
            &visible,
            false,
            |_| {
                Ok(Some(ModelRequestsPage {
                    source: "codex",
                    turns: vec![turn_a.clone(), turn_b_30.clone()],
                    before: None,
                    whole: false,
                    latest: false,
                }))
            },
            || Ok(None),
        )
        .unwrap()
        .expect("orig");
    assert_eq!(orig["rows"].as_array().unwrap().len(), 50);
    assert_eq!(orig["more"], true);

    let grown_fetch = |before: Option<&str>| {
        if before == Some(private_text) {
            Ok(Some(ModelRequestsPage {
                source: "codex",
                turns: vec![turn_a.clone()],
                before: None,
                whole: false,
                latest: false,
            }))
        } else {
            Ok(Some(ModelRequestsPage {
                source: "codex",
                turns: vec![turn_b_50.clone()],
                before: Some(private_text.into()),
                whole: false,
                latest: false,
            }))
        }
    };
    let grown = pages
        .read_value_with(25, None, Some(24), &visible, false, grown_fetch, || {
            Ok(None)
        })
        .unwrap()
        .expect("grown");
    assert_eq!(grown["merge"], true);
    assert_eq!(grown["more"], true);
    let prefix = pages
        .read_value_with(26, Some(25), None, &visible, false, grown_fetch, || {
            Ok(None)
        })
        .unwrap()
        .expect("prefix");
    assert_eq!(prefix["rows"].as_array().unwrap().len(), 10);
    assert_eq!(prefix["more"], false);
    assert_eq!(prefix["rows"][0]["turn"], orig["rows"][0]["turn"]);

    // ACP whole/latest snapshot retention, append merge, eviction, and dropped change.
    let mut retained: Vec<RequestTurn> = (0..55)
        .map(|i| make_turn(&format!("turn-{i}"), 1))
        .collect();
    retained[0].requests[0].dropped = 3;
    let acp_page = |turns: &[RequestTurn]| ModelRequestsPage {
        source: "acp",
        turns: turns.to_vec(),
        before: None,
        whole: true,
        latest: true,
    };
    let acp1 = pages
        .read_value_with(
            27,
            None,
            None,
            &visible,
            false,
            |_| Ok(Some(acp_page(&retained))),
            || Ok(None),
        )
        .unwrap()
        .expect("acp 1");
    assert_eq!(acp1["rows"].as_array().unwrap().len(), 50);
    assert_eq!(acp1["latest"], true);
    assert_eq!(acp1["summary"]["requests"], 55);

    let acp_old = pages
        .read_value_with(
            28,
            Some(27),
            None,
            &visible,
            false,
            |_| Ok(Some(acp_page(&retained))),
            || Ok(None),
        )
        .unwrap()
        .expect("acp older");
    assert_eq!(acp_old["rows"].as_array().unwrap().len(), 5);
    assert_eq!(acp_old["rows"][0]["dropped"], 3);
    assert_eq!(acp_old["more"], false);

    retained.push(make_turn("turn-55", 1));
    let appended = pages
        .read_value_with(
            29,
            None,
            Some(28),
            &visible,
            false,
            |_| Ok(Some(acp_page(&retained))),
            || Ok(None),
        )
        .unwrap()
        .expect("appended");
    assert_eq!(appended["merge"], true);
    assert_eq!(appended["more"], false);

    retained.remove(0);
    let evicted = pages
        .read_value_with(
            30,
            None,
            Some(29),
            &visible,
            false,
            |_| Ok(Some(acp_page(&retained))),
            || Ok(None),
        )
        .unwrap()
        .expect("evicted");
    assert_eq!(evicted["merge"], false);
    assert_eq!(evicted["more"], true);

    retained[0].requests[0].dropped = 1;
    let cut = pages
        .read_value_with(
            33,
            None,
            Some(30),
            &visible,
            false,
            |_| Ok(Some(acp_page(&retained))),
            || Ok(None),
        )
        .unwrap()
        .expect("cut");
    assert_eq!(cut["merge"], false);
    assert_eq!(cut["more"], true);
}

#[test]
fn redact_masks_secrets_and_home_paths_and_normalizes_prompt_prefix() {
    assert_eq!(
        prompt_prefix("  hello\n\tworld   from\r\nrust  "),
        "hello world from rust"
    );
    let long = "a".repeat(500);
    assert_eq!(prompt_prefix(&long).len(), 160);

    let text = "Bearer supersecrettoken123 sk-1234567890abcdef1234 https://alice:hunter2@example.com/path /home/alice/project";
    let masked = redact_with_home(text, Some("/home/alice"));
    assert!(!masked.contains("supersecrettoken123"));
    assert!(!masked.contains("sk-1234567890abcdef1234"));
    assert!(!masked.contains("hunter2"));
    assert!(!masked.contains("/home/alice"));
    assert!(masked.contains("~/project"));
}
