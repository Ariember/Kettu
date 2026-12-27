use super::{CASES, Harness, bounds};
use crate::{
    Message, Session,
    sidebar::selection::{PinScope, session_pin_scope},
};
use gpui::{MouseButton, point, px};
use std::time::Duration;

fn project(zh: bool, dark: bool, width: f32, height: f32) -> Harness {
    let mut h = Harness::new(
        zh,
        dark,
        width,
        height,
        vec![Message::User("Review".into())],
    );
    h.update(|app, _, cx| {
        app.sessions[0].project = "example".into();
        if app.layout.narrow {
            app.toggle_sidebar(cx);
        }
        cx.notify();
    });
    h.draw();
    h
}

fn click(h: &mut Harness, name: &str) {
    if name.starts_with("folder-") {
        let pos = bounds(name).unwrap().center();
        h.update(|app, _, cx| {
            let scroll = &app.sidebar.scroll_handle;
            if !scroll.bounds().contains(&pos) {
                let offset = scroll.offset().y + scroll.bounds().center().y - pos.y;
                scroll.set_offset(point(px(0.), offset.clamp(-scroll.max_offset().y, px(0.))));
                cx.notify();
            }
        });
        h.draw();
    }
    let pos = bounds(name).unwrap().center();
    h.window.simulate_mouse_move(pos);
    h.draw();
    h.window.simulate_click(pos, MouseButton::Left);
    h.draw();
}

fn hover_pin(h: &mut Harness) {
    let row = bounds("sidebar-session-0").unwrap();
    h.window
        .simulate_mouse_move(point(row.left() + px(6.), row.center().y));
    h.draw();
    let button = bounds("sidebar-pin-0").unwrap();
    h.window.simulate_mouse_move(button.center());
    h.draw();
}

#[test]
fn pin_hover_waits_for_intent_and_preserves_the_choice_across_the_gap() {
    for (zh, dark) in [(true, false), (false, true)] {
        let mut h = project(zh, dark, 1280., 820.);
        hover_pin(&mut h);
        h.app.advance_clock(Duration::from_millis(100));
        h.draw();
        assert!(bounds("sidebar-pin-project").is_err());
        let outside = point(px(900.), px(720.));
        h.window.simulate_mouse_move(outside);
        h.app.advance_clock(Duration::from_millis(200));
        h.draw();
        h.read(|app, _| assert!(!app.sidebar.has_popup() && !app.sessions[0].pinned));

        hover_pin(&mut h);
        h.app.advance_clock(Duration::from_millis(165));
        h.draw();
        let item = bounds("sidebar-pin-project").unwrap();
        let gap = point(item.center().x, item.top() - px(8.));
        h.window.simulate_mouse_move(gap);
        h.app.advance_clock(Duration::from_millis(120));
        h.window.simulate_mouse_move(item.center());
        h.app.advance_clock(Duration::from_millis(250));
        h.draw();
        assert!(bounds("sidebar-session-card").is_err());
        h.read(|app, _| assert!(app.sidebar.has_popup() && !app.sessions[0].pinned));
        click(&mut h, "sidebar-pin-project");
        h.read(|app, _| {
            assert!(!app.sidebar.has_popup());
            assert_eq!(session_pin_scope(&app.sessions[0]), Some(PinScope::Project));
        });

        hover_pin(&mut h);
        click(&mut h, "sidebar-pin-0");
        h.window.simulate_keystroke("shift-p");
        h.draw();
        h.read(|app, _| assert_eq!(session_pin_scope(&app.sessions[0]), Some(PinScope::Global)));
        hover_pin(&mut h);
        click(&mut h, "sidebar-pin-0");
        h.window.simulate_keystroke("p");
        h.draw();
        h.read(|app, _| assert_eq!(session_pin_scope(&app.sessions[0]), None));
    }
}

#[test]
fn hovering_pin_never_claims_editor_keys_or_focus() {
    let mut h = project(false, false, 1200., 800.);
    h.update(|app, window, cx| app.composer.focus(window, cx));
    h.draw();
    hover_pin(&mut h);
    h.app.advance_clock(Duration::from_millis(160));
    h.draw();
    assert!(bounds("sidebar-pin-project").is_ok());
    for key in ["p", "shift-p", "down", "up", "home", "end"] {
        h.window.simulate_keystroke(key);
        h.draw();
    }
    h.update(|app, window, cx| {
        assert!(app.sidebar.has_popup() && !app.sessions[0].pinned);
        assert!(app.composer.editor_focused(window, cx));
        assert_eq!(app.composer.value(cx).to_lowercase(), "pp");
    });
    h.window.simulate_keystroke("escape");
    h.draw();
    click(&mut h, "sidebar-pin-0");
    h.window.simulate_keystroke("down");
    h.window.simulate_keystroke("enter");
    h.draw();
    h.update(|app, window, cx| {
        assert_eq!(session_pin_scope(&app.sessions[0]), Some(PinScope::Project));
        assert!(app.composer.editor_focused(window, cx));
        assert_eq!(app.composer.value(cx).to_lowercase(), "pp");
    });
}

#[test]
fn pin_menu_cancels_on_leave_escape_and_replaced_rows() {
    let mut h = project(false, false, 1200., 800.);
    hover_pin(&mut h);
    click(&mut h, "sidebar-pin-0");
    assert!(bounds("sidebar-pin-global").is_ok());
    h.window.simulate_mouse_move(point(px(980.), px(640.)));
    h.app.advance_clock(Duration::from_millis(225));
    h.draw();
    h.read(|app, _| assert!(!app.sidebar.has_popup() && !app.sessions[0].pinned));
    hover_pin(&mut h);
    click(&mut h, "sidebar-pin-0");
    h.window.simulate_keystroke("escape");
    h.draw();
    h.read(|app, _| assert!(!app.sidebar.has_popup() && !app.sessions[0].pinned));
    hover_pin(&mut h);
    click(&mut h, "sidebar-pin-0");
    h.update(|app, _, cx| {
        app.sessions[0]
            .live
            .bind_test_hierarchy("replacement", None, false);
        cx.notify();
    });
    h.draw();
    h.read(|app, _| assert!(!app.sidebar.has_popup() && !app.sessions[0].pinned));
}

#[test]
fn folding_a_project_resets_its_row_limit_and_preserves_descendant_drafts() {
    for (zh, dark, width, height) in CASES {
        let mut h = project(zh, dark, width, height);
        h.update(|app, _, cx| {
            for index in 1..=8 {
                let mut session = Session::new(
                    "example".into(),
                    "Review",
                    "CodexMark",
                    vec![Message::User("Go".into())],
                );
                session.live.bind_test_hierarchy(
                    &index.to_string(),
                    (index == 8).then_some("7"),
                    false,
                );
                app.sessions.push(session);
            }
            app.sessions[8].draft = "unsent reply".into();
            cx.notify();
        });
        h.draw();
        let limited = [7, 0, 1, 2, 3];
        h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), limited));
        click(&mut h, "folder-show-more:example");
        h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), [7, 0, 1, 2, 3, 4, 5, 6]));
        h.update(|app, _, _| {
            app.sidebar.selection.toggle(0);
            app.sidebar.selection.toggle(5);
        });
        click(&mut h, "folder-btn:example");
        h.read(|app, _| {
            assert!(app.visible_sidebar_sessions().is_empty());
            assert!(app.sidebar.selection.is_empty());
        });
        click(&mut h, "folder-btn:example");
        h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), limited));
        h.update(|app, _, cx| {
            app.sessions[8].running = true;
            cx.notify();
        });
        h.draw();
        assert!(bounds("sidebar-session-8").is_ok());
        h.update(|app, _, cx| {
            app.sessions[8].running = false;
            cx.notify();
        });
        h.draw();
        assert!(bounds("sidebar-session-8").is_ok());
        h.read(|app, _| assert_eq!(app.visible_sidebar_sessions(), [7, 8, 0, 1, 2, 3]));
    }
}
