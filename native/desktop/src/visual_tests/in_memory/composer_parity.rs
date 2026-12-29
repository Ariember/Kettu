use super::{CASES, Harness, bounds};
use crate::{Message, Session, composer::ComposerMenu, queue::Item};
use gpui::{MouseButton, ScrollDelta, ScrollEvent, point, px};
use serde_json::{Value, json};
use std::time::Duration;

type WorkflowRequests = async_channel::Receiver<super::host::CommandLine>;

fn workflow_draft() -> (Harness, WorkflowRequests) {
    let mut h = Harness::new(true, false, 960., 760., vec![]);
    let (mut fixture, requests) = super::host::Host::fixture();
    fixture.ready = true;
    h.update(|app, window, cx| {
        app.demo = false;
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.settings.workflow.enabled = true;
        app.settings.send_with_enter = true;
        app.sessions[0].project = "/one".into();
        app.sessions[0].live.agent_id = "codex".into();
        app.sessions[0].live.checked = Some(
            serde_json::from_value(json!({
                "id":"codex", "name":"Codex", "state":"available", "models":[], "modes":[]
            }))
            .unwrap(),
        );
        app.composer.set_value("Draft".into(), window, cx);
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    let trigger = bounds("composer-mode-workflow").unwrap().center();
    h.window.simulate_mouse_move(trigger);
    h.window.simulate_click(trigger, MouseButton::Left);
    h.draw();
    assert!(bounds("composer-workflow-send").is_ok());
    assert!(bounds("composer-send-btn").is_err());
    (h, requests)
}

fn workflow_request(requests: &WorkflowRequests, action: &str) -> (u32, Value) {
    use super::host::Request;
    let mut matching =
        std::iter::from_fn(|| requests.try_recv().ok()).filter_map(|line| match line.request {
            Request::Service {
                service: "workflows",
                token,
                data,
            } if data["action"] == action => Some((token, data)),
            Request::Create { .. } | Request::Prompt { .. } | Request::Queue { .. } => {
                panic!("Workflow sent as chat")
            }
            _ => None,
        });
    let request = matching.next().expect("missing workflow request");
    assert!(matching.next().is_none(), "duplicate workflow request");
    request
}

fn receive_workflow_list(h: &mut Harness, requests: &WorkflowRequests) {
    let (token, _) = workflow_request(requests, "list");
    h.update(|app, window, cx| {
        app.receive_workflows(0, token, Ok(json!({
            "action":"list","workflows":[{
                "id":"wf-a","name":"Alpha","source":"user","approval":"approved","usable":true,
                "stepCount":1,"steps":[{"id":"s","name":"Build","mode":"auto","by":"agent","handIn":"code"}]
            }]
        })), window, cx);
    });
    h.draw();
}

#[test]
fn live_workflow_gallery_retries_failed_loads_and_refreshes_after_install() {
    let (mut h, requests) = workflow_draft();
    let (token, _) = workflow_request(&requests, "list");
    h.update(|app, window, cx| {
        app.receive_workflows(0, token, Err("timeout".into()), window, cx);
    });
    h.draw();
    let retry = bounds("wf-err-retry").unwrap().center();
    h.window.simulate_mouse_move(retry);
    h.window.simulate_click(retry, MouseButton::Left);
    h.draw();
    let (retry_token, _) = workflow_request(&requests, "list");
    h.update(|app, window, cx| {
        app.receive_workflows(
            0,
            retry_token,
            Ok(json!({"action":"list","workflows":[]})),
            window,
            cx,
        );
    });
    h.draw();
    assert!(bounds("wf-err-retry").is_err());
    assert!(bounds("composer-workflow-first").is_err());
    h.update(|app, window, cx| {
        app.receive_workflows(0, 0, Ok(json!({"event":"changed"})), window, cx);
    });
    receive_workflow_list(&mut h, &requests);
    assert!(bounds("composer-workflow-first").is_ok());
    h.read(|app, cx| assert_eq!(app.composer.value(cx), "Draft"));
}

#[test]
fn workflow_mode_without_a_project_opens_the_picker_and_keeps_the_draft() {
    let mut h = Harness::new(true, false, 720., 660., vec![]);
    h.update(|app, window, cx| {
        app.sessions.push(Session::new(
            "fixture".into(),
            "Review",
            "CodexMark",
            vec![Message::User("Review".into())],
        ));
        app.composer.set_value("Draft".into(), window, cx);
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    let trigger = bounds("composer-mode-workflow").unwrap().center();
    h.window.simulate_mouse_move(trigger);
    h.window.simulate_click(trigger, MouseButton::Left);
    h.draw();
    h.read(|app, _| assert_eq!(app.composer.open_menu, Some(ComposerMenu::Project)));
    h.window.simulate_input("fixture");
    h.draw();
    h.window.simulate_keystroke("enter");
    h.draw();
    h.read(|app, cx| {
        assert_eq!(app.sessions[0].project, "fixture");
        assert!(app.is_workflow_text_only(0));
        assert_eq!(app.composer.value(cx), "Draft");
    });
}

#[test]
fn live_workflow_mode_on_an_existing_chat_keeps_the_draft_and_starts_from_that_session() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Test".into())]);
        let requests = super::composer::connect_session_fixture(&mut h);
        h.update(|app, window, cx| {
            app.settings.send_with_enter = true;
            app.settings.usage_composer_pills[0] = true;
            app.sessions[0].context_percent = Some(86);
            app.sessions[0].project = "/one".into();
            app.sessions[0].live.agent_id = "codex".into();
            app.composer.set_value("Draft".into(), window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let track = bounds("composer-mode-track").unwrap();
        assert!(bounds("composer-context").unwrap().right() <= track.left());
        assert!(track.right() <= px(width));
        for button in [
            "composer-mode-workflow",
            "composer-mode-chat",
            "composer-mode-workflow",
        ] {
            let trigger = bounds(button).unwrap().center();
            h.window.simulate_mouse_move(trigger);
            h.window.simulate_click(trigger, MouseButton::Left);
            h.draw();
            h.read(|app, cx| {
                assert_eq!(
                    app.is_workflow_text_only(0),
                    button == "composer-mode-workflow"
                );
                assert_eq!(app.composer.value(cx), "Draft");
            });
        }
        receive_workflow_list(&mut h, &requests);
        let card = bounds("composer-workflow-first").unwrap().center();
        h.window.simulate_mouse_move(card);
        h.window.simulate_click(card, MouseButton::Left);
        h.draw();
        h.window.simulate_keystroke("enter");
        h.draw();
        let (_, start) = workflow_request(&requests, "start");
        assert_eq!(start["workflowId"], "wf-a");
        assert_eq!(start["projectPath"], "/one");
        assert_eq!(start["from"]["sessionId"], "files");
        assert_eq!(start["text"], "Draft");
    }
}

#[test]
fn live_workflow_enter_plans_once_and_a_new_project_starts_without_previous_yaml() {
    let (mut h, requests) = workflow_draft();
    h.window.simulate_keystroke("enter");
    h.draw();
    h.window.simulate_keystroke("enter");
    h.draw();
    let (token, first) = workflow_request(&requests, "plan");
    assert_eq!(first["projectPath"], "/one");
    assert_eq!(first["prompt"], "Draft");
    h.update(|app, window, cx| {
        app.receive_workflows(0, token, Ok(json!({
            "action":"plan", "yaml":"format: 2\nname: One", "summary":"First", "valid":true, "stepCount":1
        })), window, cx);
        assert!(app.live_workflows.owns_composer_plan(0, "/one"));
        assert!(!app.live_workflows.owns_composer_plan(1, "/one"));
        app.sessions[0].project = "/two".into();
        app.composer.set_value("Next".into(), window, cx);
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    h.window.simulate_keystroke("enter");
    h.draw();
    let (_, second) = workflow_request(&requests, "plan");
    assert_eq!(second["projectPath"], "/two");
    assert_eq!(second["prompt"], "Next");
    assert!(second.get("currentYaml").is_none());
}

#[test]
fn live_workflow_start_keeps_the_draft_on_failure_and_never_clears_new_input() {
    let (mut h, requests) = workflow_draft();
    receive_workflow_list(&mut h, &requests);
    let card = bounds("composer-workflow-first").unwrap().center();
    h.window.simulate_mouse_move(card);
    h.window.simulate_click(card, MouseButton::Left);
    h.draw();
    let send = bounds("composer-workflow-send").unwrap().center();
    h.window.simulate_mouse_move(send);
    h.window.simulate_click(send, MouseButton::Left);
    h.draw();
    let (token, start) = workflow_request(&requests, "start");
    assert_eq!(start["workflowId"], "wf-a");
    assert!(start.get("from").is_none());
    assert_eq!(start["text"], "Draft");
    h.update(|app, window, cx| {
        assert_eq!(app.composer.value(cx), "Draft");
        app.receive_workflows(0, token, Err("timeout".into()), window, cx);
        assert_eq!(app.composer.value(cx), "Draft");
        app.composer.focus(window, cx);
    });
    h.draw();
    h.window.simulate_keystroke("enter");
    h.draw();
    let (retry, _) = workflow_request(&requests, "start");
    h.update(|app, window, cx| {
        app.composer.set_value("Updated".into(), window, cx);
        app.receive_workflows(
            0,
            retry,
            Ok(json!({"action":"start","taskId":"task-a"})),
            window,
            cx,
        );
        assert_eq!(app.composer.value(cx), "Updated");
        assert!(app.page == crate::Page::Chat);
    });
}

#[test]
fn model_rail_previews_until_a_model_is_confirmed_and_escape_restores_the_draft() {
    use super::host::{Host, Request};

    for commit in [false, true] {
        let mut h = Harness::new(commit, !commit, 960., 700., vec![]);
        let (mut fixture, requests) = Host::fixture();
        fixture.ready = true;
        let agent = |id: &str| {
            json!({
                "id": id, "name": id, "state":"available", "modes":[],
                "model":"first", "models":[{"id":"first","name":"First"},{"id":"next","name":"Next"}]
            })
        };
        h.update(|app, window, cx| {
            app.demo = false;
            app.host = Some(fixture);
            app.live = Some(Default::default());
            app.live.as_mut().unwrap().agents = Some(
                serde_json::from_value(json!([agent("codex"), agent("claude-code")])).unwrap(),
            );
            app.sessions[0].live.agent_id = "codex".into();
            app.sessions[0].live.checked = Some(serde_json::from_value(agent("codex")).unwrap());
            app.composer.set_value("Draft".into(), window, cx);
            app.composer.focus(window, cx);
            app.toggle_composer_menu(ComposerMenu::Model, Default::default(), cx);
        });
        h.draw();
        h.window.simulate_keystroke("left");
        h.draw();
        h.window.simulate_keystroke("down");
        h.draw();
        h.update(|app, _, cx| {
            let slot = &mut app.sessions[0].live;
            assert_eq!(slot.agent_id, "codex");
            let preview = slot.preview.as_mut().unwrap();
            assert_eq!(preview.id, "claude-code");
            preview.checked = Some(serde_json::from_value(agent("claude-code")).unwrap());
            cx.notify();
        });
        h.draw();
        h.window
            .simulate_keystroke(if commit { "enter" } else { "right" });
        h.draw();
        h.window.simulate_keystroke("down");
        h.draw();
        h.read(|app, _| {
            assert_eq!(app.composer.open_menu, Some(ComposerMenu::Model));
            assert_eq!(app.sessions[0].live.agent_id, "codex");
        });
        h.window
            .simulate_keystroke(if commit { "enter" } else { "escape" });
        h.draw();
        h.update(|app, window, cx| {
            let slot = &app.sessions[0].live;
            assert_eq!(slot.agent_id, if commit { "claude-code" } else { "codex" });
            assert!(slot.preview.is_none());
            assert_eq!(app.composer.open_menu, None);
            assert_eq!(app.composer.value(cx), "Draft");
            assert!(app.composer.editor_focused(window, cx));
        });
        let confirmed =
            std::iter::from_fn(|| requests.try_recv().ok()).find_map(|line| match line.request {
                Request::CheckAgent {
                    accept: Some(_),
                    model,
                    ..
                } => model,
                _ => None,
            });
        assert_eq!(confirmed.as_deref(), commit.then_some("next"));
    }
}

#[test]
fn project_search_wraps_from_recent_to_the_first_sidebar_pin() {
    let mut h = Harness::new(true, false, 720., 660., vec![]);
    h.update(|app, window, cx| {
        for id in 0..12 {
            app.sessions.push(Session::new(
                format!("fixture-{id}"),
                "Review",
                "CodexMark",
                vec![Message::User("Review".into())],
            ));
        }
        app.sidebar.pinned_projects = vec!["fixture-5".into(), "fixture-2".into()];
        app.composer.set_value("Draft".into(), window, cx);
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    let trigger = bounds("composer-tray-project-new").unwrap().center();
    h.window.simulate_mouse_move(trigger);
    h.window.simulate_click(trigger, MouseButton::Left);
    h.draw();
    h.window.simulate_input("fixture");
    h.draw();
    let pin = bounds("composer-project-highlight").unwrap();
    h.window.simulate_keystroke("up");
    h.draw();
    h.draw();
    assert!(bounds("composer-project-highlight").unwrap().top() > pin.bottom());
    h.window.simulate_keystroke("down");
    h.draw();
    assert_eq!(bounds("composer-project-highlight").unwrap(), pin);
    h.window.simulate_keystroke("enter");
    h.draw();
    h.update(|app, window, cx| {
        assert_eq!(app.sessions[0].project, "fixture-5");
        assert_eq!(app.composer.value(cx), "Draft");
        assert!(app.composer.editor_focused(window, cx));
    });
}

fn queued_session(zh: bool, dark: bool, width: f32, height: f32) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Original".into())],
    );
    h.update(|app, window, cx| {
        app.sessions[0].running = true;
        app.sessions[0].queue.replace(
            (0..7)
                .map(|i| Item {
                    entry: format!("item-{i}"),
                    text: format!("Message {i}"),
                    editable: true,
                })
                .collect(),
            false,
        );
        app.composer.set_value("Draft".into(), window, cx);
        app.composer.focus(window, cx);
        cx.notify();
    });
    h.draw();
    h
}

#[test]
fn queue_fans_above_the_editor_and_wheel_and_escape_stay_in_the_queue() {
    for (zh, dark, width, height) in CASES {
        let mut h = queued_session(zh, dark, width, height);
        let send = bounds("composer-send-btn").unwrap();
        let tab = bounds("queue-card-0").unwrap();
        assert!(bounds("queue-card-1").is_err());
        h.window.simulate_mouse_move(tab.center());
        h.draw();
        assert_eq!(bounds("queue-card-0").unwrap(), tab);
        assert!(bounds("queue-card-2").unwrap().bottom() < bounds("queue-card-1").unwrap().top());
        assert!(bounds("queue-card-1").unwrap().bottom() < tab.top());
        assert!(bounds("queue-card-3").is_err());
        h.window.simulate_event(ScrollEvent {
            position: tab.center(),
            delta: ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        h.draw();
        assert_eq!(bounds("queue-card-1").unwrap(), tab);
        assert!(bounds("queue-card-0").is_err());
        assert!(bounds("queue-card-3").unwrap().bottom() < tab.top());
        assert_eq!(bounds("composer-send-btn").unwrap(), send);
        h.window.simulate_keystroke("escape");
        h.draw();
        assert_eq!(bounds("queue-card-0").unwrap(), tab);
        assert!(bounds("queue-card-1").is_err());
        h.update(|app, window, cx| {
            assert!(app.sessions[0].running);
            assert_eq!(app.composer.value(cx), "Draft");
            assert!(app.composer.editor_focused(window, cx));
        });
    }
}

#[test]
fn queue_navigation_returns_to_the_editor_when_one_message_remains() {
    let mut h = queued_session(false, false, 960., 760.);
    let tab = bounds("queue-card-0").unwrap().center();
    h.window.simulate_mouse_move(tab);
    h.window.simulate_click(tab, MouseButton::Left);
    h.draw();
    h.window.simulate_keystroke("end");
    h.draw();
    assert!(bounds("queue-card-6").is_ok());
    h.update(|app, window, cx| {
        assert!(!app.composer.editor_focused(window, cx));
        let last = app.sessions[0].queue.items.last().unwrap().clone();
        app.sessions[0].queue.replace(vec![last], false);
        cx.notify();
    });
    h.draw();
    h.window.simulate_input("!");
    h.draw();
    h.update(|app, window, cx| {
        assert!(app.composer.editor_focused(window, cx));
        assert_eq!(app.composer.value(cx), "Draft!");
        assert_eq!(app.sessions[0].queue.items[0].entry, "item-6");
    });
}

#[test]
fn queue_leaves_after_a_delay_and_keyboard_navigation_reaches_the_last_editable_row() {
    let mut h = queued_session(true, true, 720., 660.);
    let tab = bounds("queue-card-0").unwrap();
    h.window.simulate_mouse_move(tab.center());
    h.draw();
    h.window.simulate_mouse_move(point(px(24.), px(36.)));
    h.draw();
    h.app.advance_clock(Duration::from_millis(100));
    h.draw();
    assert!(bounds("queue-card-2").is_ok());
    h.app.advance_clock(Duration::from_millis(70));
    h.draw();
    assert!(bounds("queue-card-2").is_err());

    h.window.simulate_mouse_move(tab.center());
    h.window.simulate_click(tab.center(), MouseButton::Left);
    h.draw();
    h.window.simulate_keystroke("end");
    h.draw();
    let last = bounds("queue-card-6").unwrap();
    assert!(last.bottom() < tab.top());
    let edit = bounds("queue-action-6-1").unwrap().center();
    assert!(last.contains(&edit));
    h.window.simulate_mouse_move(edit);
    h.window.simulate_click(edit, MouseButton::Left);
    h.draw();
    h.update(|app, window, cx| {
        assert_eq!(app.composer.value(cx), "Message 6\nDraft");
        assert!(app.composer.editor_focused(window, cx));
        assert_eq!(app.sessions[0].queue.items.len(), 6);
        assert_eq!(app.sessions[0].queue.items[5].entry, "item-5");
        assert!(app.sessions[0].running);
    });
}
