use super::{CASES, Harness, Message, MouseButton, bounds, px};

fn plan(body: &str) -> Message {
    Message::Tool {
        title: "Plan".into(),
        body: body.into(),
        info: None,
        expanded: false,
    }
}

#[test]
fn opening_a_child_from_a_hovered_split_keeps_the_other_pane_and_its_draft() {
    let mut h = Harness::new(
        true,
        false,
        1600.,
        860.,
        vec![Message::User("parent".into())],
    );
    h.update(|app, window, cx| {
        app.sessions[0]
            .live
            .bind_test_hierarchy("root", None, false);
        for title in ["Other", "Child"] {
            app.sessions.push(crate::Session::new(
                String::new(),
                title,
                "CodexMark",
                vec![Message::User(title.into())],
            ));
        }
        app.sessions[2]
            .live
            .bind_test_hierarchy("child", Some("root"), false);
        app.open_session_in_split(1, false, window, cx);
        app.composer.set_value("draft in other".into(), window, cx);
    });
    h.draw();
    let trigger = bounds("header-family").unwrap();
    h.window.simulate_mouse_move(trigger.center());
    h.draw();
    h.app.advance_clock(std::time::Duration::from_millis(225));
    h.draw();
    h.read(|app, _| assert_eq!(app.active, 1));
    let child = bounds("child-session-2").unwrap().center();
    h.window.simulate_mouse_move(child);
    h.window.simulate_click(child, MouseButton::Left);
    h.draw();
    h.read(|app, _| {
        assert_eq!(app.active, 2);
        assert!(app.split.contains(1) && app.split.contains(2));
        assert!(!app.split.contains(0));
        assert_eq!(app.sessions[1].draft, "draft in other");
    });
    h.update(|app, window, cx| app.focus_split(1, window, cx));
    h.read(|app, cx| assert_eq!(app.composer.value(cx), "draft in other"));
}

#[test]
fn floating_plan_folds_as_one_card_without_activating_the_thread_behind_it() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("Review".into()),
                plan("[x] Explore\n[>] Verify\n[ ] Export"),
            ],
        );
        h.update(|app, window, cx| {
            app.settings.board_placement_floating = true;
            app.sessions[0].project = "habit-tracker".into();
            app.toggle_board(Some(true), window, cx);
        });
        h.draw();
        let rail = bounds("floating-board-region").unwrap();
        let expanded = bounds("floating-board-card-0").unwrap();
        assert_eq!(expanded.left(), rail.left() + px(5.));
        assert_eq!(expanded.right(), rail.right() - px(5.));
        let toggle = gpui::point(expanded.center().x, expanded.top() + px(18.));
        let anchor = h.read(|app, _| app.sessions[0].list.logical_scroll_top());
        h.window.simulate_click(toggle, MouseButton::Left);
        h.draw();
        let collapsed = bounds("floating-board-card-0").unwrap();
        assert_eq!(collapsed.origin, expanded.origin);
        assert!(collapsed.size.height + px(50.) < expanded.size.height);
        h.window.simulate_click(toggle, MouseButton::Left);
        h.draw();
        assert_eq!(bounds("floating-board-card-0").unwrap(), expanded);
        h.read(|app, _| {
            assert!(app.board_is_open(0));
            assert_eq!(app.sessions[0].list.logical_scroll_top(), anchor);
            assert!(matches!(
                app.sessions[0].messages[1],
                Message::Tool {
                    expanded: false,
                    ..
                }
            ));
        });
    }
}

#[test]
fn hovering_a_paged_plan_tracks_the_current_step_and_closes_on_leave() {
    use std::time::Duration;
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::Assistant("Working".into())],
        );
        let update = |h: &mut Harness, body: &str| {
            h.update(|app, _, cx| {
                let s = &mut app.sessions[0];
                s.running = true;
                s.apply_host_info(
                    serde_json::from_value(serde_json::json!({
                        "taskPlan": { "current": true, "earlierBody": body, "updatedAt": 1000 }
                    }))
                    .unwrap(),
                );
                cx.notify();
            });
            h.draw();
        };
        update(&mut h, "[>] Read\n[ ] Test");
        let trigger = bounds("header-plan").unwrap();
        h.window.simulate_mouse_move(trigger.center());
        h.draw();
        h.app.advance_clock(Duration::from_millis(125));
        h.draw();
        let popup = bounds("header-popup").unwrap();
        assert!(bounds("plan-updated").is_ok());
        let first = bounds("plan-running").unwrap();
        h.window.simulate_mouse_move(popup.center());
        h.draw();
        h.app.advance_clock(Duration::from_millis(250));
        h.draw();
        assert!(bounds("header-popup").is_ok());
        update(&mut h, "[x] Read\n[>] Test");
        assert!(bounds("plan-running").unwrap().top() > first.top());
        h.window
            .simulate_mouse_move(gpui::point(px(10.), px(height - 12.)));
        h.draw();
        h.app.advance_clock(Duration::from_millis(250));
        h.draw();
        assert!(bounds("header-popup").is_err());
        assert!(bounds("header-plan").is_ok());
    }
}

#[test]
fn long_plans_render_the_visible_rows_and_scroll_without_moving_the_thread() {
    let items = (0..240)
        .map(|i| format!("[ ] Step {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut h = Harness::new(
        false,
        true,
        1120.,
        740.,
        vec![Message::User("Review".into()), plan(&items)],
    );
    h.update(|app, _, cx| {
        app.sessions[0].running = true;
        cx.notify();
    });
    h.draw();
    let trigger = bounds("header-plan").unwrap();
    h.window.simulate_click(trigger.center(), MouseButton::Left);
    h.draw();
    let surface = bounds("header-popup").unwrap();
    assert!(bounds("plan-line-0").is_ok());
    assert!(bounds("plan-line-239").is_err());
    let before = h.read(|app, _| app.sessions[0].list.logical_scroll_top());
    h.window.simulate_mouse_move(surface.center());
    h.window
        .simulate_scroll(surface.center(), gpui::point(px(0.), px(-340.)));
    h.draw();
    assert!(bounds("plan-line-0").is_err());
    assert!(bounds("plan-line-12").is_ok());
    h.read(|app, _| assert_eq!(before, app.sessions[0].list.logical_scroll_top()));
    h.window
        .simulate_click(bounds("plan-line-12").unwrap().center(), MouseButton::Left);
    h.draw();
    assert!(bounds("header-popup").is_err());
}

#[test]
fn title_bar_plan_opens_without_covering_controls_and_dismisses_before_escape_stops_the_turn() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![
                Message::User("Review".into()),
                plan("[x] Read\n[>] Check a long task name in both languages 检查任务\n[ ] Save"),
            ],
        );
        h.update(|app, _, cx| {
            app.sessions[0].running = true;
            cx.notify();
        });
        h.draw();
        let trigger = bounds("header-plan").unwrap();
        assert!(trigger.left() > bounds("session-more").unwrap().right());
        assert!(trigger.right() < bounds("toggle-panel").unwrap().left());
        h.window.simulate_mouse_move(trigger.center());
        h.window.simulate_click(trigger.center(), MouseButton::Left);
        h.draw();
        let popup = bounds("header-popup").unwrap();
        assert!(popup.top() > trigger.bottom() && popup.right() <= px(width));
        h.window.simulate_keystroke("escape");
        h.draw();
        assert!(bounds("header-popup").is_err());
        h.read(|app, _| assert!(app.sessions[0].running));
        h.update(|app, _, cx| {
            let s = &mut app.sessions[0];
            s.running = false;
            s.invalidate_messages(1);
            s.messages[1] = plan("[x] Read\n[x] Checked\n[x] Saved");
            cx.notify();
        });
        h.draw();
        assert!(bounds("header-plan").is_err());
    }
}
