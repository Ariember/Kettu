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
