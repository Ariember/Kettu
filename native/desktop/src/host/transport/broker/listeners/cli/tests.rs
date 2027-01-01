use super::*;
use std::fs;

struct TestEnv {
    _root: tempfile::TempDir,
    _lock: ProfileLock,
    path: PathBuf,
    project: PathBuf,
    local: Local,
    resume: Resume,
    workspace: Workspace,
    responses: Sender<Event>,
}

impl TestEnv {
    fn new(cli_enabled_flag: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("repo-app");
        fs::create_dir_all(&project).unwrap();
        let path = resolve_profile(Some(root.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        fs::create_dir_all(path.join("state")).unwrap();
        let settings = json!({
            "version": 1,
            "cli": { "agents": { "enabled": cli_enabled_flag } },
        });
        fs::write(path.join("settings.json"), settings.to_string()).unwrap();
        let projects = json!({
            "version": 1,
            "projects": [{
                "path": project,
                "name": "repo-app",
                "addedAt": 1_000,
                "lastOpenedAt": 1_000
            }]
        });
        fs::write(path.join("state/projects.json"), projects.to_string()).unwrap();
        let local = Local::load(Target::Live { zh: false }, &path).unwrap();
        let catalog = catalog::catalog(&path).unwrap();
        let resume = Resume::new(Some(&catalog));
        let (responses, _events) = async_channel::unbounded();
        let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
        workspace.directory = Directory::from_catalog(&catalog, &resume);
        Self {
            _root: root,
            _lock: lock,
            path,
            project,
            local,
            resume,
            workspace,
            responses,
        }
    }

    fn dispatch(&mut self, data: Value) -> DispatchReply {
        let (tx, rx) = bounded(1);
        let call = Call {
            kind: CallKind::Request { data, reply: tx },
        };
        call.dispatch(
            &mut self.local,
            &self.path,
            &mut self.resume,
            &mut self.workspace,
            &self.responses,
        );
        rx.try_recv().expect("broker dispatch")
    }

    fn call(&mut self, data: Value) -> (u16, Value) {
        match self.dispatch(data) {
            DispatchReply::Ready(status, body) => (status, body),
            _ => panic!("expected ready reply"),
        }
    }

    fn steer_result(&mut self, session: &str, generation: u64, accepted: bool) {
        Call {
            kind: CallKind::TurnEvent {
                session_id: session.into(),
                generation,
                event: RuntimeEvent::SteerResult(accepted),
            },
        }
        .dispatch(
            &mut self.local,
            &self.path,
            &mut self.resume,
            &mut self.workspace,
            &self.responses,
        );
    }

    fn write_sessions(&mut self, sessions: Vec<Value>) {
        let doc = json!({
            "version": 1,
            "sessions": sessions,
        });
        fs::write(self.path.join("state/sessions.json"), doc.to_string()).unwrap();
        self.local
            .refresh_directory(&self.path, &mut self.resume, &mut self.workspace, false);
    }

    fn insert_live_session(
        &mut self,
        id: &str,
        agent: &str,
        status: &'static str,
        running: bool,
    ) -> Option<mpsc::Receiver<RuntimeInput>> {
        let (driver, rx) = if running {
            let (tx, rx) = mpsc::channel();
            let generation = self.local.cli.next_gen().unwrap();
            (
                Some(CliDriver {
                    generation,
                    routes: Default::default(),
                    controls: tx,
                    worker: None,
                    transcript: None,
                    pending_steer: None,
                }),
                Some(rx),
            )
        } else {
            (None, None)
        };
        let now = now_ms();
        self.local.cli.sessions.insert(
            id.to_owned(),
            CliSession {
                id: id.to_owned(),
                agent_id: agent.to_owned(),
                project_path: self.project.to_string_lossy().into_owned(),
                cwd: self.project.clone(),
                title: format!("Live {id}"),
                acp_session_id: Some(format!("acp-{id}")),
                mode: Some(store::NamedValue {
                    id: "auto".to_owned(),
                    name: "Auto".to_owned(),
                }),
                model: Some(store::NamedValue {
                    id: "gpt-5".to_owned(),
                    name: "GPT-5".to_owned(),
                }),
                effort: Some(store::NamedValue {
                    id: "high".to_owned(),
                    name: "High".to_owned(),
                }),
                status,
                error: None,
                held: false,
                permission_count: 0,
                created_at: now,
                updated_at: now,
                turns: vec![LiveTurn::new(
                    1,
                    agent.to_owned(),
                    "initial prompt".to_owned(),
                )],
                queue: VecDeque::new(),
                interrupted_for_next: false,
                driver,
            },
        );
        rx
    }
}

fn session_row(id: &str, project: &Path, started_by: Option<&str>, updated_at: i64) -> Value {
    let mut row = json!({
        "id": id,
        "agentId": "codex",
        "acpSessionId": format!("acp-{id}"),
        "projectPath": project,
        "title": format!("Session {id}"),
        "createdAt": updated_at - 100,
        "updatedAt": updated_at,
        "lastViewedAt": updated_at,
        "parentId": Value::Null,
        "origin": "user",
        "description": Value::Null,
        "branch": Value::Null,
    });
    if let Some(starter) = started_by {
        row["startedBy"] = json!(starter);
    }
    row
}

#[test]
fn cli_transcript_survives_after_live_state_is_released() {
    let mut env = TestEnv::new(true);
    let mut row = session_row("cli-1", &env.project, Some(CLI_AGENTS_STARTER), 1000);
    row["acpSessionId"] = json!("");
    env.write_sessions(vec![row]);
    {
        let mut transcript =
            transcript::Transcript::start(&env.path, "cli-1", "initial cli prompt").unwrap();
        transcript
            .record(
                "cli-1",
                &RuntimeEvent::Session("upstream-cli".into()),
                &env.resume,
                &env.responses,
            )
            .unwrap();
        transcript
            .record(
                "cli-1",
                &RuntimeEvent::Text("complete cli reply".into()),
                &env.resume,
                &env.responses,
            )
            .unwrap();
        transcript
            .finish(
                "cli-1",
                &Ok(RuntimeOutcome::Completed),
                &env.resume,
                &env.responses,
            )
            .unwrap();
    }
    let session = store::load_sessions(&env.path).unwrap().pop().unwrap();
    assert_eq!(session.acp_session_id, "upstream-cli");
    let history = store::read_persisted_history(&env.path, &session, None);
    assert_eq!(history.turns.len(), 1);
    assert_eq!(history.turns[0].user, "initial cli prompt");
    assert_eq!(
        history.turns[0].reply.as_deref(),
        Some("complete cli reply")
    );
}

#[test]
fn disabled_by_default_rejects_operational_actions_independently_of_external_mcp() {
    let mut env = TestEnv::new(false);
    // External MCP enabled must never enable CLI actions.
    env.local.raw["desktopPreferences"]["builtin"]["external"]["enabled"] = json!(true);

    let (status, body) = env.call(json!({ "action": "status" }));
    assert_eq!(status, 200);
    assert_eq!(body, json!({ "ok": true, "data": { "enabled": false } }));

    for req in [
        json!({ "action": "list" }),
        json!({ "action": "sessions" }),
        json!({ "action": "show", "id": "cli-1" }),
        json!({ "action": "history", "id": "cli-1" }),
        json!({ "action": "send", "id": "cli-1", "prompt": "hi" }),
        json!({ "action": "wait", "id": "cli-1", "timeoutSec": 1 }),
        json!({ "action": "run", "project": env.project, "agent": "codex", "prompt": "hi" }),
    ] {
        let (code, reply) = env.call(req);
        assert_eq!(code, 403);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["code"], "disabled");
        assert!(reply["message"].as_str().unwrap().contains("Command line"));
    }

    env.local.raw["cli"]["agents"]["enabled"] = json!(true);
    let (status, body) = env.call(json!({ "action": "status" }));
    assert_eq!(status, 200);
    assert_eq!(body, json!({ "ok": true, "data": { "enabled": true } }));
    let (status, body) = env.call(json!({ "action": "sessions" }));
    assert_eq!(status, 200);
    assert_eq!(body["ok"], true);
}

#[test]
fn validates_malformed_requests_with_precise_400_errors() {
    let mut env = TestEnv::new(true);
    for bad in [
        json!("not-an-object"),
        json!({}),
        json!({ "action": "unknown" }),
        json!({ "action": "run", "project": "", "agent": "codex", "prompt": "hi" }),
        json!({ "action": "run", "project": env.project, "agent": "codex", "prompt": "   " }),
        json!({ "action": "send", "id": "s1", "prompt": "hi", "now": "yes" }),
        json!({ "action": "wait", "id": "s1", "timeoutSec": 0 }),
        json!({ "action": "wait", "id": "s1", "timeoutSec": 999_999 }),
        json!({ "action": "wait", "id": "s1", "turn": 0 }),
        json!({ "action": "history", "id": "s1", "limit": 99 }),
        json!({ "action": "history", "id": "s1", "before": 0 }),
        json!({ "action": "sessions", "archived": "true" }),
        json!({ "action": "sessions", "limit": 500 }),
    ] {
        let (code, body) = env.call(bad);
        assert_eq!(code, 400);
        assert_eq!(body["ok"], false);
        assert_eq!(body["code"], "invalid");
    }
}

#[test]
fn enforces_strict_cli_ownership_and_hides_user_and_external_mcp_sessions() {
    let mut env = TestEnv::new(true);
    let project = env.project.clone();
    let mut sub = session_row("cli-sub", &project, Some(CLI_AGENTS_STARTER), 4_000);
    sub["origin"] = json!("subagent");
    let mut archived = session_row("cli-arch", &project, Some(CLI_AGENTS_STARTER), 3_500);
    archived["archivedAt"] = json!(3_600);
    env.write_sessions(vec![
        session_row("user-1", &project, None, 5_000),
        session_row("mcp-1", &project, Some("external:mcp"), 4_500),
        session_row("cli-1", &project, Some(CLI_AGENTS_STARTER), 3_000),
        sub,
        archived,
    ]);

    // Default sessions excludes user, external:mcp, subagent, and archived sessions.
    let (status, body) = env.call(json!({ "action": "sessions" }));
    assert_eq!(status, 200);
    let ids: Vec<&str> = body["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["cli-1"]);

    // archived: true includes archived CLI sessions but still excludes user/mcp/subagent.
    let (status, body) = env.call(json!({ "action": "sessions", "archived": true }));
    assert_eq!(status, 200);
    let ids: Vec<&str> = body["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["cli-arch", "cli-1"]);

    // Direct show/history/send/wait on user or external:mcp sessions is denied with 403.
    for forbidden in ["user-1", "mcp-1"] {
        for req in [
            json!({ "action": "show", "id": forbidden }),
            json!({ "action": "history", "id": forbidden }),
            json!({ "action": "send", "id": forbidden, "prompt": "hijack" }),
            json!({ "action": "wait", "id": forbidden, "timeoutSec": 1 }),
        ] {
            let (code, body) = env.call(req);
            assert_eq!(code, 403, "expected 403 for {forbidden}");
            assert_eq!(body["code"], "not_allowed");
        }
    }

    // Lookup by non-owned acpSessionId returns 404 (never leaks existence of user sessions).
    let (code, body) = env.call(json!({ "action": "show", "id": "acp-user-1" }));
    assert_eq!(code, 404);
    assert_eq!(body["code"], "not_found");

    // Lookup by unique CLI-owned acpSessionId succeeds.
    let (code, body) = env.call(json!({ "action": "show", "id": "acp-cli-1" }));
    assert_eq!(code, 200);
    assert_eq!(body["data"]["id"], "cli-1");

    // Archived CLI session cannot receive send.
    let (code, body) = env.call(json!({ "action": "send", "id": "cli-arch", "prompt": "hi" }));
    assert_eq!(code, 403);
    assert_eq!(body["code"], "not_allowed");
}

#[test]
fn permission_ceiling_blocks_full_access_in_list_and_run_and_clamps_defaults() {
    let mut env = TestEnv::new(true);

    // list never exposes full-access modes.
    let (status, body) = env.call(json!({ "action": "list" }));
    assert_eq!(status, 200);
    for agent in body["data"]["agents"].as_array().unwrap() {
        for m in agent["modes"].as_array().unwrap() {
            let mid = m["id"].as_str().unwrap();
            assert!(
                !matches!(
                    mid,
                    "agent-full-access"
                        | "bypassPermissions"
                        | "danger-full-access"
                        | "dangerously-skip-permissions"
                        | "full-access"
                        | "fullAccess"
                ),
                "full-access mode leaked in list: {mid}"
            );
        }
    }

    let (clamped, lowered) =
        modes::resolve_cli_start_mode("codex", None, Some("unrecognized"), &[]).unwrap();
    assert_eq!(clamped.as_deref(), Some("read-only"));
    assert!(lowered);
    assert!(modes::resolve_cli_start_mode("custom", None, Some("full-access"), &[]).is_err());

    // Unknown agent filter returns 404.
    let (status, body) = env.call(json!({ "action": "list", "agent": "nonexistent-agent" }));
    assert_eq!(status, 404);
    assert_eq!(body["code"], "not_found");

    // run rejects all Full access modes without touching sessions.json.
    for (agent, mode) in [
        ("codex", "full-access"),
        ("codex", "agent-full-access"),
        ("codex", "danger-full-access"),
        ("claude-code", "bypassPermissions"),
        ("antigravity", "dangerously-skip-permissions"),
        ("pi", "full-access"),
        ("gemini", "yolo"),
        ("kimi", "auto"),
    ] {
        let (code, body) = env.call(json!({
            "action": "run",
            "project": env.project,
            "agent": agent,
            "mode": mode,
            "prompt": "Review patch",
        }));
        assert_eq!(code, 403, "expected 403 for ({agent}, {mode})");
        assert_eq!(body["code"], "not_allowed");
    }
    assert!(!env.path.join("state/sessions.json").exists());

    // Configured Full access startMode is clamped to STARTED_MAX and sets modeLowered.
    let (clamped, lowered) =
        modes::resolve_cli_start_mode("codex", None, Some("agent-full-access"), &[]).unwrap();
    assert_eq!(clamped.as_deref(), Some("agent"));
    assert!(lowered);
    let (clamped, lowered) =
        modes::resolve_cli_start_mode("claude-code", None, Some("bypassPermissions"), &[]).unwrap();
    assert_eq!(clamped.as_deref(), Some("auto"));
    assert!(lowered);
}

#[test]
fn sessions_filters_by_project_query_and_limit_and_sorts_newest_first() {
    let mut env = TestEnv::new(true);
    let project = env.project.clone();
    let other = env._root.path().join("other-repo");
    fs::create_dir_all(&other).unwrap();
    let mut r1 = session_row("cli-old", &project, Some(CLI_AGENTS_STARTER), 1_000);
    r1["title"] = json!("Alpha review");
    let mut r2 = session_row("cli-new", &project, Some(CLI_AGENTS_STARTER), 5_000);
    r2["title"] = json!("Beta fix");
    let mut r3 = session_row("cli-other", &other, Some(CLI_AGENTS_STARTER), 9_000);
    r3["title"] = json!("Alpha external");
    env.write_sessions(vec![r1, r2, r3]);

    // Filter by registered project name.
    let (status, body) = env.call(json!({ "action": "sessions", "project": "repo-app" }));
    assert_eq!(status, 200);
    let ids: Vec<&str> = body["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["cli-new", "cli-old"]);

    // Filter by query across all projects with wildcard.
    let (status, body) = env.call(json!({
        "action": "sessions",
        "project": "*",
        "query": "alpha",
        "limit": 1
    }));
    assert_eq!(status, 200);
    let rows = body["data"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "cli-other");
}

#[test]
fn send_queues_steers_and_interrupts_active_cli_sessions() {
    let mut env = TestEnv::new(true);
    let rx_codex = env
        .insert_live_session("cli-codex", "codex", "running", true)
        .unwrap();
    let rx_pi = env
        .insert_live_session("cli-pi", "pi", "running", true)
        .unwrap();

    // Queue follow-up when now is omitted/false.
    let (code, body) = env.call(json!({
        "action": "send",
        "id": "cli-codex",
        "prompt": "follow up 1"
    }));
    assert_eq!(code, 200);
    assert_eq!(body["data"]["delivered"], "queued");
    assert_eq!(body["data"]["turn"], 2);

    // Steer active Codex turn when now: true.
    let DispatchReply::Steering(ack) = env.dispatch(json!({
        "action": "send",
        "id": "cli-codex",
        "prompt": "steer now",
        "now": true
    })) else {
        panic!("expected deferred steering confirmation");
    };
    assert!(ack.is_empty());
    let generation = env.local.cli.sessions["cli-codex"]
        .active_generation()
        .unwrap();
    env.steer_result("cli-codex", generation, true);
    let (code, body) = ok_response(ack.try_recv().unwrap().unwrap());
    assert_eq!(code, 200);
    assert_eq!(body["data"]["delivered"], "steered");
    assert_eq!(body["data"]["turn"], 1);
    assert_eq!(
        rx_codex.try_recv().unwrap(),
        RuntimeInput::Steer("steer now".to_owned())
    );

    // Interrupt active non-Codex turn when now: true.
    let (code, body) = env.call(json!({
        "action": "send",
        "id": "cli-pi",
        "prompt": "urgent change",
        "now": true
    }));
    assert_eq!(code, 200);
    assert_eq!(body["data"]["delivered"], "interrupted");
    assert_eq!(body["data"]["turn"], 2);
    assert_eq!(rx_pi.try_recv().unwrap(), RuntimeInput::Cancel);
}

#[test]
fn rejected_or_stale_steering_never_cancels_the_turn_or_enters_history() {
    let mut env = TestEnv::new(true);
    let controls = env
        .insert_live_session("cli-live", "codex", "running", true)
        .unwrap();
    let generation = env.local.cli.sessions["cli-live"]
        .active_generation()
        .unwrap();
    let request = json!({"action":"send","id":"cli-live","prompt":"change target","now":true});
    let DispatchReply::Steering(ack) = env.dispatch(request.clone()) else {
        panic!("expected a deferred reply");
    };
    assert_eq!(
        controls.try_recv().unwrap(),
        RuntimeInput::Steer("change target".into())
    );
    assert!(ack.is_empty());
    assert_eq!(env.call(request).0, 409);
    env.steer_result("cli-live", generation + 1, true);
    assert!(ack.is_empty());
    env.steer_result("cli-live", generation, false);
    assert_eq!(ack.try_recv().unwrap().unwrap_err().code, "busy");
    let session = &env.local.cli.sessions["cli-live"];
    assert_eq!(session.active_generation(), Some(generation));
    assert_eq!(session.status, "running");
    assert!(session.turns[0].parts.is_empty());
    assert!(matches!(
        controls.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn steering_timeout_preserves_a_late_ack_and_teardown_releases_waiters() {
    let mut env = TestEnv::new(true);
    let _controls = env
        .insert_live_session("cli-live", "codex", "running", true)
        .unwrap();
    let generation = env.local.cli.sessions["cli-live"]
        .active_generation()
        .unwrap();
    let request = json!({"action":"send","id":"cli-live","prompt":"revised prompt","now":true});
    let DispatchReply::Steering(ack) = env.dispatch(request.clone()) else {
        panic!("expected a deferred reply");
    };
    assert_eq!(
        smol::block_on(await_steer(ack, Duration::ZERO))
            .unwrap_err()
            .code,
        "unavailable"
    );
    assert_eq!(env.call(request.clone()).0, 409);
    env.steer_result("cli-live", generation, true);
    assert!(
        env.local.cli.sessions["cli-live"].turns[0]
            .to_record()
            .assistant
            .contains("revised prompt")
    );
    let DispatchReply::Steering(ack) = env.dispatch(request) else {
        panic!("expected a new deferred reply");
    };
    env.local.cli.shutdown();
    assert!(ack.is_closed());
    assert_eq!(
        smol::block_on(await_steer(ack, STEER_TIMEOUT))
            .unwrap_err()
            .code,
        "unavailable"
    );
}

#[test]
fn wait_is_event_driven_non_blocking_and_cleans_up_on_disable_timeout_and_abort() {
    let mut env = TestEnv::new(true);
    let _rx = env
        .insert_live_session("cli-live", "codex", "running", true)
        .unwrap();
    let generation = env
        .local
        .cli
        .sessions
        .get("cli-live")
        .unwrap()
        .active_generation()
        .unwrap();

    // 1. Register wait without blocking broker; settle immediately via TurnEvent + TurnEnded.
    let (tx, rx) = bounded(1);
    Call {
        kind: CallKind::Request {
            data: json!({ "action": "wait", "id": "cli-live", "turn": 1, "timeoutSec": 10 }),
            reply: tx,
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    assert!(rx.try_recv().is_err());
    assert_eq!(env.local.cli.waiters.len(), 1);

    let long_reply = "R".repeat(12_500);
    Call {
        kind: CallKind::TurnEvent {
            session_id: "cli-live".to_owned(),
            generation,
            event: RuntimeEvent::Text(long_reply.clone()),
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    Call {
        kind: CallKind::TurnEnded {
            session_id: "cli-live".to_owned(),
            generation,
            outcome: Ok(RuntimeOutcome::Completed),
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    let DispatchReply::Ready(status, body) = rx.try_recv().unwrap() else {
        panic!("expected ready wait result");
    };
    assert_eq!(status, 200);
    assert_eq!(body["data"]["status"], "completed");
    assert_eq!(body["data"]["turn"], 1);
    assert_eq!(body["data"]["reply"], long_reply);
    assert!(env.local.cli.waiters.is_empty());

    // 2. Permission event wakes waiter immediately with awaiting_permission.
    let _rx2 = env
        .insert_live_session("cli-perm", "codex", "running", true)
        .unwrap();
    let gen2 = env
        .local
        .cli
        .sessions
        .get("cli-perm")
        .unwrap()
        .active_generation()
        .unwrap();
    let (tx, rx) = bounded(1);
    Call {
        kind: CallKind::Request {
            data: json!({ "action": "wait", "id": "cli-perm", "turn": 1, "timeoutSec": 10 }),
            reply: tx,
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    Call {
        kind: CallKind::TurnEvent {
            session_id: "cli-perm".to_owned(),
            generation: gen2,
            event: RuntimeEvent::Permission {
                request: "p1".to_owned(),
                title: "Run command".to_owned(),
                detail: "ls".to_owned(),
                options: vec![],
            },
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    let DispatchReply::Ready(status, body) = rx.try_recv().unwrap() else {
        panic!("expected permission wait result");
    };
    assert_eq!(status, 200);
    assert_eq!(body["data"]["status"], "awaiting_permission");
    assert_eq!(body["data"]["permissionCount"], 1);
    assert!(env.local.cli.waiters.is_empty());

    // 3. Disabling cli.agents.enabled aborts active waiter with 403 disabled.
    let _rx3 = env
        .insert_live_session("cli-slow", "codex", "running", true)
        .unwrap();
    let (tx, rx) = bounded(1);
    Call {
        kind: CallKind::Request {
            data: json!({ "action": "wait", "id": "cli-slow", "timeoutSec": 30 }),
            reply: tx,
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    assert_eq!(env.local.cli.waiters.len(), 1);
    let waiter_id = *env.local.cli.waiters.keys().next().unwrap();
    env.local.raw["cli"]["agents"]["enabled"] = json!(false);
    Call {
        kind: CallKind::WaitCheck { waiter_id },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    let DispatchReply::Ready(status, body) = rx.try_recv().unwrap() else {
        panic!("expected disabled wait result");
    };
    assert_eq!(status, 403);
    assert_eq!(body["code"], "disabled");
    assert!(env.local.cli.waiters.is_empty());

    // 4. Timeout and client-abort cleanup.
    env.local.raw["cli"]["agents"]["enabled"] = json!(true);
    let (tx_timeout, rx_timeout) = bounded(1);
    Call {
        kind: CallKind::Request {
            data: json!({ "action": "wait", "id": "cli-slow", "timeoutSec": 1 }),
            reply: tx_timeout,
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    let tid = *env.local.cli.waiters.keys().next().unwrap();
    env.local.cli.waiters.get_mut(&tid).unwrap().deadline_ms = now_ms() - 1;
    Call {
        kind: CallKind::WaitCheck { waiter_id: tid },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    let DispatchReply::Ready(status, body) = rx_timeout.try_recv().unwrap() else {
        panic!("expected timeout wait result");
    };
    assert_eq!(status, 200);
    assert_eq!(body["data"]["status"], "timeout");
    assert!(env.local.cli.waiters.is_empty());

    let (tx_abort, rx_abort) = bounded(1);
    Call {
        kind: CallKind::Request {
            data: json!({ "action": "wait", "id": "cli-slow", "timeoutSec": 10 }),
            reply: tx_abort,
        },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    let aid = *env.local.cli.waiters.keys().next().unwrap();
    drop(rx_abort);
    Call {
        kind: CallKind::WaitCheck { waiter_id: aid },
    }
    .dispatch(
        &mut env.local,
        &env.path,
        &mut env.resume,
        &mut env.workspace,
        &env.responses,
    );
    assert!(env.local.cli.waiters.is_empty());
}

#[test]
fn show_and_history_paginate_live_turns_and_budget_turn_text() {
    let mut env = TestEnv::new(true);
    let _ = env.insert_live_session("cli-hist", "codex", "ready", false);
    let session = env.local.cli.sessions.get_mut("cli-hist").unwrap();
    session.turns[0].push_text("First answer");
    let mut turn2 = LiveTurn::new(2, "codex".to_owned(), "Second question".to_owned());
    turn2.push_step("[tool: Read file (completed)]".to_owned());
    turn2.push_text("Second answer");
    session.turns.push(turn2);

    let (status, shown) = env.call(json!({ "action": "show", "id": "cli-hist" }));
    assert_eq!(status, 200);
    assert_eq!(shown["data"]["totalTurns"], 2);
    assert_eq!(shown["data"]["reply"], "Second answer");

    let (status, hist) = env.call(json!({
        "action": "history",
        "id": "cli-hist",
        "before": 2,
        "limit": 1
    }));
    assert_eq!(status, 200);
    assert_eq!(hist["data"]["totalTurns"], 2);
    assert_eq!(hist["data"]["moreBefore"], Value::Null);
    let turns = hist["data"]["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["number"], 1);
    assert_eq!(turns[0]["reply"], "First answer");

    // Budgeted formatting preserves final reply under 24 KiB.
    let huge_user = "U".repeat(30_000);
    let huge_assistant = format!("{}\n\nFINAL-REPLY", "S".repeat(30_000));
    let formatted = store::format_history_turn(
        &huge_user,
        &huge_assistant,
        Some("FINAL-REPLY"),
        "Codex",
        HISTORY_TURN_BYTES,
    );
    assert!(formatted.len() <= HISTORY_TURN_BYTES);
    assert!(formatted.contains("FINAL-REPLY"));
}

#[test]
fn remote_host_without_connected_hosts_fails_closed_with_404() {
    let mut env = TestEnv::new(true);
    let (status, body) = env.call(json!({ "action": "list", "host": "unknown-box" }));
    assert_eq!(status, 404);
    assert_eq!(body["code"], "not_found");

    let (status, body) = env.call(json!({ "action": "sessions", "host": "unknown-box" }));
    assert_eq!(status, 404);
    assert_eq!(body["code"], "not_found");
}

#[test]
fn async_request_round_trips_through_wake_channel_without_blocking() {
    let mut env = TestEnv::new(true);
    let wake = env.local.turns.wake.clone();
    let pending = env.local.turns.pending.clone();
    let (status, body) = smol::block_on(async {
        smol::future::zip(
            async {
                match pending.recv().await.unwrap() {
                    Next::Cli(call) => {
                        call.dispatch(
                            &mut env.local,
                            &env.path,
                            &mut env.resume,
                            &mut env.workspace,
                            &env.responses,
                        );
                    }
                    _ => panic!("expected Next::Cli"),
                }
            },
            request(&wake, json!({ "action": "status" })),
        )
        .await
        .1
    });
    assert_eq!(status, 200);
    assert_eq!(body, json!({ "ok": true, "data": { "enabled": true } }));
}
