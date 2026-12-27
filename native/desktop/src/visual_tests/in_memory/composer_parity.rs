use super::{CASES, Harness, bounds};
use crate::{Message, Session, composer::ComposerMenu, queue::Item};
use gpui::{MouseButton, ScrollDelta, ScrollEvent, point, px};
use std::time::Duration;

#[test]
fn model_rail_previews_until_a_model_is_confirmed_and_escape_restores_the_draft() {
    use super::host::{Host, Request};
    use serde_json::json;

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
