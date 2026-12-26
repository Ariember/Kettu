use super::{CASES, Harness, bounds};
use crate::{Message, Session, composer::ComposerMenu};
use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px};

#[test]
fn mention_navigation_in_newline_mode_wraps_files_and_preserves_the_prefix() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Earlier".into())],
        );
        h.update(|app, window, cx| {
            app.demo = true;
            app.sessions[0].project = "habit-tracker".into();
            app.settings.send_with_enter = false;
            app.composer.set_submit_on_enter(false, cx);
            app.composer.set_value("检查 ".into(), window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        h.window.simulate_input("@");
        h.draw();
        h.window.simulate_keystroke("up");
        h.draw();
        h.read(|app, cx| assert_eq!(app.highlighted_completion(cx).as_deref(), Some("README.md")));
        h.window.simulate_keystrokes("down down tab");
        h.draw();
        h.read(|app, cx| {
            assert_eq!(app.composer.value(cx), "检查 @src/calendar.ts ");
            assert_eq!(app.composer.open_menu, None);
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
    }
}

#[test]
fn project_search_keeps_the_draft_and_reveals_the_keyboard_choice_beyond_the_first_page() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(zh, dark, width, height, vec![]);
        h.update(|app, window, cx| {
            for i in 0..34 {
                app.sessions.push(Session::new(
                    format!("fixture-{i:02}"),
                    "Review",
                    "CodexMark",
                    vec![Message::User("Review".into())],
                ));
            }
            app.composer
                .set_value_with_selection("draft".into(), 2..2, window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let project = bounds("composer-tray-project-new").unwrap().center();
        h.window.simulate_mouse_move(project);
        h.window.simulate_click(project, MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.composer.open_menu, Some(ComposerMenu::Project)));
        h.window.simulate_input("fixture");
        h.draw();
        let first = bounds("composer-project-highlight").unwrap();
        h.window.simulate_keystroke("up");
        h.draw();
        h.draw();
        let last = bounds("composer-project-highlight").unwrap();
        assert!(last.top() > first.bottom());
        h.window.simulate_keystroke("enter");
        h.draw();
        h.update(|app, window, cx| {
            assert_eq!(app.composer.open_menu, None);
            assert_eq!(app.sessions[0].project, "fixture-33");
            assert!(app.sessions[0].messages.is_empty());
            assert!(app.composer.editor_focused(window, cx));
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.selected_range(cx), 2..2);
        });
    }
}

#[test]
fn permission_picker_is_dismissible_and_cannot_send_a_draft_while_navigating() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| {
            app.composer
                .set_value_with_selection("draft".into(), 1..3, window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let permission = bounds("composer-permission-btn").unwrap();
        let model = bounds("composer-model-btn").unwrap();
        let send = bounds("composer-send-btn").unwrap();
        assert!(permission.right() <= model.left() && model.right() <= send.left());
        h.window.simulate_mouse_move(permission.center());
        h.window
            .simulate_click(permission.center(), MouseButton::Left);
        h.draw();
        h.read(|app, _| assert_eq!(app.composer.open_menu, Some(ComposerMenu::Permission)));
        h.window.simulate_keystrokes("down escape");
        h.draw();
        h.update(|app, window, cx| {
            assert_eq!(app.composer.open_menu, None);
            assert!(app.composer.editor_focused(window, cx));
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.selected_range(cx), 1..3);
            assert_eq!(app.sessions[0].messages.len(), 1);
        });
        assert_eq!(bounds("composer-send-btn").unwrap(), send);
    }
}

#[test]
fn dragging_the_prompt_edge_keeps_the_toolbar_fixed_and_double_click_restores_auto_height() {
    for (zh, dark, width, height) in CASES {
        let mut h = Harness::new(
            zh,
            dark,
            width,
            height,
            vec![Message::User("Review".into())],
        );
        h.update(|app, window, cx| {
            app.composer
                .set_value_with_selection("draft".into(), 2..2, window, cx);
            app.composer.focus(window, cx);
            cx.notify();
        });
        h.draw();
        let edge = bounds("composer-resize").unwrap().center();
        let plus = bounds("composer-plus-btn").unwrap().center();
        h.window.simulate_mouse_move(edge);
        h.window.simulate_mouse_down(edge, MouseButton::Left);
        // GPUI starts a drag on the first move and then dispatches DragMove.
        for up in [6., 76.] {
            h.window.simulate_event(MouseMoveEvent {
                position: point(edge.x, edge.y - px(up)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            });
            h.draw();
        }
        let position = point(edge.x, edge.y - px(76.));
        h.window.simulate_mouse_up(position, MouseButton::Left);
        h.draw();
        let resized = bounds("composer-resize").unwrap().center();
        assert!(
            (resized.y - position.y).abs() <= px(2.),
            "{edge:?} -> {resized:?}"
        );
        assert_eq!(bounds("composer-plus-btn").unwrap().center(), plus);

        h.window.simulate_mouse_move(resized);
        h.window.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: resized,
            modifiers: Default::default(),
            click_count: 2,
            first_mouse: false,
        });
        h.window.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: resized,
            modifiers: Default::default(),
            click_count: 2,
        });
        h.draw();
        assert_eq!(bounds("composer-resize").unwrap().center(), edge);
        h.read(|app, cx| {
            assert_eq!(app.composer.value(cx), "draft");
            assert_eq!(app.composer.selected_range(cx), 2..2);
        });
    }
}
