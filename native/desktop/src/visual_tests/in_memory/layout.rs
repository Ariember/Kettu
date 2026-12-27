use super::{CASES, Harness, Message, MouseButton, bounds, px};
use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, point};
use std::time::Duration;

fn double_click(h: &mut Harness, position: Point<Pixels>) {
    h.window.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: Default::default(),
        click_count: 2,
        first_mouse: false,
    });
    h.window.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position,
        modifiers: Default::default(),
        click_count: 2,
    });
    h.draw();
}

#[test]
fn column_handle_tracks_the_pointer_resizes_both_sides_and_resets() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        let right = bounds("column-right").unwrap();
        let left = bounds("column-left").ok();
        assert_eq!(right.size.width, px(10.));
        assert!(bounds("column-grip-pill").is_err());
        let pointer = point(right.center().x, right.top() + px(6.));
        h.window.simulate_mouse_move(pointer);
        h.draw();
        let pill = bounds("column-grip-pill").unwrap();
        assert_eq!(pill.size, gpui::size(px(3.), px(40.)));
        assert_eq!(pill.top(), right.top() + px(16.));
        h.window.simulate_mouse_down(pointer, MouseButton::Left);
        for dx in [6., 46.] {
            h.window.simulate_event(MouseMoveEvent {
                position: point(pointer.x - px(dx), right.center().y),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.draw();
        }
        assert_eq!(bounds("column-grip-pill").unwrap().size.width, px(4.));
        let resized = bounds("column-right").unwrap();
        assert!((right.center().x - resized.center().x - px(46.)).abs() <= px(1.));
        if let Some(left) = left {
            let other = bounds("column-left").unwrap();
            assert!((other.center().x - left.center().x - px(46.)).abs() <= px(1.));
        }
        let position = resized.center();
        h.window.simulate_mouse_up(position, MouseButton::Left);
        h.draw();
        h.read(|app, _| assert!(app.layout.thread_width.is_some()));
        double_click(&mut h, position);
        h.read(|app, _| assert_eq!(app.layout.thread_width, None));
        assert_eq!(bounds("column-right").unwrap(), right);
    }
}

#[test]
fn floating_board_drags_from_the_left_and_preserves_the_transcript() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| {
            app.settings.board_placement_floating = true;
            app.sessions[0].project = "test".into();
            app.toggle_board(Some(true), window, cx);
        });
        h.draw();
        let grip = bounds("board-grip").unwrap();
        let area = bounds("floating-board-region").unwrap();
        assert_eq!(grip.size, gpui::size(px(14.), px(84.)));
        assert_eq!(grip.right(), area.left());
        assert_eq!(
            grip.top(),
            area.top() + px(if width < 720. { 4. } else { 0. })
        );
        assert!(bounds("board-grip-pill").is_err());
        let start = grip.center();
        let to = point(start.x - px(48.), start.y);
        h.window.simulate_mouse_move(start);
        h.draw();
        let pill = bounds("board-grip-pill").unwrap();
        assert_eq!(pill.size, gpui::size(px(3.), px(40.)));
        assert_eq!(pill.right(), grip.right() - px(4.));
        assert_eq!(pill.center().y, start.y);
        h.window.simulate_mouse_down(start, MouseButton::Left);
        for x in [start.x - px(5.), to.x] {
            h.window.simulate_event(MouseMoveEvent {
                position: point(x, start.y),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.draw();
        }
        h.read(|app, _| assert!(app.layout.board_width.is_none()));
        let dragging = bounds("board-grip-pill").unwrap();
        assert_eq!(dragging.size.width, px(4.));
        assert!((dragging.size.height - px(43.2)).abs() < px(0.01));
        h.window.simulate_mouse_up(to, MouseButton::Left);
        h.draw();
        assert!((bounds("board-grip").unwrap().center().x - to.x).abs() <= px(1.));
        h.read(|app, _| assert!(app.layout.board_width.is_some()));
        double_click(&mut h, to);
        h.read(|app, _| assert_eq!(app.layout.board_width, None));
        assert_eq!(bounds("board-grip").unwrap(), grip);
        let close = bounds("floating-board-close").unwrap().center();
        h.window.simulate_click(close, MouseButton::Left);
        h.draw();
        assert!(bounds("board-grip").is_err());
        h.read(|app, _| {
            assert!(!app.board_is_open(0));
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
    }
}

#[test]
fn floating_board_grip_scales_delays_hover_and_resizes_from_the_keyboard() {
    let mut h = Harness::new(
        true,
        true,
        1380.,
        860.,
        vec![Message::User("Review".into())],
    );
    h.update(|app, window, cx| {
        app.theme.ui = 16.;
        app.settings.board_placement_floating = true;
        app.sessions[0].project = "test".into();
        app.toggle_board(Some(true), window, cx);
    });
    h.draw();
    let grip = bounds("board-grip").unwrap();
    assert_eq!(grip.size.width, px(14.));
    assert!((grip.size.height - px(84. * 16. / 13.)).abs() < px(1.));

    h.update(|app, _, cx| {
        app.settings.set_system_motion(false);
        app.settings.always_reduce_motion = false;
        app.settings.background_motion = true;
        cx.notify();
    });
    h.draw();
    h.window.simulate_mouse_move(grip.center());
    h.draw();
    h.app.advance_clock(Duration::from_millis(89));
    h.draw();
    assert!(bounds("board-grip-pill").is_err());
    let below = point(grip.center().x, grip.bottom() + px(10.));
    h.window.simulate_mouse_move(below);
    h.draw();
    h.app.advance_clock(Duration::from_millis(100));
    h.draw();
    assert!(bounds("board-grip-pill").is_err());

    h.window.simulate_mouse_move(grip.center());
    h.draw();
    h.app.advance_clock(Duration::from_millis(91));
    // Complete the paint tween without relying on elapsed wall time.
    h.update(|app, _, cx| {
        app.settings.always_reduce_motion = true;
        cx.notify();
    });
    h.draw();
    assert_eq!(
        bounds("board-grip-pill").unwrap().size,
        gpui::size(px(3.), px(40.))
    );
    h.window.simulate_mouse_move(below);
    h.draw();
    assert!(bounds("board-grip-pill").is_err());
    h.update(|app, window, cx| app.layout.board_grip_focus().unwrap().focus(window, cx));
    h.window.simulate_keystroke("shift-left");
    h.draw();
    assert_eq!(bounds("board-grip").unwrap().left(), grip.left() - px(96.));
    assert!(bounds("board-grip-pill").is_ok());
    h.window.simulate_keystroke("right");
    h.draw();
    assert_eq!(bounds("board-grip").unwrap().left(), grip.left() - px(72.));
    h.window.simulate_keystroke("home");
    h.draw();
    assert_eq!(bounds("board-grip").unwrap(), grip);
    h.read(|app, _| assert_eq!(app.layout.board_width, None));
}

#[test]
fn project_drafts_keep_the_board_above_or_beside_the_editor() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, Vec::new());
        h.update(|app, window, cx| {
            app.settings.board_placement_floating = true;
            app.settings.new_session_board = 1;
            assert!(!app.board_uses_floating(0));
            app.sessions[0].project = "test".into();
            assert!(app.sessions[0].is_draft() && app.board_uses_floating(0));
            app.toggle_board(Some(true), window, cx);
        });
        h.draw();
        let card = bounds("floating-board-region").unwrap();
        let send = bounds("composer-send-btn").unwrap();
        assert!(card.size.height > px(80.));
        if width < 720. {
            assert!(card.bottom() <= send.top(), "{card:?} {send:?}");
        } else {
            assert!(card.left() >= send.right(), "{card:?} {send:?}");
        }
        let close = bounds("floating-board-close").unwrap().center();
        h.window.simulate_click(close, MouseButton::Left);
        h.draw();
        h.update(|app, _, _| {
            assert!(!app.board_is_open(0));
            app.sessions[0].append([Message::User("First".into())]);
            app.sync_new_session_board_default(1380.);
            assert!(!app.board_is_open(0));
        });
    }
}

#[test]
fn narrow_project_drafts_scroll_to_the_last_actions_without_moving_the_editor() {
    for (zh, dark) in [(false, false), (true, true)] {
        let mut h = Harness::new(zh, dark, 640., 600., Vec::new());
        h.update(|app, window, cx| {
            app.settings.board_placement_floating = true;
            app.sessions[0].project = "habit-tracker".into();
            app.panes.ensure_project("habit-tracker");
            app.toggle_board(Some(true), window, cx);
        });
        h.draw();
        let header = bounds("floating-board-close").unwrap();
        let card = bounds("floating-board-region").unwrap();
        let editor = bounds("composer-send-btn").unwrap();
        let toggle = bounds("draft-board-project").unwrap().center();
        h.window.simulate_click(toggle, MouseButton::Left);
        h.draw();
        assert!(bounds("board-project-actions").unwrap().bottom() > card.bottom());
        h.window.simulate_mouse_move(toggle);
        h.window.simulate_scroll(toggle, point(px(0.), px(-360.)));
        h.draw();
        let open_git = bounds("board-project-actions").unwrap();
        assert!(open_git.top() >= header.bottom() && open_git.bottom() <= card.bottom());
        assert_eq!(bounds("floating-board-close").unwrap(), header);
        assert_eq!(bounds("composer-send-btn").unwrap(), editor);
        h.window
            .simulate_click(open_git.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.pane, Some(super::Pane::Git)));
    }
}

#[test]
fn narrow_session_details_keep_the_floating_board_operable() {
    let mut h = Harness::new(
        true,
        false,
        680.,
        640.,
        vec![Message::User("Review".into())],
    );
    let (mut fixture, _requests) = super::host::Host::fixture();
    fixture.ready = true;
    h.update(|app, window, cx| {
        app.host = Some(fixture);
        app.live = Some(Default::default());
        app.settings.usage_local_scan = false;
        app.settings.board_placement_floating = true;
        app.toggle_board(Some(true), window, cx);
    });
    h.draw();
    let rail = bounds("floating-board-region").unwrap();
    h.update(|app, _, cx| app.toggle_thread_insights(0, cx));
    h.draw();
    let details = bounds("thread-insights-region").unwrap();
    assert_eq!(bounds("floating-board-region").unwrap(), rail);
    let close = bounds("floating-board-close").unwrap().center();
    h.window.simulate_click(close, MouseButton::Left);
    h.draw();
    assert!(bounds("floating-board-region").is_err());
    assert_eq!(bounds("thread-insights-region").unwrap(), details);
    h.read(|app, _| assert!(app.thread_insights.open && !app.board_is_open(0)));
}

#[test]
fn narrow_board_scrolls_over_plan_rows_without_scrolling_the_thread() {
    let mut messages: Vec<_> = (0..60)
        .map(|i| Message::User(format!("Message {i}")))
        .collect();
    messages.push(Message::Tool {
        title: "Plan".into(),
        body: (0..120)
            .map(|i| format!("[ ] Step {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
        info: None,
        expanded: false,
    });
    let mut h = Harness::new(false, true, 680., 640., messages);
    h.update(|app, window, cx| {
        app.settings.board_placement_floating = true;
        app.toggle_board(Some(true), window, cx);
    });
    h.draw();
    let rail = bounds("floating-board-region").unwrap();
    let first = bounds("floating-board-card-0").unwrap();
    let pointer = point(first.center().x, first.top() + px(68.));
    assert!(rail.contains(&pointer));
    let anchor = h.read(|app, _| app.sessions[0].list.logical_scroll_top());
    h.window.simulate_mouse_move(pointer);
    h.window.simulate_scroll(pointer, point(px(0.), px(-340.)));
    h.draw();
    assert!(bounds("floating-board-card-0").unwrap().top() < first.top());
    h.read(|app, _| assert_eq!(app.sessions[0].list.logical_scroll_top(), anchor));
    h.window.simulate_scroll(pointer, point(px(0.), px(340.)));
    h.draw();
    assert_eq!(bounds("floating-board-card-0").unwrap().top(), first.top());
    h.read(|app, _| assert_eq!(app.sessions[0].list.logical_scroll_top(), anchor));
}

#[test]
fn scrolling_policy_is_shared_by_component_and_workbench_scrollbars() {
    use gpui_base::{ScrollbarMode, Theme};
    let h = Harness::new(true, true, 920., 680., Vec::new());
    h.read(|_, cx| {
        let bar = Theme::global(cx).scrollbar;
        assert_eq!(bar.mode(), ScrollbarMode::Hover);
        let motion = bar.motion();
        assert_eq!(motion.idle(), Duration::from_millis(800));
        assert_eq!(motion.enter(), Duration::from_millis(120));
        assert_eq!(motion.exit(), Duration::from_millis(180));
        assert_eq!(motion.expand(), Duration::from_millis(140));
        assert!(cx.reduce_motion());
    });
}

fn panel_scene(zh: bool, dark: bool, width: f32, height: f32, floating: bool) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, _, cx| {
        app.settings.set_system_motion(false);
        app.settings.always_reduce_motion = false;
        app.settings.background_motion = true;
        app.settings.board_placement_floating = floating;
        app.sessions[0].project = "test".into();
        cx.set_reduce_motion(false);
        cx.notify();
    });
    h.draw();
    h
}

fn next_panel_frame(h: &mut Harness, ms: u64) {
    h.app.advance_clock(Duration::from_millis(ms));
    h.window
        .update(|_, window, cx| window.simulate_next_frame(cx));
    h.app.run_until_parked();
}

#[test]
fn board_button_glides_and_reverses_on_scheduled_frames() {
    for (zh, dark, width, height) in CASES {
        let mut h = panel_scene(zh, dark, width, height, true);
        let toggle = bounds("session-board").unwrap().center();
        h.window.simulate_click(toggle, MouseButton::Left);
        let left = || bounds("floating-board-region").unwrap().left();
        let start = left();
        assert!(bounds("board-grip").is_err());
        next_panel_frame(&mut h, 32);
        let early = left();
        next_panel_frame(&mut h, 80);
        let mid = left();
        assert!(start > early && early > mid);
        h.window.simulate_click(toggle, MouseButton::Left);
        assert_eq!(left(), mid);
        next_panel_frame(&mut h, 64);
        let reversed = left();
        assert!(mid < reversed && reversed < start);
        h.window.simulate_click(toggle, MouseButton::Left);
        assert_eq!(left(), reversed);
        next_panel_frame(&mut h, 420);
        assert!(bounds("board-grip").is_ok());
        assert!(left() < mid);
        h.read(|app, _| assert!(app.board_is_open(0)));
        let close = bounds("floating-board-close").unwrap().center();
        h.window.simulate_click(close, MouseButton::Left);
        next_panel_frame(&mut h, 420);
        assert!(bounds("floating-board-region").is_err());
        h.read(|app, _| assert!(!app.board_is_open(0)));
    }
}

#[test]
fn covering_panel_keeps_chat_until_opaque() {
    let mut h = panel_scene(true, false, 680., 640., false);
    let toggle = bounds("session-board").unwrap().center();
    h.window.simulate_click(toggle, MouseButton::Left);
    assert!(bounds("composer-resize").is_ok());
    next_panel_frame(&mut h, 80);
    assert!(bounds("composer-resize").is_ok());
    assert!(bounds("tab-Board").is_ok());
    next_panel_frame(&mut h, 200);
    assert!(bounds("composer-resize").is_err());
    assert!(bounds("tab-Board").is_ok());
}

#[test]
fn sidebar_controls_stay_live_during_panel_motion() {
    let mut h = panel_scene(false, true, 1380., 860., true);
    let new_chat = bounds("nav-new").unwrap().center();
    let toggle = bounds("session-board").unwrap().center();
    h.window.simulate_click(toggle, MouseButton::Left);
    next_panel_frame(&mut h, 32);
    h.update(|app, _, cx| {
        app.sessions.push(super::Session::new(
            "incoming".into(),
            "New session",
            "CodexMark",
            vec![Message::User("Check".into())],
        ));
        cx.notify();
    });
    assert!(bounds("folder-btn:incoming").is_ok());
    next_panel_frame(&mut h, 32);
    h.window.simulate_click(new_chat, MouseButton::Left);
    h.read(|app, _| {
        assert_ne!(app.active, 0);
        assert!(app.sessions[app.active].is_draft());
    });
    assert!(bounds("floating-board-region").is_err());
}

#[test]
fn sidebar_and_bottom_dock_can_move_together_and_settle_immediately() {
    let mut h = panel_scene(true, true, 1380., 860., true);
    let start = bounds("composer-resize").unwrap().center();
    h.update(|app, window, cx| {
        app.toggle_sidebar(cx);
        app.move_terminal_placement(crate::layout::TerminalPlacement::Bottom, window, cx);
    });
    next_panel_frame(&mut h, 64);
    let mid = bounds("composer-resize").unwrap().center();
    assert!(mid.y < start.y);
    assert!(bounds("resize-bottom-terminal").is_err());
    h.update(|app, _, cx| {
        app.settings.always_reduce_motion = true;
        cx.notify();
    });
    let end = bounds("composer-resize").unwrap().center();
    assert!(end.y < mid.y);
    assert!(bounds("resize-bottom-terminal").is_ok());
    assert!(bounds("nav-new").is_err());
    next_panel_frame(&mut h, 420);
    assert_eq!(bounds("composer-resize").unwrap().center(), end);
}

#[test]
fn narrow_drawer_reverses_at_the_visible_position() {
    let mut h = panel_scene(false, false, 680., 640., true);
    let toggle = |h: &mut Harness| h.update(|app, _, cx| app.toggle_sidebar(cx));
    let left = || bounds("nav-new").unwrap().left();
    toggle(&mut h);
    let start = left();
    next_panel_frame(&mut h, 120);
    let mid = left();
    assert!(mid > start);
    toggle(&mut h);
    assert_eq!(left(), mid);
    next_panel_frame(&mut h, 64);
    assert!(left() < mid);
    next_panel_frame(&mut h, 380);
    assert!(bounds("nav-new").is_err());
}
