use super::*;
use gpui::{MouseMoveEvent, point};
use std::time::Duration;

#[test]
fn task_undo_survives_a_busy_action_and_a_full_host_queue() {
    use host::{Host, Request};
    use serde_json::json;

    let mut h = Harness::new(false, true, 1100., 800., vec![]);
    let (mut host, commands) = Host::fixture();
    host.ready = true;
    h.update(|app, _, cx| {
        app.host = Some(host);
        app.live = Some(Default::default());
        app.show_task_archive_undo_toast("a".into(), "First".into(), cx);
        app.archive_live_task("b".into(), cx);
    });
    let next_update = || {
        std::iter::from_fn(|| commands.try_recv().ok()).find_map(|cmd| match cmd.request {
            Request::Service {
                service: "tasks",
                token,
                data,
            } if data["action"] == "update" => Some((cmd.id, token, data)),
            _ => None,
        })
    };
    let (id, token, data) = next_update().unwrap();
    assert_eq!(data["taskId"], "b");
    let click_undo = |h: &mut Harness| {
        h.draw();
        let at = bounds("task-archive-undo-action").unwrap().center();
        h.window.simulate_click(at, MouseButton::Left);
        h.draw();
    };
    click_undo(&mut h);
    assert!(next_update().is_none());
    h.update(|app, window, cx| {
        assert!(app.toasts.message().is_none());
        assert!(app.task_archive_title(1).is_some());
        app.receive_tasks(id, token, Err("request_failed".into()), window, cx);
        app.toasts.clear_messages(cx);
        while !commands.is_full() {
            assert!(
                app.send_service("tasks", 0, json!({"action":"list"}), cx)
                    .is_some()
            );
        }
    });
    click_undo(&mut h);
    assert!(next_update().is_none());
    h.update(|app, _, cx| {
        assert_eq!(
            app.toasts.message(),
            Some("Host unavailable. Request was not sent.")
        );
        assert!(app.task_archive_title(1).is_some());
        app.toasts.clear_messages(cx);
    });
    click_undo(&mut h);
    assert_eq!(
        next_update().unwrap().2,
        json!({"action":"update","taskId":"a","archived":false})
    );
    assert!(next_update().is_none());
    assert!(bounds("task-archive-undo-action").is_err());
    h.read(|app, _| assert!(app.task_archive_title(1).is_none()));
}

#[test]
fn notifications_center_over_chat_and_give_focus_back_without_stopping_a_turn() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![Message::User("Chat".into())]);
        let (origin, center) = h.update(|app, window, cx| {
            app.composer.focus(window, cx);
            app.sessions[0].running = true;
            app.notice(if zh { "已复制" } else { "Copied" }, cx);
            let frame = app.layout.geometry(width, height, app.pane);
            (
                window.focused(cx).unwrap(),
                frame.left + frame.content * 0.5,
            )
        });
        h.draw();
        let card = bounds("toast-card-0").unwrap();
        assert!((card.center().x - px(center)).abs() <= px(1.));
        assert!((card.top() - px(crate::layout::HEADER + 8.)).abs() <= px(1.));
        assert!(card.size.width <= px(385.));
        h.window.simulate_keystroke("f8");
        h.draw();
        h.update(|_, window, _| assert!(!origin.is_focused(window)));
        h.app.advance_clock(Duration::from_secs(7));
        h.draw();
        assert!(bounds("toast-card-0").is_ok());
        h.window.simulate_keystroke("escape");
        h.draw();
        h.update(|app, window, _| {
            assert!(app.toasts.message().is_none());
            assert!(app.sessions[0].running);
            assert!(origin.is_focused(window));
        });
    }
}

#[test]
fn top_notices_clear_find_only_when_their_columns_overlap() {
    for (zh, dark, width, overlap) in [(true, true, 840., true), (false, false, 1920., false)] {
        let mut h = Harness::new(zh, dark, width, 740., vec![Message::User("Chat".into())]);
        h.update(|app, window, cx| app.open_thread_find(window, cx));
        h.draw();
        let bar = bounds("thread-inpage-find-bar").unwrap();
        h.update(|app, _, cx| app.notice("Copied", cx));
        h.draw();
        let card = bounds("toast-card-0").unwrap();
        if overlap {
            assert!(card.top() >= bar.bottom() + px(8.));
        } else {
            assert!(card.right() < bar.left());
            assert!((card.top() - px(crate::layout::HEADER + 8.)).abs() <= px(1.));
        }
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("thread-inpage-find-bar").is_err());
        let card = bounds("toast-card-0").unwrap();
        assert!((card.top() - px(crate::layout::HEADER + 8.)).abs() <= px(1.));
    }
}

#[test]
fn stacked_notices_pause_once_across_hover_and_window_visibility() {
    let mut h = Harness::new(false, true, 1100., 800., vec![]);
    h.update(|app, _, cx| {
        app.notice("First", cx);
        app.notice("Second", cx);
        app.notice("Second", cx);
    });
    h.draw();
    assert!(bounds("toast-card-1").is_err());
    h.app.advance_clock(Duration::from_secs(2));
    h.window
        .simulate_mouse_move(bounds("toast-card-0").unwrap().center());
    h.draw();
    let first = bounds("toast-card-1").unwrap();
    assert!(first.top() > bounds("toast-card-0").unwrap().bottom());
    assert!(bounds("toast-card-2").is_err());
    h.app.advance_clock(Duration::from_secs(5));
    h.update(|app, _, cx| app.toasts.set_hidden(true, cx));
    h.window.simulate_mouse_move(point(px(1.), px(300.)));
    h.draw();
    h.app.advance_clock(Duration::from_secs(6));
    h.update(|app, _, cx| app.toasts.set_hidden(false, cx));
    h.app.advance_clock(Duration::from_millis(1900));
    h.draw();
    h.read(|app, _| assert_eq!(app.toasts.message(), Some("Second")));
    h.app.advance_clock(Duration::from_millis(200));
    h.draw();
    h.read(|app, _| assert!(app.toasts.message().is_none()));
}

#[test]
fn a_swipe_dismisses_only_its_card_and_a_short_or_inward_drag_returns() {
    let mut h = Harness::new(true, false, 980., 720., vec![]);
    h.update(|app, _, cx| {
        app.notice("First", cx);
        app.notice("Second", cx);
    });
    h.draw();
    let start = bounds("toast-card-0").unwrap().center();
    h.window.simulate_mouse_move(start);
    h.draw();
    for (dx, dy, expected) in [
        (32., 1., Some("Second")),
        (2., 90., Some("Second")),
        (-80., 3., Some("First")),
        (1., -74., None),
    ] {
        let pos = start + point(px(dx), px(dy));
        h.window.simulate_mouse_move(start);
        h.window.simulate_mouse_down(start, MouseButton::Left);
        h.draw();
        h.window.simulate_event(MouseMoveEvent {
            position: pos,
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        });
        h.draw();
        h.window.simulate_mouse_up(pos, MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.toasts.message(), expected));
    }
}
