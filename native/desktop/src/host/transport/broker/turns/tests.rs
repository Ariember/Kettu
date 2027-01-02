use super::*;
use crate::host::{
    WireMessage,
    stream::AppendKind,
    transport::broker::{
        integration::fixture,
        tests::{cold, finish, receive},
    },
};
use std::fs;

fn command(connection: &Connection, id: usize, request: Request) {
    connection
        .commands
        .send_blocking(CommandLine {
            v: VERSION,
            id,
            request,
        })
        .unwrap();
}

#[track_caller]
fn update(connection: &Connection) -> Update {
    match receive(connection, 100) {
        Update::Failure(failure) => panic!("broker action failed: {}", failure.code()),
        Update::Error { error, .. } => panic!("broker error: {error}"),
        Update::Catalog { .. } | Update::Ready => panic!("unexpected sidecar handoff"),
        result => result,
    }
}

fn settled(connection: &Connection, id: usize, epoch: u32, expected: &str) {
    let start = Instant::now();
    let mut streamed = false;
    let mut answer = String::new();
    loop {
        assert!(start.elapsed() < Duration::from_secs(150));
        match update(connection) {
            Update::Thread {
                id: row,
                epoch: current,
                messages,
                append,
                running,
                ..
            } => {
                assert_eq!((row, current), (id, Some(epoch)));
                for row in messages {
                    match row.message {
                        WireMessage::Assistant { text, .. } => {
                            streamed |= running && !text.is_empty();
                            answer = text;
                        }
                        WireMessage::Permission { approved: None, .. } => {
                            panic!("unexpected tool request")
                        }
                        _ => {}
                    }
                }
                if let Some(suffix) = append
                    && suffix.kind == AppendKind::Assistant
                {
                    assert_eq!(answer.len(), suffix.base_bytes);
                    answer.push_str(&suffix.text);
                    streamed = true;
                }
                if !running {
                    if !expected.is_empty() {
                        assert!(streamed, "no live answer");
                        assert!(answer.contains(expected), "answer did not match");
                    }
                    return;
                }
            }
            Update::Accepted { id: row } => assert_eq!(row, id),
            _ => {}
        }
    }
}

#[test]
#[ignore = "sends two short harmless prompts to the signed-in local Codex app-server"]
fn installed_codex_streams_rebinds_cancels_and_resumes() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("isolated");
    fixture(root.path(), &project);
    let profile = resolve_profile(Some(root.path()), false).unwrap();
    fs::write(
        profile.join("settings.json"),
        json!({
            "version":1,"desktopPreferences":{"builtin":{"off":["codex"]}}
        })
        .to_string(),
    )
    .unwrap();
    let project = project.to_str().unwrap().to_owned();
    let connection = cold(root.path());
    let id = 1;
    command(
        &connection,
        id,
        Request::CheckAgent {
            token: 42,
            project: project.clone(),
            agent: "codex".into(),
            preview: false,
            accept: None,
            model: None,
        },
    );
    assert!(matches!(
        update(&connection),
        Update::Agent {
            id: 1,
            token: 42,
            ..
        }
    ));
    command(
        &connection,
        id,
        Request::Create {
            epoch: 1,
            project,
            agent: "codex".into(),
            model: None,
            mode: None,
            worktree: None,
            text: "Reply only with OINAS-STREAM-ONE. Do not use tools or inspect files.".into(),
        },
    );
    assert!(matches!(update(&connection), Update::Created { id: 1, .. }));
    assert!(matches!(
        update(&connection),
        Update::Thread {
            id: 1,
            running: true,
            ..
        }
    ));
    let read_session = || {
        let index: Value =
            serde_json::from_slice(&fs::read(profile.join("state/sessions.json")).unwrap())
                .unwrap();
        assert_eq!(index["sessions"].as_array().unwrap().len(), 1);
        index["sessions"][0].clone()
    };
    let session = read_session()["id"].as_str().unwrap().to_owned();
    command(&connection, id, Request::Detach { epoch: 1 });
    let id = 2;
    command(
        &connection,
        id,
        Request::Open {
            epoch: 2,
            session: session.clone(),
        },
    );
    settled(&connection, id, 2, "OINAS-STREAM-ONE");
    let upstream = read_session()["acpSessionId"].as_str().unwrap().to_owned();
    assert!(!upstream.is_empty());
    command(
        &connection,
        id,
        Request::Prompt {
            text: "Reply only with OK. Do not use tools.".into(),
        },
    );
    command(&connection, id, Request::Cancel);
    settled(&connection, id, 2, "");
    command(
        &connection,
        id,
        Request::Prompt {
            text: "Reply only with OINAS-STREAM-TWO. Do not use tools or inspect files.".into(),
        },
    );
    settled(&connection, id, 2, "OINAS-STREAM-TWO");
    assert_eq!(read_session()["acpSessionId"], upstream);
    finish(connection);
    let page = history::open_with_cursor(&profile, 1, 3, &session).unwrap();
    let rows = page.frames[0]["messages"].as_array().unwrap();
    for expected in ["OINAS-STREAM-ONE", "OINAS-STREAM-TWO"] {
        assert_eq!(
            rows.iter()
                .filter(|m| m["kind"] == "assistant"
                    && m["text"].as_str().is_some_and(|s| s.contains(expected)))
                .count(),
            1
        );
    }
}

#[test]
fn first_prompt_publishes_the_saved_title_without_a_thread_subscription() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("isolated");
    fixture(root.path(), &repo);
    let path = resolve_profile(Some(root.path()), false).unwrap();
    let _lock = ProfileLock::acquire(&path).unwrap();
    let mut resume = Resume::new(Some(&catalog::catalog(&path).unwrap()));
    let mut turns = Turns::default();
    let (responses, events) = async_channel::unbounded();
    for initial in [None, Some("Manual title")] {
        let reply = resume
            .archives
            .sessions_with_state(
                &path,
                &json!({"action":"createLocal","agentId":"codex","options":{},
                        "projectPath": repo, "title": initial}),
                &resume.projects,
                &resume.sessions,
                None,
                now_ms() as u64,
            )
            .unwrap();
        resume.update_directory("sessions", &reply).unwrap();
        let key = reply["session"]["id"].as_str().unwrap();
        let writer = Writer::open(&path, key).unwrap();
        let plan = PlannedTurn {
            turn: Turn {
                text: "> Quoted context\nFix the sidebar".into(),
                cwd: repo.clone(),
                agent: "codex".into(),
                program: std::env::current_exe().unwrap(),
                args: vec![],
                environment: Default::default(),
                provider: None,
                resume: None,
                model: None,
                mode: None,
                effort: None,
                files: vec![],
                images: vec![],
                mcp_servers: vec![],
            },
            routes: Default::default(),
            skill_context: None,
            submission: None,
            media: Default::default(),
            builtin: None,
            job: None,
        };
        // Hold the turn at worktree setup, before a driver or final summary can run.
        turns
            .start(
                writer,
                plan,
                1,
                1,
                key,
                0,
                false,
                Some("setup".into()),
                &resume,
                &responses,
            )
            .unwrap();
        if initial.is_none() {
            let Update::SessionTitle {
                session,
                handle,
                title,
            } = events.try_recv().unwrap().unwrap().update
            else {
                panic!("expected a session title");
            };
            assert_eq!(session, key);
            assert_eq!(handle, reply["session"]["handle"]);
            assert_eq!(title, "Fix the sidebar");
            assert_eq!(
                catalog::catalog(&path).unwrap()["sessions"][0]["title"],
                title
            );
        }
        assert!(events.is_empty());
        turns.shutdown().unwrap();
    }
}

#[test]
fn a_partial_job_response_is_never_a_successful_report() {
    let mut progress = jobs::Progress::default();
    progress.record(&runtime::Event::Text("x".repeat(4 * 1024 * 1024)));
    progress.record(&runtime::Event::Text("suffix".into()));
    assert_eq!(progress.output(), Err("output_too_large"));
    progress.record(&runtime::Event::Reasoning("working".into()));
    progress.record(&runtime::Event::Text("final".into()));
    assert_eq!(progress.output(), Ok("final"));
}

#[test]
fn builtin_tool_round_trip_observes_live_grants_and_persists_the_plan() {
    use std::io::{Read, Write};
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("isolated");
    fixture(root.path(), &repo);
    let path = resolve_profile(Some(root.path()), false).unwrap();
    let _lock = ProfileLock::acquire(&path).unwrap();
    let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
    let catalog = catalog::catalog(&path).unwrap();
    let mut resume = Resume::new(Some(&catalog));
    let (responses, _events) = async_channel::unbounded();
    let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
    let reply = resume
        .archives
        .sessions_with_state(
            &path,
            &json!({"action":"createLocal","agentId":"codex","options":{},"projectPath":repo}),
            &resume.projects,
            &resume.sessions,
            Some(&mut local.prepared),
            now_ms() as u64,
        )
        .unwrap();
    resume.update_directory("sessions", &reply).unwrap();
    let session = reply["session"]["id"].as_str().unwrap().to_owned();
    resume
        .rows
        .insert("1".to_owned(), json!({"session":session,"epoch":1}));
    let mut writer = Writer::open(&path, &session).unwrap();
    let live_start = writer.next_position();
    writer.start("test", now_ms() as u64).unwrap();
    writer
        .apply(
            &runtime::Event::Session("isolated-thread".into()),
            now_ms() as u64,
        )
        .unwrap();
    let mut servers = Vec::new();
    let builtin = tools::bind(
        &path,
        &local.raw,
        "codex",
        false,
        1,
        local.turns.wake.clone(),
        &mut servers,
    )
    .unwrap()
    .unwrap();
    let port = builtin.port();
    let (controls, _input) = mpsc::channel();
    let (_updates, changes) = async_channel::unbounded();
    local.turns.running.insert(
        1,
        Active {
            session: session.clone(),
            id: 1,
            epoch: 1,
            writer,
            live_start,
            board_started: false,
            projection: Projection::new(&session, 1, 1, 0, false),
            length: 0,
            driver: Some(Driver {
                controls,
                changes,
                worker: None,
            }),
            waiting: None,
            _media: Default::default(),
            stopped: false,
            steering: None,
            send_now: None,
            approvals: Default::default(),
            builtin: Some(builtin),
            routes: Default::default(),
            job: None,
        },
    );
    let endpoint = servers.pop().unwrap();
    let target = endpoint["url"]
        .as_str()
        .unwrap()
        .strip_prefix(&format!("http://127.0.0.1:{port}"))
        .unwrap();
    let body=json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"set_plan","arguments":{"steps":[{"content":"Verify","status":"in_progress"}]}}}).to_string();
    let mut http = format!(
        "POST {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    for header in endpoint["headers"].as_array().unwrap() {
        http.push_str(&format!(
            "{}: {}\r\n",
            header["name"].as_str().unwrap(),
            header["value"].as_str().unwrap()
        ));
    }
    http.push_str("\r\n");
    http.push_str(&body);
    for revoked in [false, true] {
        if revoked {
            local.raw["version"] = json!(1);
            local.raw["mcp"] = json!({"kettu":{"off":["codex"]}});
        }
        let bytes = http.clone();
        let client = thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream.write_all(bytes.as_bytes()).unwrap();
            let mut output = String::new();
            stream.read_to_string(&mut output).unwrap();
            let (_, body) = output.split_once("\r\n\r\n").unwrap();
            serde_json::from_str::<Value>(body).unwrap()
        });
        let (_send, requests) = bounded(1);
        let Next::Tool(call) = next_command(
            &requests,
            &local.turns.pending,
            None,
            Some(now_ms() + 5000),
            None,
            None,
        )
        .unwrap() else {
            panic!("missing MCP request")
        };
        call.dispatch(&mut local, &path, &mut resume, &mut workspace, &responses);
        let result = client.join().unwrap();
        if revoked {
            assert_eq!(result["result"]["isError"], true);
        } else {
            assert_eq!(result["result"]["structuredContent"]["next"], "Verify");
        }
    }
    drop(_input);
    let active = local.turns.running.get_mut(&1).unwrap();
    active.stop();
    assert!(active.builtin.as_ref().unwrap().is_cancelled());
    assert!(local.turns.grant(1).is_none());
    local.turns.shutdown().unwrap();
    let page = history::open_with_cursor(&path, 1, 1, &session).unwrap();
    assert!(
        page.frames
            .iter()
            .any(|f| f["info"]["taskPlan"].is_object())
    );
}

#[test]
fn full_access_turns_accept_a_live_native_tool_endpoint() {
    let root = tempfile::tempdir().unwrap();
    let path = resolve_profile(Some(root.path()), false).unwrap();
    let _lock = ProfileLock::acquire(&path).unwrap();
    let local = Local::load(Target::Live { zh: false }, &path).unwrap();
    for (agent, mode, args) in [
        ("codex", "agent-full-access", "app-server"),
        ("pi", "full-access", "--mode rpc --no-themes"),
        (
            "opencode",
            "full-access",
            "serve --stdio --hostname 127.0.0.1 --port 0",
        ),
        ("gemini", "yolo", "--acp"),
        (
            "antigravity",
            "dangerously-skip-permissions",
            "acp --dangerously-skip-permissions",
        ),
    ] {
        let mut servers = vec![];
        assert!(tools::can_dispatch(agent, Some(mode)));
        let server = tools::bind(
            &path,
            &local.raw,
            agent,
            true,
            1,
            local.turns.wake.clone(),
            &mut servers,
        )
        .unwrap_or_else(|reason| panic!("{agent}: {reason}"))
        .expect("native MCP enabled");
        assert_eq!(servers[0]["name"], "kettu");
        assert!(
            servers[0]["url"]
                .as_str()
                .unwrap()
                .contains(&format!(":{}", server.port()))
        );
        let turn = Turn {
            agent: agent.into(),
            program: std::env::current_exe().unwrap(),
            args: args.split_whitespace().map(str::to_owned).collect(),
            cwd: path.clone(),
            resume: None,
            model: None,
            mode: Some(mode.into()),
            effort: None,
            text: "Check the plan".into(),
            files: vec![],
            images: vec![],
            environment: Default::default(),
            provider: None,
            mcp_servers: servers,
        };
        assert!(turn.supports(), "{agent} rejected the native MCP endpoint");
    }
}

#[test]
fn memory_approval_checks_the_persisted_card_and_rejects_replays() {
    use kettu_host_core::desktop::management::turn;
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("isolated");
    fixture(root.path(), &repo);
    let path = resolve_profile(Some(root.path()), false).unwrap();
    let _lock = ProfileLock::acquire(&path).unwrap();
    let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
    let mut resume = Resume::new(Some(&catalog::catalog(&path).unwrap()));
    let reply = resume
        .archives
        .sessions_with_state(
            &path,
            &json!({"action":"createLocal","agentId":"codex","options":{},"projectPath":repo}),
            &resume.projects,
            &resume.sessions,
            Some(&mut local.prepared),
            now_ms() as u64,
        )
        .unwrap();
    resume.update_directory("sessions", &reply).unwrap();
    let session = reply["session"]["id"].as_str().unwrap();
    let mut writer = Writer::open(&path, session).unwrap();
    writer.start("test", now_ms() as u64).unwrap();
    writer
        .apply(
            &runtime::Event::Session("memory-approval-thread".into()),
            now_ms() as u64,
        )
        .unwrap();
    let args = json!({"layer":"global","title":"Tools","description":"tooling","body":"Run tests"});
    let (_, entry) = local
        .memories
        .write(
            &path,
            &resume.projects,
            session,
            "remember",
            args.as_object().unwrap(),
            false,
        )
        .unwrap();
    writer.add_memory(entry, now_ms() as u64).unwrap();
    writer.finish(Err("interrupted"), now_ms() as u64).unwrap();
    let page = history::open_with_cursor(&path, 1, 1, session).unwrap();
    let frame = page.frames[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["info"]["review"].is_object())
        .expect("visible review");
    let review = &frame["info"]["review"];
    let anchor = &frame["anchor"];
    assert_eq!(review["risk"], "high");
    assert_eq!(
        review["warning"],
        "Global memory applies across all projects."
    );
    let mut link = json!({"action":"botLink","target":"open_memory","anchor":anchor,"digest":review["digest"]});
    assert_eq!(
        turn::open_memory(&path, &resume.projects, session, &link),
        Err("operation_restricted")
    );
    let mut decision =
        json!({"action":"decide","anchor":anchor,"digest":"stale","decision":"remember"});
    assert_eq!(
        turn::review_memory(
            &path,
            &resume.projects,
            session,
            &decision,
            &mut local.memories
        ),
        Err("conflict")
    );
    assert!(!path.join("memory/global/tools.md").exists());
    decision["digest"] = review["digest"].clone();
    let result = turn::review_memory(
        &path,
        &resume.projects,
        session,
        &decision,
        &mut local.memories,
    )
    .unwrap();
    assert_eq!(result["status"], "accepted");
    assert!(path.join("memory/global/tools.md").exists());
    assert_eq!(
        turn::open_memory(&path, &resume.projects, session, &link),
        Err("conflict")
    );
    let reopened = history::open_with_cursor(&path, 1, 1, session).unwrap();
    let card = reopened.frames[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| &f["anchor"] == anchor)
        .unwrap();
    link["digest"] = card["info"]["review"]["digest"].clone();
    let opened = turn::open_memory(&path, &resume.projects, session, &link).unwrap();
    assert_eq!(
        opened["openMemory"],
        json!({"layer":"global","entryId":"tools"})
    );
    assert!(!opened.to_string().contains("Run tests"));
    assert_eq!(
        turn::open_memory(&path, &resume.projects, "other", &link),
        Err("not_found")
    );
    assert_eq!(
        turn::review_memory(
            &path,
            &resume.projects,
            session,
            &decision,
            &mut local.memories
        ),
        Err("conflict")
    );
}
